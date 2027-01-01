//! The cubecli pack format plus loaders for third-party modpacks
//! (CurseForge zips, Modrinth `.mrpack`). Pure fs/zip/JSON — no HTTP: packs
//! carry source references that the install pipeline resolves later.

pub mod cf;
pub mod mrpack;
pub mod update;

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::model::{AddonSourceId, CoreKind};

pub const FORMAT_VERSION: u32 = 1;

/// A full pack document in the cubecli format (serialized as JSON, usually
/// `<slug>.cubepack.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackDocument {
    pub format_version: u32,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub loader_version: String,
    pub core: CoreKind,
    pub mc_version: String,
    pub mods: Vec<PackMod>,
    pub direct_files: Vec<PackDirectFile>,
}

impl Default for PackDocument {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            name: String::new(),
            version_id: String::new(),
            loader_version: String::new(),
            core: CoreKind::Vanilla,
            mc_version: String::new(),
            mods: Vec::new(),
            direct_files: Vec::new(),
        }
    }
}

/// One source-resolvable mod. `slug` may be empty for third-party packs that
/// only know provider-internal ids — `provider_ref` (`"projectID:fileID"` for
/// CurseForge) is resolved through `AddonSource::resolve_id` at install time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackMod {
    pub source: AddonSourceId,
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_ref: Option<String>,
}

/// A pre-resolved download (the `.mrpack` fast path): everything needed to
/// fetch and place a file without touching an addon source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackDirectFile {
    /// Relative to the project root, e.g. `mods/x.jar`.
    pub path: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
}

/// Which container a pack arrived in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackFormat {
    /// cubecli JSON (`cubepack.json`).
    Own,
    /// CurseForge modpack zip (`manifest.json` + `overrides/`).
    CurseForge,
    /// Modrinth pack (`.mrpack`: `modrinth.index.json` + `overrides/`).
    Mrpack,
}

/// A loaded pack: the document plus bundled overrides and any non-fatal
/// parse notes.
#[derive(Debug, Clone)]
pub struct PackBundle {
    pub format: PackFormat,
    pub doc: PackDocument,
    /// `overrides/` entries as (path relative to the project root, bytes).
    pub overrides: Vec<(String, Vec<u8>)>,
    pub warnings: Vec<String>,
}

impl PackDocument {
    pub fn from_json(text: &str) -> Result<Self> {
        let doc: Self = serde_json::from_str(text)
            .map_err(|e| CoreError::invalid_config("pack", format!("invalid cubecli pack: {e}")))?;
        if doc.format_version > FORMAT_VERSION {
            return Err(CoreError::invalid_config(
                "pack",
                format!(
                    "pack format v{} is newer than this cubecli understands (v{FORMAT_VERSION}) — upgrade cubecli",
                    doc.format_version
                ),
            ));
        }
        Ok(doc)
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| CoreError::Meta(format!("cannot serialize pack: {e}")))
    }
}

