//! The native process-manager backend.

pub mod pidfile;
pub mod signals;
pub mod spawn;
pub mod tail;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use cubecli_core::error::{CoreError, Result};
use cubecli_core::model::{Backend, JavaRequirement};
use cubecli_core::paths::ProjectLayout;
use cubecli_core::project::ProjectHandle;
use cubecli_core::properties::PropertiesFile;
use cubecli_core::traits::java::JavaLocator;
use cubecli_core::traits::runtime::{
    RuntimeBackend, RuntimeId, RuntimeStatus, StopGrace, StopOutcome,
};

use crate::error::{Result as RtResult, RuntimeError};
use crate::stop;

pub struct NativeBackend {
    pub locator: Arc<dyn JavaLocator>,
}

impl NativeBackend {
    pub fn new(locator: Arc<dyn JavaLocator>) -> Self {
        Self { locator }
    }
}

/// Resolve the endpoint used by an active native process, with a fallback
/// for older pidfiles and projects using a Compose port mapping.
pub fn project_rcon_port(project: &ProjectHandle) -> RtResult<u16> {
    let layout = project.layout();
    if project.meta().runtime.backend == Backend::Native {
        let running_port = pidfile::read(&layout.pidfile())?
            .filter(|process| signals::pid_alive(process.pid))
            .and_then(|process| process.rcon_port);
        if let Some(port) = running_port {
            return Ok(port);
        }
    }
    Ok(properties_port(&layout.root().join("server.properties"))
        .unwrap_or(project.meta().runtime.rcon_port))
}

/// Connect to a project's RCON console on loopback.
pub async fn rcon_client(project: &ProjectHandle) -> RtResult<crate::rcon::RconClient> {
    connect_rcon(project.layout(), project_rcon_port(project)?).await
}

/// Authenticate without sending a command, for user-facing readiness checks.
pub async fn probe_rcon(project: &ProjectHandle) -> RtResult<u16> {
    let port = project_rcon_port(project)?;
    tokio::time::timeout(Duration::from_secs(2), connect_rcon(project.layout(), port))
        .await
        .map_err(|_| RuntimeError::Rcon(format!("timed out probing 127.0.0.1:{port}")))??;
    Ok(port)
}

pub(crate) async fn connect_rcon(
    layout: &ProjectLayout,
    port: u16,
) -> RtResult<crate::rcon::RconClient> {
    let path = layout.rcon_secret_file();
    let secret = std::fs::read_to_string(&path).map_err(|e| RuntimeError::io(path, e))?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    crate::rcon::connect(addr, secret.trim()).await
}

/// Read the configured RCON port from server.properties.
pub fn properties_port(properties_path: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(properties_path).ok()?;
    PropertiesFile::parse(&text)
        .get("rcon.port")?
        .trim()
        .parse()
        .ok()
}

