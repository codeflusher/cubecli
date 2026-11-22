//! Server files cubecli manages: EULA, `server.properties` (targeted keys
//! only), the RCON secret, and the player lists.

use crate::error::{CoreError, Result};
use crate::meta::ProjectMeta;
use crate::paths::ProjectLayout;
use crate::properties::PropertiesFile;

/// Read the project's RCON password, generating and persisting one (mode
/// 0600) when missing.
pub fn rcon_secret(layout: &ProjectLayout) -> Result<String> {
    let path = layout.rcon_secret_file();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let secret = generate_secret();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
    }
    std::fs::write(&path, &secret).map_err(|e| CoreError::io(&path, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| CoreError::io(&path, e))?;
    }
    Ok(secret)
}

/// 32 hex chars of OS-seeded randomness — plenty for an RCON password bound
/// to loopback.
fn generate_secret() -> String {
    use rand::RngExt as _;
    let mut bytes = [0u8; 16];
    rand::rng().fill(bytes.as_mut_slice());
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Write `eula.txt`. `true` is only ever written because the user explicitly
/// accepted (wizard) — nothing else in the tool may flip it.
pub fn write_eula(layout: &ProjectLayout, accepted: bool) -> Result<()> {
    let path = layout.root().join("eula.txt");
    let text = if accepted {
        "# Accepted via cubecli create\neula=true\n"
    } else {
        "# Not accepted yet — `cubecli` will refuse to start until the EULA is accepted\neula=false\n"
    };
    std::fs::write(&path, text).map_err(|e| CoreError::io(&path, e))
}

/// Rewrite the `-Xmx` line in `user_jvm_args.txt` (forge/neoforge launch via
/// `@argfile`, so the JVM flags live in that file, not in the argv). Returns
/// true when the file changed; a missing file means nothing to manage.
pub fn apply_max_heap(layout: &ProjectLayout, value: Option<&str>) -> Result<bool> {
    let path = layout.root().join("user_jvm_args.txt");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(false);
    };
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| !line.starts_with("-Xms") && !line.starts_with("-Xmx"))
        .map(str::to_string)
        .collect();
    if let Some(v) = value {
        lines.push(format!("-Xmx{v}"));
    }
    let new_text = lines.join("\n") + "\n";
    if new_text == text {
        return Ok(false);
    }
    std::fs::write(&path, &new_text).map_err(|e| CoreError::io(&path, e))?;
    Ok(true)
}

/// Sync cubecli-managed keys into `server.properties` (targeted line edits;
/// other content is untouched). Returns true when anything changed.
pub fn sync_server_properties(meta: &ProjectMeta, layout: &ProjectLayout) -> Result<bool> {
    let path = layout.root().join("server.properties");
    let secret = rcon_secret(layout)?;
    let mut props = PropertiesFile::read(&path)?;
    let changed = props.apply(&[
        ("server-port", &meta.runtime.port.to_string()),
        ("pvp", if meta.runtime.pvp { "true" } else { "false" }),
        ("level-name", &meta.runtime.level_name),
        (
            "motd",
            &format!("{} — powered by cubecli", meta.project.slug),
        ),
        // whitelist derives from the meta list: entries exist → check them
        (
            "white-list",
            if meta.server.whitelist.is_empty() {
                "false"
            } else {
                "true"
            },
        ),
        ("enable-rcon", "true"),
        ("rcon.port", &meta.runtime.rcon_port.to_string()),
        ("rcon.password", &secret),
    ]);
    if changed {
        props.write(&path)?;
    }
    Ok(changed)
}

/// Synchronous name→UUID lookup (dashed form). The caller owns the network:
/// Mojang profiles when the server is stopped, or a prebuilt map straight
/// from RCON-resolved entries.
pub type UuidResolve<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// Write `whitelist.json` / `ops.json` from the meta lists.
///
/// Vanilla requires UUID+name pairs; names the resolver can't answer for are
/// skipped and reported back so the caller can tell the user (a wrong or
/// missing UUID would silently kick the player anyway).
///
/// Returns the names that could not be resolved.
pub fn write_player_lists(
    meta: &ProjectMeta,
    layout: &ProjectLayout,
    resolve: &UuidResolve,
) -> Result<Vec<String>> {
    let mut unresolved = Vec::new();
    write_list(
        "whitelist.json",
        &meta.server.whitelist,
        layout,
        resolve,
        &mut unresolved,
        false,
    )?;
    write_list(
        "ops.json",
        &meta.server.ops,
        layout,
        resolve,
        &mut unresolved,
        true,
    )?;
    Ok(unresolved)
}

