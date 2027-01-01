use std::path::PathBuf;
use std::sync::Arc;

use cubecli_core::managed_files;
use cubecli_core::model::CoreKind;
use cubecli_core::pipeline::ProvisionOptions;
use cubecli_core::registry::{Registry, RegistryEntry};
use cubecli_core::{CoreError, ProjectLayout};
use cubecli_providers::CoreRegistry;
use cubecli_tui::{FetchPayload, FetchRequest, Fetcher, WizardAnswers, WizardOutcome};

use crate::context::AppContext;
use crate::exit::UserError;
use crate::output::ConsoleProgress;

pub async fn create(
    path: Option<PathBuf>,
    mut yes: bool,
    core: Option<String>,
    mc_version: Option<String>,
    from_pack: Option<PathBuf>,
) -> Result<(), UserError> {
    let root = path.unwrap_or_else(|| PathBuf::from("."));
    let layout = ProjectLayout::new(&root);

    if layout.meta_file().exists() {
        return Err(UserError::new(format!(
            "{} already contains a project (.cubecli.meta exists)",
            layout.root().display()
        )));
    }

    // The directory must be empty: refuse to mix with existing files.
    // (.DS_Store is macOS noise — ignore it.)
    let mut entries = match std::fs::read_dir(&root) {
        Ok(rd) => rd.filter_map(|e| e.ok()).collect::<Vec<_>>(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(UserError::new(format!(
                "directory {} does not exist",
                layout.root().display()
            ))
            .with_hint("create it first, or check the path"));
        }
        Err(e) => return Err(UserError::from(CoreError::io(&root, e))),
    };
    entries.retain(|e| e.file_name().to_string_lossy() != ".DS_Store");
    if !entries.is_empty() {
        let listed = entries
            .iter()
            .take(5)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(UserError::from(CoreError::DirNotEmpty {
            path: root.canonicalize().unwrap_or_else(|_| root.clone()),
        })
        .with_hint(format!(
            "found: {listed}{}",
            if entries.len() > 5 { ", …" } else { "" }
        )));
    }

    let ctx = AppContext::load()?;
    let slug = dir_slug(&root);

    // A pack drives the project shape (core + MC version, unless explicitly
    // overridden) and implies non-interactive creation. The input may be a
    // local file or a modrinth.com modpack page URL.
    let bundle = match &from_pack {
        Some(pack_path) => {
            let (bundle, source_label) =
                crate::commands::pack::acquire_pack(&ctx, pack_path).await?;
            println!("  pack source: {source_label}");
            crate::commands::pack::guard_pack_sources(&ctx, &bundle)?;
            yes = true;
            Some(bundle)
        }
        None => None,
    };
    if (core.is_some() || mc_version.is_some()) && !yes {
        return Err(UserError::new("--core/--mc-version need --yes")
            .with_hint("or use --from-pack, which implies non-interactive creation"));
    }

    let answers = if yes {
        // Non-interactive defaults; the exact latest build resolves at provision.
        let mut a = WizardAnswers::defaults(slug);
        // The pack names the core + MC version; explicit flags win.
        if let Some(bundle) = &bundle {
            println!(
                "creating from pack `{}` ({} {})",
                if bundle.doc.name.is_empty() {
                    "?"
                } else {
                    &bundle.doc.name
                },
                bundle.doc.core.slug(),
                bundle.doc.mc_version
            );
            a.core = Some(bundle.doc.core);
            a.mc_version = Some(bundle.doc.mc_version.clone());
        }
        let core_kind = match core.as_deref() {
            Some(name) => CoreKind::parse(name).ok_or_else(|| {
                UserError::new(format!("unknown core `{name}`"))
                    .with_hint("one of: vanilla, paper, purpur, fabric, neoforge, forge")
            })?,
            None => bundle
                .as_ref()
                .map(|b| b.doc.core)
                .unwrap_or(CoreKind::Paper),
        };
        a.core = Some(core_kind);
        a.mc_version = Some(
            mc_version
                .clone()
                .or_else(|| bundle.as_ref().map(|b| b.doc.mc_version.clone()))
                .unwrap_or_else(|| "1.21.8".into()),
        );
        a
    } else {
        match cubecli_tui::run_wizard(WizardAnswers::defaults(slug), wizard_fetcher(&ctx)).await {
            Ok(WizardOutcome::Answers(a)) => a,
            Ok(WizardOutcome::Aborted) => {
                println!("aborted — nothing was written");
                return Ok(());
            }
            Err(e) => return Err(UserError::new(e.to_string())),
        }
    };

    let mut meta = answers
        .clone()
        .into_project_meta()
        .map_err(UserError::from)?;
    if let Some(pack) = &bundle
        && pack.doc.core == meta.server.core
        && pack.doc.mc_version == meta.server.mc_version
        && !pack.doc.loader_version.is_empty()
    {
        meta.server.core_build.clone_from(&pack.doc.loader_version);
    }
    // A global default backend (`~/.cubecli/config.toml`) seeds new
    // projects; per-project config still wins afterwards.
    if ctx.config.default_backend != cubecli_core::model::Backend::Native {
        meta.runtime.backend = ctx.config.default_backend;
        println!(
            "  backend: {} (default from ~/.cubecli/config.toml — needs Docker)",
            meta.runtime.backend.slug()
        );
    }

    // RCON ports must be unique per *running* server — vanilla only logs a
    // failed rcon bind and runs console-less. The wizard doesn't ask, so
    // seed the default port only when no known project already claims it.
    if let Some(port) = free_rcon_port(&ctx, meta.runtime.rcon_port) {
        println!(
            "  note: rcon port moved to {port} — {} is already claimed by another cubecli project",
            meta.runtime.rcon_port
        );
        meta.runtime.rcon_port = port;
    }

    // Persist the project skeleton first so metadata survives even if the
    // core download fails midway (re-running create is refused; use start).
    layout
        .ensure_state_dirs()
        .map_err(|e| UserError::from(CoreError::io(layout.state_dir(), e)))?;
    managed_files::write_eula(&layout, meta.server.eula_accepted)?;
    managed_files::sync_server_properties(&meta, &layout)?;
    // Resolve wizard-provided player names to UUIDs now (Mojang profiles
    // API) so whitelist.json/ops.json are usable on first boot. Failures are
    // non-fatal: `project whitelist add` on a running server resolves via
    // RCON instead.
    let mut uuids = std::collections::HashMap::new();
    for name in meta.server.whitelist.iter().chain(&meta.server.ops) {
        if uuids.contains_key(name) {
            continue;
        }
        match ctx.cores.mojang().uuid_for_name(name).await {
            Ok(uuid) => {
                uuids.insert(name.clone(), uuid);
            }
            Err(e) => println!(
                "  note: no UUID for `{name}` ({e}) — they won't be in the player lists yet"
            ),
        }
    }
    let unresolved = managed_files::write_player_lists(&meta, &layout, &|n| uuids.get(n).cloned())?;
    for name in unresolved {
        println!("  note: `{name}` missing from the player lists (no UUID)");
    }
    meta.save(layout.meta_file())?;

    let mut registry = Registry::load(ctx.global.registry_file())?;
    registry.upsert(RegistryEntry {
        slug: meta.project.slug.clone(),
        path: root.canonicalize().unwrap_or_else(|_| root.clone()),
        created_at: meta.project.created_at,
    });
    registry.save(ctx.global.registry_file())?;

    // Provision the core: download, run installers, resolve Java.
    // CUBECLI_NO_DOWNLOAD=1 skips the network work (used by the offline
    // integration suite; `project start` provisions on demand later).
    if std::env::var("CUBECLI_NO_DOWNLOAD").as_deref() == Ok("1") {
        println!("CUBECLI_NO_DOWNLOAD set — core download deferred to first start");
        // Overrides are pure fs — they still apply so offline tests see the
        // final layout; mod installs defer to the network path.
        if let Some(bundle) = &bundle {
            let overrides =
                cubecli_core::pipeline::pack::apply_overrides(&layout, &meta, &bundle.overrides)
                    .map_err(UserError::from)?;
            if bundle.doc.direct_files.is_empty() {
                cubecli_core::pack::update::record(&layout, bundle)?;
            }
            println!(
                "  pack: {} override file(s) applied (mod installs deferred to first start)",
                overrides.copied.len()
            );
        }
        return Ok(());
    }
    println!(
        "provisioning {} {}…",
        meta.server.core.display_name(),
        meta.server.mc_version
    );
    let provider = ctx.cores.get(meta.server.core)?;
    let build = if meta.server.core_build == "latest" {
        ""
    } else {
        meta.server.core_build.as_str()
    };
    let plan = provider
        .install_plan(&meta.server.mc_version, build)
        .await
        .map_err(UserError::from)?;
    let progress = ConsoleProgress::new();
    let options =
        ProvisionOptions::new(ctx.fetcher.as_ref(), &ctx.java, ctx.java_installer.as_ref());
    let options = ProvisionOptions {
        progress: &progress,
        ..options
    };
    let report = cubecli_core::pipeline::provision::provision(&layout, &plan, &options)
        .await
        .map_err(UserError::from)?;

    meta.server.launch = Some(report.launch);
    meta.server.java_version = report.java.feature;
    meta.save(layout.meta_file())?;

    // The pack's mods + overrides land after provisioning (the pack's
    // downloads need the network and the target dirs to exist).
    let pack_install = match &bundle {
        Some(bundle) => {
            let mut handle = cubecli_core::ProjectHandle::open(ProjectLayout::new(&root))
                .map_err(UserError::from)?;
            let (install, overrides) =
                crate::commands::pack::install_bundle(&ctx, &mut handle, bundle).await?;
            crate::commands::pack::print_pack_report(
                &install,
                &overrides,
                &crate::commands::tools::ReportChannel::Stdout,
            );
            Some(install)
        }
        None => None,
    };

    println!(
        "created project `{}` in {}",
        meta.project.slug,
        layout.root().display()
    );
    println!(
        "  core: {} {} (java {})",
        meta.server.core.display_name(),
        meta.server.mc_version,
        meta.server.java_version
    );
    println!(
        "  port: {} · pvp: {} · restart: {}",
        meta.runtime.port,
        on_off(meta.runtime.pvp),
        meta.runtime.restart_policy.slug()
    );
    if let Some(install) = &pack_install {
        println!(
            "  pack: {} mod(s) installed, {} failed",
            install.installed.len(),
            install.failed.len()
        );
    }
    if !meta.server.eula_accepted {
        println!("  note: EULA not accepted yet — `project start` will refuse until it is");
    }
    println!("next: `cubecli project start`");
    Ok(())
}