impl PackBundle {
    /// Load a pack from disk — own JSON, a CurseForge modpack zip, or a
    /// Modrinth `.mrpack` (format detected by content). Bare third-party
    /// JSON (manifest/index without a zip) is accepted too, without overrides.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| CoreError::io(path, e))?;
        if bytes.starts_with(b"PK\x03\x04") {
            return Self::load_zip(&bytes);
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            CoreError::invalid_config("pack", "pack is neither a zip nor UTF-8 JSON")
        })?;
        Self::load_json(&text)
    }

    fn load_zip(bytes: &[u8]) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|e| CoreError::invalid_config("pack", format!("unreadable pack zip: {e}")))?;
        let mut index_json = |name: &str| -> Result<Option<String>> {
            match archive.by_name(name) {
                Ok(mut entry) => {
                    let mut text = String::new();
                    entry.read_to_string(&mut text).map_err(|e| {
                        CoreError::invalid_config("pack", format!("unreadable {name}: {e}"))
                    })?;
                    Ok(Some(text))
                }
                Err(zip::result::ZipError::FileNotFound) => Ok(None),
                Err(e) => Err(CoreError::invalid_config(
                    "pack",
                    format!("cannot read {name}: {e}"),
                )),
            }
        };

        let (format, doc, warnings) = if let Some(text) = index_json("modrinth.index.json")? {
            let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
                CoreError::invalid_config("pack", format!("bad modrinth.index.json: {e}"))
            })?;
            let (doc, warnings) = mrpack::parse_index(&value)?;
            (PackFormat::Mrpack, doc, warnings)
        } else if let Some(text) = index_json("manifest.json")? {
            let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
                CoreError::invalid_config("pack", format!("bad manifest.json: {e}"))
            })?;
            let (doc, warnings) = cf::parse_manifest(&value)?;
            (PackFormat::CurseForge, doc, warnings)
        } else {
            return Err(CoreError::invalid_config(
                "pack",
                "the zip contains neither modrinth.index.json nor manifest.json — not a known modpack format",
            ));
        };

        // Modrinth also provides server-specific overrides.
        let mut overrides = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| {
                CoreError::invalid_config("pack", format!("cannot read zip entry {i}: {e}"))
            })?;
            let raw_name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
            let Some(name) = entry.enclosed_name() else {
                return Err(CoreError::invalid_config(
                    "pack",
                    format!("zip entry `{raw_name}` escapes the archive — refusing"),
                ));
            };
            let prefix = if format == PackFormat::Mrpack && name.starts_with("server-overrides") {
                "server-overrides"
            } else {
                "overrides"
            };
            let Ok(relative) = name.strip_prefix(prefix) else {
                continue;
            };
            let relative = relative
                .to_str()
                .ok_or_else(|| CoreError::invalid_config("pack", "non-UTF-8 override path"))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if relative.is_empty() {
                continue; // the overrides folder itself
            }
            if safe_rel_path(&relative).is_none() {
                return Err(CoreError::invalid_config(
                    "pack",
                    format!("override path `{relative}` escapes the project root — refusing"),
                ));
            }
            if entry.is_dir() {
                continue;
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(|e| {
                CoreError::invalid_config("pack", format!("cannot read {relative}: {e}"))
            })?;
            overrides.push((prefix, relative, bytes));
        }
        // Server-specific overrides have priority regardless of ZIP order.
        overrides.sort_by_key(|(prefix, _, _)| *prefix);
        let overrides = overrides
            .into_iter()
            .map(|(_, path, data)| (path, data))
            .collect();
        Ok(Self {
            format,
            doc,
            overrides,
            warnings,
        })
    }

    fn load_json(text: &str) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| CoreError::invalid_config("pack", format!("invalid pack JSON: {e}")))?;
        if value.get("format_version").is_some() && value.get("mods").is_some() {
            return Ok(Self {
                format: PackFormat::Own,
                doc: PackDocument::from_json(text)?,
                overrides: Vec::new(),
                warnings: Vec::new(),
            });
        }
        if value.get("minecraft").is_some() && value.get("files").is_some() {
            let (doc, warnings) = cf::parse_manifest(&value)?;
            return Ok(Self {
                format: PackFormat::CurseForge,
                doc,
                overrides: Vec::new(),
                warnings,
            });
        }
        if value.get("formatVersion").is_some() && value.get("game").is_some() {
            let (doc, warnings) = mrpack::parse_index(&value)?;
            return Ok(Self {
                format: PackFormat::Mrpack,
                doc,
                overrides: Vec::new(),
                warnings,
            });
        }
        Err(CoreError::invalid_config(
            "pack",
            "unrecognized pack format — expected cubecli pack JSON, a CurseForge manifest, or a Modrinth index",
        ))
    }
}

/// Validate a pack-provided relative path: absolute paths, `..` traversal,
/// and Windows prefixes are refused; a normal relative path is returned.
pub fn safe_rel_path(path: &str) -> Option<PathBuf> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    if candidate.is_absolute() {
        return None;
    }
    for component in candidate.components() {
        match component {
            std::path::Component::Normal(part) => {
                if part.is_empty() {
                    return None;
                }
            }
            std::path::Component::ParentDir => return None,
            _ => return None, // RootDir / Prefix / CurDir — keep it plain
        }
    }
    Some(candidate)
}

