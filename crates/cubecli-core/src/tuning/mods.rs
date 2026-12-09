use std::io::Read;
use std::path::Path;

use serde_json::Value;
use zip::ZipArchive;

use super::files::{MAX_TEXT, path_in};
use crate::ProjectHandle;
use crate::model::AddonKind;

pub(super) struct ModFile {
    pub path: String,
    pub ids: Vec<String>,
    pub slug: Option<String>,
}

pub(super) fn discover(handle: &ProjectHandle) -> Vec<ModFile> {
    let Ok(path) = path_in(handle.root(), "mods") else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut mods = Vec::new();
    for entry in entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_file()))
    {
        let Some(file) = entry
            .file_name()
            .to_str()
            .filter(|name| name.ends_with(".jar"))
            .map(str::to_owned)
        else {
            continue;
        };
        let slug = handle
            .meta()
            .addons
            .installed
            .iter()
            .find(|addon| addon.kind == AddonKind::Mod && addon.dir == "mods" && addon.file == file)
            .map(|addon| addon.slug.clone());
        let ids = file_ids(&entry.path());
        mods.push(ModFile {
            path: format!("mods/{file}"),
            ids,
            slug,
        });
    }
    mods.sort_by(|a, b| a.path.cmp(&b.path));
    mods
}

pub(super) fn normalized(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn file_ids(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(mut zip) = ZipArchive::new(file) else {
        return Vec::new();
    };
    if let Some(json) = manifest(&mut zip, "fabric.mod.json") {
        if let Ok(value) = serde_json::from_str::<Value>(&json) {
            if let Some(id) = value
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_modid(id))
            {
                return vec![id.to_owned()];
            }
        }
    }
    for path in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        let Some(text) = manifest(&mut zip, path) else {
            continue;
        };
        let Ok(value) = text.parse::<toml::Value>() else {
            continue;
        };
        if let Some(rows) = value.get("mods").and_then(toml::Value::as_array) {
            let ids: Vec<_> = rows
                .iter()
                .filter_map(|row| row.get("modId").and_then(toml::Value::as_str))
                .filter(|id| valid_modid(id))
                .map(str::to_owned)
                .collect();
            if !ids.is_empty() {
                return ids;
            }
        }
    }
    Vec::new()
}

fn manifest(archive: &mut ZipArchive<std::fs::File>, name: &str) -> Option<String> {
    let mut text = String::new();
    archive
        .by_name(name)
        .ok()?
        .take(MAX_TEXT + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_TEXT).then_some(text)
}

fn valid_modid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}