/// Live version lists from the provider layer.
fn wizard_fetcher(ctx: &AppContext) -> Fetcher {
    let cores: Arc<CoreRegistry> = ctx.cores.clone();
    Arc::new(move |req: FetchRequest| {
        let cores = cores.clone();
        Box::pin(async move {
            match req {
                FetchRequest::McVersions(kind) => match cores.get(kind) {
                    Ok(provider) => provider
                        .list_versions()
                        .await
                        .map(FetchPayload::McVersions)
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                },
            }
        })
    })
}

/// The first RCON port at or above `wanted` that no registered project's
/// metadata claims (None = `wanted` itself is free). Registered projects
/// that were deleted by hand simply won't load — their claim lapses.
fn free_rcon_port(ctx: &AppContext, wanted: u16) -> Option<u16> {
    let registry = Registry::load(ctx.global.registry_file()).ok()?;
    let claimed: Vec<u16> = registry
        .projects
        .iter()
        .filter_map(|entry| {
            cubecli_core::ProjectMeta::load(entry.path.join(".cubecli.meta"))
                .ok()
                .map(|meta| meta.runtime.rcon_port)
        })
        .collect();
    let mut candidate = wanted;
    while claimed.contains(&candidate) {
        candidate = candidate.checked_add(1).expect("exhausted the port range");
    }
    if candidate == wanted {
        None
    } else {
        Some(candidate)
    }
}

/// Directory name → project slug (fallback "server").
fn dir_slug(root: &std::path::Path) -> String {
    let name = root
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "server".into());
    if name.is_empty() {
        "server".into()
    } else {
        name
    }
}

fn on_off(v: bool) -> &'static str {
    if v { "on" } else { "off" }
}