fn accepts_connections(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

/// Catch common game-port collisions before launching the JVM. Minecraft
/// handles other bind addresses and any race after this preflight.
fn ensure_game_port_free(properties: &PropertiesFile, port: u16) -> RtResult<()> {
    let loopback = [
        IpAddr::from(Ipv4Addr::LOCALHOST),
        IpAddr::from(Ipv6Addr::LOCALHOST),
    ];
    let bind_ip = properties.get("server-ip").unwrap_or_default().trim();
    let explicit_addr = bind_ip.parse::<IpAddr>();
    let addresses: &[IpAddr] = match &explicit_addr {
        Ok(ip) if !ip.is_unspecified() => std::slice::from_ref(ip),
        Ok(_) => &loopback,
        Err(_) if bind_ip.is_empty() || bind_ip.eq_ignore_ascii_case("localhost") => &loopback,
        Err(_) => return Ok(()),
    };
    if addresses
        .iter()
        .any(|ip| accepts_connections(SocketAddr::new(*ip, port)))
    {
        return Err(RuntimeError::Other(format!(
            "game port {port} is already in use — stop the existing listener or change this project's port with `cubecli project config port=<free port>`"
        )));
    }
    Ok(())
}

/// Refuse to boot when something already listens on the project's RCON port.
/// Vanilla only *logs* a failed rcon bind and runs RCON-less — console,
/// RCON-based stop, whitelist, and ops would all silently degrade. The usual
/// cause is a second cubecli project: every project's default rcon.port is
/// 25575. A connection that is *refused* means the port is free (TIME_WAIT
/// sockets don't accept connections), so this cannot false-positive on a
/// freshly stopped server.
pub fn ensure_rcon_port_free(properties_path: &Path) -> RtResult<()> {
    let Some(port) = properties_port(properties_path) else {
        return Ok(()); // no managed properties yet — nothing to guard
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    if accepts_connections(addr) {
        return Err(RuntimeError::Other(format!(
            "rcon port {port} is already in use — the server would boot without a working console. \
             Another server (often another cubecli project) owns it; \
             move this project's port with `cubecli project config rcon-port=<free port>` \
             and start again"
        )));
    }
    Ok(())
}

#[async_trait]
impl RuntimeBackend for NativeBackend {
    fn id(&self) -> RuntimeId {
        RuntimeId::Native
    }

    async fn start(&self, project: &ProjectHandle) -> Result<RuntimeStatus> {
        use cubecli_core::tuning::storage;
        let mut lock = storage::open_lock(project.layout())?;
        let _guard = lock.try_write().map_err(storage::lock_error)?;
        let status = self.status(project).await?;
        if status.is_running() {
            return Ok(status);
        }
        storage::recover(project)?;
        let meta = project.meta();
        if !meta.server.eula_accepted {
            return Err(CoreError::EulaNotAccepted);
        }
        let launch = meta
            .server
            .launch
            .clone()
            .ok_or_else(|| CoreError::Runtime("server is not provisioned yet".into()))?;
        if meta.server.java_version == 0 {
            return Err(CoreError::Runtime(
                "java version unknown — provisioning is incomplete".into(),
            ));
        }
        if meta.runtime.port == meta.runtime.rcon_port {
            return Err(CoreError::Runtime(format!(
                "game and RCON both use port {} — set a different `rcon-port` with `cubecli project config`",
                meta.runtime.port
            )));
        }

        let layout = project.layout();
        let properties_path = layout.root().join("server.properties");
        let properties = PropertiesFile::read(&properties_path)?;
        ensure_game_port_free(&properties, meta.runtime.port)?;
        layout
            .ensure_state_dirs()
            .map_err(|e| CoreError::io(layout.state_dir(), e))?;

        // Keep managed files consistent before boot (idempotent).
        cubecli_core::managed_files::write_eula(layout, true)?;
        cubecli_core::managed_files::sync_server_properties(meta, layout)?;
        // A taken RCON port means a console-less server — fail loudly here
        // instead of letting vanilla log a BindException and limp on.
        ensure_rcon_port_free(&properties_path).map_err(|e| {
            CoreError::Runtime(format!(
                "cannot start: {e} — hint: pick a free rcon port per running server"
            ))
        })?;

        let java = self
            .locator
            .locate(JavaRequirement {
                major: meta.server.java_version,
            })
            .map_err(|e| {
                CoreError::Runtime(format!(
                    "cannot start: {e} — hint: {}",
                    e.hint().unwrap_or_default()
                ))
            })?;

        let argv = launch.argv(&java.java_bin);
        // Explicit max-heap wins over provider-authored flags. Jar launches
        // only — ArgFile JVM flags live in user_jvm_args.txt (rewritten by
        // managed_files::apply_max_heap), and Script launches are opaque.
        let argv = if matches!(launch, cubecli_core::model::LaunchSpec::Jar { .. }) {
            let merged =
                cubecli_core::jvm::merge_jvm_args(&argv[1..], meta.runtime.max_heap.as_deref());
            std::iter::once(argv[0].clone())
                .chain(merged)
                .collect::<Vec<String>>()
        } else {
            argv
        };
        let pid = spawn::spawn_detached(
            &java.java_bin,
            &argv,
            project.root(),
            &project.layout().server_log(),
        )?;

        let started_at = chrono::Utc::now();
        pidfile::write(
            &project.layout().pidfile(),
            &pidfile::PidFile {
                pid,
                started_at,
                argv,
                java_feature: java.feature,
                rcon_port: Some(meta.runtime.rcon_port),
            },
        )?;
        stop::clear_manual_stop(project.layout());

        Ok(RuntimeStatus::Running {
            pid: Some(pid),
            started_at: Some(started_at),
        })
    }

    async fn stop(&self, project: &ProjectHandle, grace: StopGrace) -> Result<StopOutcome> {
        stop::graceful(project.layout(), grace, true)
            .await
            .map_err(CoreError::from)
    }

    async fn restart(&self, project: &ProjectHandle) -> Result<RuntimeStatus> {
        // Not a manual stop: restart is daemon-initiated (cron) or a user
        // convenience — it must not leave the manually-stopped marker down,
        // or a failed start would read as "user stopped it" and the daemon
        // would never recover the server.
        stop::graceful(project.layout(), StopGrace::default(), false)
            .await
            .map_err(CoreError::from)?;
        self.start(project).await
    }

    /// Process liveness includes startup. The CLI probes RCON separately
    /// when it needs to report console readiness.
    async fn status(&self, project: &ProjectHandle) -> Result<RuntimeStatus> {
        let layout = project.layout();
        let pf = pidfile::read(&layout.pidfile())?;

        let Some(pf) = pf else {
            return Ok(RuntimeStatus::Stopped { clean: true });
        };

        if signals::pid_alive(pf.pid) {
            return Ok(RuntimeStatus::Running {
                pid: Some(pf.pid),
                started_at: Some(pf.started_at),
            });
        }

        Ok(RuntimeStatus::Stopped { clean: false })
    }

    async fn tail_logs(
        &self,
        project: &ProjectHandle,
        tx: mpsc::Sender<String>,
        cancel: CancellationToken,
    ) -> Result<()> {
        tail::follow(project.layout().server_log(), tx, cancel)
            .await
            .map_err(CoreError::from)
    }

    async fn read_logs(&self, project: &ProjectHandle, lines: usize) -> Result<Vec<String>> {
        tail::last_lines(&project.layout().server_log(), lines).map_err(CoreError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties_with_port(dir: &Path, port: u16) -> std::path::PathBuf {
        let path = dir.join("server.properties");
        std::fs::write(&path, format!("rcon.port={port}\n")).unwrap();
        path
    }

    #[test]
    fn rcon_port_free_when_nothing_listens() {
        let tmp = tempfile::tempdir().unwrap();
        // port 9 (discard) is never listened on in test environments
        assert!(ensure_rcon_port_free(&properties_with_port(tmp.path(), 9)).is_ok());
        // a missing properties file is not an error either
        assert!(ensure_rcon_port_free(&tmp.path().join("absent.properties")).is_ok());
    }

    #[test]
    fn rcon_port_taken_is_a_loud_error() {
        let tmp = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let err = ensure_rcon_port_free(&properties_with_port(tmp.path(), port)).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains(&format!("rcon port {port} is already in use")),
            "{message}"
        );
        assert!(
            message.contains("rcon-port"),
            "{message} should hint at the fix"
        );
    }

    #[test]
    fn properties_port_parses_and_tolerates_junk() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("server.properties");
        std::fs::write(&path, "# comment\nmotd=hi\nrcon.port= 25590 \n").unwrap();
        assert_eq!(properties_port(&path), Some(25590));
        std::fs::write(&path, "no-rcon-here\n").unwrap();
        assert_eq!(properties_port(&path), None);
    }
}