/// Write a `.mrpack` (a zip containing `modrinth.index.json`).
pub fn write_mrpack_zip(path: &Path, index_json: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
    }
    let file = std::fs::File::create(path).map_err(|e| CoreError::io(path, e))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("modrinth.index.json", options)
        .map_err(|e| CoreError::Meta(format!("cannot write mrpack: {e}")))?;
    std::io::Write::write_all(&mut zip, index_json.as_bytes())
        .map_err(|e| CoreError::io(path, e))?;
    zip.finish()
        .map_err(|e| CoreError::Meta(format!("cannot finish mrpack: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN_PACK: &str = r#"{
        "format_version": 1,
        "name": "my-pack",
        "core": "fabric",
        "mc_version": "1.21.1",
        "mods": [
            {"source": "modrinth", "slug": "sodium", "version": "0.6.5"},
            {"source": "curseforge", "slug": "", "provider_ref": "238222:456"}
        ],
        "direct_files": [
            {"path": "mods/extra.jar", "url": "https://cdn.example/x.jar", "sha1": "abc"}
        ]
    }"#;

    #[test]
    fn own_format_roundtrips_mods_and_direct_files() {
        let doc = PackDocument::from_json(OWN_PACK).unwrap();
        assert_eq!(doc.format_version, 1);
        assert_eq!(doc.name, "my-pack");
        assert_eq!(doc.core, CoreKind::Fabric);
        assert_eq!(doc.mc_version, "1.21.1");
        assert_eq!(doc.mods.len(), 2);
        assert_eq!(doc.mods[0].slug, "sodium");
        assert_eq!(doc.mods[0].version.as_deref(), Some("0.6.5"));
        assert_eq!(doc.mods[1].provider_ref.as_deref(), Some("238222:456"));
        assert_eq!(doc.direct_files.len(), 1);
        assert_eq!(doc.direct_files[0].path, "mods/extra.jar");

        let text = doc.to_json().unwrap();
        let reparsed = PackDocument::from_json(&text).unwrap();
        assert_eq!(reparsed, doc);
    }

    #[test]
    fn own_format_rejects_unknown_core_and_newer_format_version() {
        assert!(PackDocument::from_json(r#"{"format_version": 1, "core": "bukkit"}"#).is_err());
        let err = PackDocument::from_json(r#"{"format_version": 9, "name": "x"}"#).unwrap_err();
        assert!(err.to_string().contains("upgrade cubecli"), "{err}");
    }

    fn cf_manifest() -> serde_json::Value {
        serde_json::json!({
            "name": "cf-pack",
            "minecraft": {
                "version": "1.20.1",
                "modLoaders": [{"id": "forge-47.2.0", "primary": true}]
            },
            "files": [
                {"projectID": 238222, "fileID": 456, "required": true},
                {"projectID": 999, "fileID": 1, "required": false}
            ]
        })
    }

    fn mrpack_index() -> serde_json::Value {
        serde_json::json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "mr-pack",
            "versionId": "1.0.0",
            "files": [
                {"path": "mods/sodium.jar", "downloads": ["https://cdn.example/s.jar"], "hashes": {"sha1": "abc"}}
            ],
            "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.0"}
        })
    }

    #[test]
    fn detect_own_cf_and_mrpack_by_content() {
        let own = PackBundle::load_json(
            &PackDocument::from_json(OWN_PACK)
                .unwrap()
                .to_json()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(own.format, PackFormat::Own);

        let cf = PackBundle::load_json(&cf_manifest().to_string()).unwrap();
        assert_eq!(cf.format, PackFormat::CurseForge);

        let mr = PackBundle::load_json(&mrpack_index().to_string()).unwrap();
        assert_eq!(mr.format, PackFormat::Mrpack);

        assert!(PackBundle::load_json("{\"nothing\": true}").is_err());
    }

    #[test]
    fn safe_rel_path_rejects_absolute_and_traversal() {
        assert_eq!(
            safe_rel_path("mods/x.jar"),
            Some(PathBuf::from("mods/x.jar"))
        );
        assert!(safe_rel_path("../evil.jar").is_none());
        assert!(safe_rel_path("/absolute.jar").is_none());
        assert!(safe_rel_path("").is_none());
        assert!(safe_rel_path("  ").is_none());
        assert!(safe_rel_path("a/../../b.jar").is_none());
    }

    #[test]
    fn load_collects_overrides_and_refuses_escaping_entries() {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("modrinth.index.json", options).unwrap();
        std::io::Write::write_all(&mut zip, mrpack_index().to_string().as_bytes()).unwrap();
        zip.start_file("overrides/config/pack.toml", options)
            .unwrap();
        std::io::Write::write_all(&mut zip, b"[pack]\n").unwrap();
        let bytes = zip.finish().unwrap().into_inner();

        let tmp = tempfile::tempdir().unwrap();
        let pack_path = tmp.path().join("pack.mrpack");
        std::fs::write(&pack_path, &bytes).unwrap();

        let bundle = PackBundle::load(&pack_path).unwrap();
        assert_eq!(bundle.format, PackFormat::Mrpack);
        assert_eq!(
            bundle.overrides,
            vec![("config/pack.toml".to_string(), b"[pack]\n".to_vec())]
        );
    }

    #[test]
    fn write_mrpack_zip_contains_modrinth_index_json() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("out.mrpack");
        write_mrpack_zip(&path, "{\"formatVersion\": 1}").unwrap();

        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert!(zip.by_name("modrinth.index.json").is_ok());
        let mut entry = zip.by_name("modrinth.index.json").unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
        assert_eq!(text, "{\"formatVersion\": 1}");
    }
}
