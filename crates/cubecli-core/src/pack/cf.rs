//! CurseForge modpack `manifest.json` parsing.
//!
//! Real manifests carry `minecraft.version`, `minecraft.modLoaders[].id`
//! (e.g. `forge-47.2.0`), and a `files` list of `{projectID, fileID,
//! required}` — provider-internal ids that the install pipeline resolves
//! through `AddonSource::resolve_id`.

use serde_json::Value;

use crate::error::{CoreError, Result};
use crate::model::{AddonSourceId, CoreKind};
use crate::pack::{PackDocument, PackMod};

/// Parse a CurseForge manifest. Returns the document plus warnings about
/// skipped entries.
pub fn parse_manifest(json: &Value) -> Result<(PackDocument, Vec<String>)> {
    let mut warnings = Vec::new();

    let mc_version = json
        .pointer("/minecraft/version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if mc_version.is_empty() {
        return Err(CoreError::invalid_config(
            "pack",
            "manifest has no minecraft.version",
        ));
    }

    // The loader lives at minecraft.modLoaders[0].id ("forge-47.2.0"); some
    // hand-authored manifests use a top-level "modloader" instead.
    let loader_id = json
        .pointer("/minecraft/modLoaders/0/id")
        .and_then(Value::as_str)
        .or_else(|| json.get("modloader").and_then(Value::as_str));
    let core = match loader_id {
        Some(id) => match id.split_once('-') {
            Some((kind, _build)) => CoreKind::parse(kind).ok_or_else(|| {
                CoreError::invalid_config(
                    "pack",
                    format!("unsupported CurseForge modloader `{id}` — cubecli supports fabric, neoforge, forge, vanilla"),
                )
            })?,
            None => {
                return Err(CoreError::invalid_config(
                    "pack",
                    format!("malformed modloader id `{id}` (expected e.g. `forge-47.2.0`)"),
                ));
            }
        },
        None => {
            warnings.push("manifest declares no modloader — treating as vanilla".to_string());
            CoreKind::Vanilla
        }
    };

    let mut mods = Vec::new();
    for file in json
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let project_id = file.get("projectID").and_then(Value::as_u64);
        let file_id = file.get("fileID").and_then(Value::as_u64);
        let (Some(project_id), Some(file_id)) = (project_id, file_id) else {
            warnings.push(format!(
                "skipped a malformed file entry: {}",
                serde_json::to_string(file).unwrap_or_default()
            ));
            continue;
        };
        if file.get("required").and_then(Value::as_bool) == Some(false) {
            warnings.push(format!(
                "skipped optional CurseForge file (project {project_id}, file {file_id})"
            ));
            continue;
        }
        mods.push(PackMod {
            source: AddonSourceId::CurseForge,
            slug: String::new(),
            version: None,
            provider_ref: Some(format!("{project_id}:{file_id}")),
        });
    }

    Ok((
        PackDocument {
            format_version: crate::pack::FORMAT_VERSION,
            name: json
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            core,
            mc_version,
            mods,
            direct_files: Vec::new(),
            ..PackDocument::default()
        },
        warnings,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_manifest_parses_modloaders_array_and_top_level_fallback() {
        let (doc, warnings) = parse_manifest(&serde_json::json!({
            "name": "pack",
            "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "forge-47.2.0"}]},
            "files": [{"projectID": 1, "fileID": 2}]
        }))
        .unwrap();
        assert_eq!(doc.core, CoreKind::Forge);
        assert_eq!(doc.mc_version, "1.20.1");
        assert_eq!(doc.mods.len(), 1);
        assert_eq!(doc.mods[0].provider_ref.as_deref(), Some("1:2"));
        assert!(warnings.is_empty());

        let (doc, _) = parse_manifest(&serde_json::json!({
            "minecraft": {"version": "1.21.1"},
            "modloader": "fabric-0.16.0",
            "files": []
        }))
        .unwrap();
        assert_eq!(doc.core, CoreKind::Fabric);
    }

    #[test]
    fn cf_manifest_skips_optional_files_and_rejects_unknown_loader() {
        let (doc, warnings) = parse_manifest(&serde_json::json!({
            "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "forge-1"}]},
            "files": [
                {"projectID": 1, "fileID": 2, "required": true},
                {"projectID": 3, "fileID": 4, "required": false}
            ]
        }))
        .unwrap();
        assert_eq!(doc.mods.len(), 1);
        assert!(warnings.iter().any(|w| w.contains("optional")));

        let err = parse_manifest(&serde_json::json!({
            "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "rift-1.0"}]},
            "files": []
        }))
        .unwrap_err();
        assert!(err.to_string().contains("rift"), "{err}");

        // no loader at all → vanilla with a warning
        let (doc, warnings) = parse_manifest(&serde_json::json!({
            "minecraft": {"version": "1.20.1"},
            "files": []
        }))
        .unwrap();
        assert_eq!(doc.core, CoreKind::Vanilla);
        assert!(warnings.iter().any(|w| w.contains("vanilla")));
    }
}