#[allow(clippy::too_many_arguments)]
fn write_list(
    file: &str,
    names: &[String],
    layout: &ProjectLayout,
    resolve: &UuidResolve,
    unresolved: &mut Vec<String>,
    ops: bool,
) -> Result<()> {
    let mut entries = Vec::new();
    for name in names {
        match resolve(name) {
            // Vanilla deserializes a missing `level` as 0 — an operator with
            // no permissions. Write what the `op` command itself would: the
            // default `op-permission-level` (4) and no bypass.
            Some(uuid) => entries.push(if ops {
                serde_json::json!({
                    "uuid": uuid,
                    "name": name,
                    "level": 4,
                    "bypassesPlayerLimit": false
                })
            } else {
                serde_json::json!({ "uuid": uuid, "name": name })
            }),
            None => {
                unresolved.push(name.clone());
                continue;
            }
        }
    }
    let path = layout.root().join(file);
    let json = serde_json::to_string_pretty(&entries)
        .map_err(|e| CoreError::Meta(format!("cannot serialize {file}: {e}")))?;
    std::fs::write(&path, json + "\n").map_err(|e| CoreError::io(&path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> (tempfile::TempDir, ProjectLayout) {
        let tmp = tempfile::tempdir().unwrap();
        let layout = ProjectLayout::new(tmp.path());
        layout.ensure_state_dirs().unwrap();
        (tmp, layout)
    }

    #[test]
    fn secret_is_generated_once_and_persisted() {
        let (_tmp, layout) = layout();
        let first = rcon_secret(&layout).unwrap();
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(rcon_secret(&layout).unwrap(), first);
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_is_0600() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let _ = rcon_secret(&layout).unwrap();
        let mode = std::fs::metadata(layout.rcon_secret_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn eula_explicit_only() {
        let (_tmp, layout) = layout();
        write_eula(&layout, true).unwrap();
        assert!(
            std::fs::read_to_string(layout.root().join("eula.txt"))
                .unwrap()
                .contains("eula=true")
        );
        write_eula(&layout, false).unwrap();
        assert!(
            std::fs::read_to_string(layout.root().join("eula.txt"))
                .unwrap()
                .contains("eula=false")
        );
    }

    #[test]
    fn properties_sync_is_idempotent_and_preserves_content() {
        let (_tmp, layout) = layout();
        std::fs::write(
            layout.root().join("server.properties"),
            "# my edits\nview-distance=12\n",
        )
        .unwrap();

        let meta = ProjectMeta::default();
        assert!(sync_server_properties(&meta, &layout).unwrap());
        assert!(!sync_server_properties(&meta, &layout).unwrap());

        let text = std::fs::read_to_string(layout.root().join("server.properties")).unwrap();
        assert!(text.contains("# my edits"));
        assert!(text.contains("view-distance=12"));
        assert!(text.contains("server-port=25565"));
        assert!(text.contains("enable-rcon=true"));
        assert!(text.contains("rcon.port=25575"));
    }

    #[test]
    fn player_lists_created_empty() {
        let (_tmp, layout) = layout();
        let meta = ProjectMeta::default();
        let unresolved =
            write_player_lists(&meta, &layout, &|_| unreachable!("no names to resolve")).unwrap();
        assert!(unresolved.is_empty());
        assert_eq!(
            std::fs::read_to_string(layout.root().join("ops.json")).unwrap(),
            "[]\n"
        );
        assert_eq!(
            std::fs::read_to_string(layout.root().join("whitelist.json")).unwrap(),
            "[]\n"
        );
    }

    #[test]
    fn player_lists_write_uuid_entries_and_report_unresolved() {
        let (_tmp, layout) = layout();
        let mut meta = ProjectMeta::default();
        meta.server.whitelist = vec!["alice".into(), "ghost".into()];
        meta.server.ops = vec!["bob".into()];

        let known = [("alice", "uuid-alice"), ("bob", "uuid-bob")]
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        let unresolved = write_player_lists(&meta, &layout, &|n: &str| {
            known.get(n).map(|s| s.to_string())
        })
        .unwrap();
        assert_eq!(unresolved, vec!["ghost".to_string()]);

        let whitelist: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(layout.root().join("whitelist.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            whitelist,
            serde_json::json!([{ "uuid": "uuid-alice", "name": "alice" }])
        );
        let ops: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(layout.root().join("ops.json")).unwrap())
                .unwrap();
        assert_eq!(
            ops,
            serde_json::json!([{
                "uuid": "uuid-bob",
                "name": "bob",
                "level": 4,
                "bypassesPlayerLimit": false
            }]),
            "ops entries must carry permission level 4 — a missing level loads as 0 (powerless)"
        );
    }

    #[test]
    fn whitelist_flag_follows_the_meta_list() {
        let (_tmp, layout) = layout();
        let mut meta = ProjectMeta::default();

        // empty list → white-list=false
        sync_server_properties(&meta, &layout).unwrap();
        let text = std::fs::read_to_string(layout.root().join("server.properties")).unwrap();
        assert!(text.contains("white-list=false"), "{text}");

        // entries → white-list=true
        meta.server.whitelist = vec!["alice".into()];
        sync_server_properties(&meta, &layout).unwrap();
        let text = std::fs::read_to_string(layout.root().join("server.properties")).unwrap();
        assert!(text.contains("white-list=true"), "{text}");
        assert!(!text.contains("white-list=false"), "{text}");
    }
}
