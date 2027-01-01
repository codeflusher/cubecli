//! Modrinth `.mrpack` index (`modrinth.index.json`) parsing and export-side
//! index building.
//!
//! `files[]` entries carry everything a server needs: a CDN url, sha1 hash,
//! and target path — mapped straight to [`PackDirectFile`] so imports need no
//! source resolution. `env.server == "unsupported"` files (client-only) are
//! skipped with a warning.

use serde_json::Value;

use crate::error::{CoreError, Result};
use crate::model::CoreKind;
use crate::pack::{PackDirectFile, PackDocument};

/// Parse a Modrinth index. Returns the document plus warnings about skipped
/// entries.
pub fn parse_index(json: &Value) -> Result<(PackDocument, Vec<String>)> {
    let mut warnings = Vec::new();

    if json.get("game").and_then(Value::as_str) != Some("minecraft") {
        return Err(CoreError::invalid_config(
            "pack",
            "modrinth index has no \"game\": \"minecraft\" — not a Minecraft pack",
        ));
    }

    // dependencies: "minecraft" is required; one loader key may be present.
    let mut mc_version = String::new();
    let mut core = None;
    let mut loader_version = String::new();
    let deps = json.get("dependencies").and_then(Value::as_object);
    for (key, value) in deps.into_iter().flatten() {
        let version = value.as_str().unwrap_or_default().to_string();
        if key != "minecraft" {
            if core.is_some()
                || version.is_empty()
                || !version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-+_".contains(&b))
            {
                return Err(CoreError::invalid_config(
                    "pack",
                    "invalid or multiple loader versions",
                ));
            }
            loader_version = version.clone();
        }
        match key.as_str() {
            "minecraft" => mc_version = version,
            "fabric-loader" => core = Some(CoreKind::Fabric),
            "forge" => core = Some(CoreKind::Forge),
            "neoforge" => core = Some(CoreKind::NeoForge),
            other => {
                return Err(CoreError::invalid_config(
                    "pack",
                    format!(
                        "unsupported modloader `{other}` in the pack dependencies — cubecli supports fabric-loader, forge, neoforge"
                    ),
                ));
            }
        }
    }
    if mc_version.is_empty() {
        return Err(CoreError::invalid_config(
            "pack",
            "modrinth index has no minecraft version in dependencies",
        ));
    }
    let core = core.unwrap_or_else(|| {
        warnings.push(
            "index declares no modloader — treating as vanilla (mods may not be loadable)"
                .to_string(),
        );
        CoreKind::Vanilla
    });

    if !json["files"].is_array() {
        return Err(CoreError::invalid_config(
            "pack",
            "missing Modrinth files array",
        ));
    }
    let mut direct_files = Vec::new();
    for file in json
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let path = file.get("path").and_then(Value::as_str).unwrap_or_default();
        let Some(path) = crate::pack::safe_rel_path(path) else {
            return Err(CoreError::invalid_config(
                "pack",
                format!(
                    "file path `{}` escapes the project root — refusing",
                    file.get("path").and_then(Value::as_str).unwrap_or("")
                ),
            ));
        };
        let env_server = file.pointer("/env/server").and_then(Value::as_str);
        if env_server == Some("unsupported") {
            warnings.push(format!(
                "skipped client-only file `{}` (env.server = unsupported)",
                path.display()
            ));
            continue;
        }
        let url = file
            .get("downloads")
            .and_then(Value::as_array)
            .and_then(|d| d.first())
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if url.is_empty() {
            return Err(CoreError::invalid_config(
                "pack",
                format!("file `{}` has no download url", path.display()),
            ));
        }
        direct_files.push(PackDirectFile {
            path: path
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/"),
            url,
            sha1: file
                .pointer("/hashes/sha1")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }

    Ok((
        PackDocument {
            version_id: json["versionId"].as_str().unwrap_or_default().to_owned(),
            loader_version,
            format_version: crate::pack::FORMAT_VERSION,
            name: json
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            core,
            mc_version,
            mods: Vec::new(),
            direct_files,
        },
        warnings,
    ))
}

/// One file entry of an exported index (the inverse of [`parse_index`]).
#[derive(Debug, Clone)]
pub struct MrpackFileEntry {
    pub path: String,
    pub url: String,
    pub sha1: Option<String>,
}

/// Build a `modrinth.index.json` document. `dependencies` carries the
/// minecraft version and (when known) the loader key/version.
pub fn build_index(
    name: &str,
    dependencies: &[(String, String)],
    files: &[MrpackFileEntry],
) -> String {
    let files_json: Vec<Value> = files
        .iter()
        .map(|file| {
            let mut hashes = serde_json::Map::new();
            if let Some(sha1) = &file.sha1 {
                hashes.insert("sha1".into(), Value::String(sha1.clone()));
            }
            serde_json::json!({
                "path": file.path,
                "hashes": Value::Object(hashes),
                "env": {"client": "required", "server": "required"},
                "downloads": [file.url],
            })
        })
        .collect();
    let deps_json: Value = dependencies
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect::<serde_json::Map<String, Value>>()
        .into();

    let index = serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "name": name,
        "versionId": "1.0.0",
        "files": files_json,
        "dependencies": deps_json,
    });
    serde_json::to_string_pretty(&index)
        .expect("index is a plain JSON value and must always serialize")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mrpack_maps_files_to_direct_entries_and_skips_server_unsupported() {
        let (doc, warnings) = parse_index(&serde_json::json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "pack",
            "files": [
                {"path": "mods/sodium.jar", "downloads": ["https://cdn/s.jar"], "hashes": {"sha1": "abc"}},
                {"path": "mods/client-only.jar", "downloads": ["https://cdn/c.jar"],
                 "env": {"client": "required", "server": "unsupported"}}
            ],
            "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.0"}
        }))
        .unwrap();
        assert_eq!(doc.core, CoreKind::Fabric);
        assert_eq!(doc.mc_version, "1.21.1");
        assert_eq!(doc.direct_files.len(), 1);
        assert_eq!(doc.direct_files[0].path, "mods/sodium.jar");
        assert_eq!(doc.direct_files[0].sha1.as_deref(), Some("abc"));
        assert!(warnings.iter().any(|w| w.contains("client-only")));
    }

    #[test]
    fn mrpack_loader_mapping_missing_is_vanilla_warning_unknown_is_error() {
        let (doc, warnings) = parse_index(&serde_json::json!({
            "game": "minecraft", "files": [],
            "dependencies": {"minecraft": "1.20.1"}
        }))
        .unwrap();
        assert_eq!(doc.core, CoreKind::Vanilla);
        assert!(warnings.iter().any(|w| w.contains("no modloader")));

        let (doc, _) = parse_index(&serde_json::json!({
            "game": "minecraft", "files": [],
            "dependencies": {"minecraft": "1.20.1", "neoforge": "20.0"}
        }))
        .unwrap();
        assert_eq!(doc.core, CoreKind::NeoForge);

        let err = parse_index(&serde_json::json!({
            "game": "minecraft", "files": [],
            "dependencies": {"minecraft": "1.20.1", "quilt-loader": "1.0"}
        }))
        .unwrap_err();
        assert!(err.to_string().contains("quilt"), "{err}");

        // no minecraft version at all is a hard error
        assert!(
            parse_index(&serde_json::json!({
                "game": "minecraft", "files": [], "dependencies": {}
            }))
            .is_err()
        );
    }

    #[test]
    fn build_index_produces_a_parseable_mirror() {
        let text = build_index(
            "roundtrip",
            &[
                ("minecraft".into(), "1.21.1".into()),
                ("fabric-loader".into(), "0.16.0".into()),
            ],
            &[MrpackFileEntry {
                path: "mods/sodium.jar".into(),
                url: "https://cdn/s.jar".into(),
                sha1: Some("abc".into()),
            }],
        );
        let (doc, warnings) = parse_index(&serde_json::from_str::<Value>(&text).unwrap()).unwrap();
        assert_eq!(doc.name, "roundtrip");
        assert_eq!(doc.core, CoreKind::Fabric);
        assert_eq!(doc.direct_files.len(), 1);
        assert!(warnings.is_empty());
    }
}
