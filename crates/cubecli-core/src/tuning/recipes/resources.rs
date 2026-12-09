use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;

use serde_json::Value;
use walkdir::WalkDir;

use super::{PACK, valid_id};
use crate::ProjectHandle;
use crate::model::LaunchSpec;
use crate::tuning::files::{optional_text, path_in};
use crate::tuning::mods::ModFile;

#[derive(Default)]
pub(crate) struct Resources {
    pub recipes: Vec<Resource>,
    pub items: BTreeSet<String>,
    pub tags: BTreeSet<String>,
    pub inventory_complete: bool,
}

pub(crate) struct Resource {
    pub id: String,
    pub source: String,
    pub owner: String,
    pub value: Value,
    pub managed: bool,
}

pub(crate) fn read_resources(handle: &ProjectHandle, mods: &[ModFile]) -> Resources {
    let meta = handle.meta();
    let version = &meta.server.mc_version;
    let root = handle.root();
    let mut resources = Resources::default();
    let mut base_paths = vec![
        format!("versions/{version}/server-{version}.jar"),
        format!("libraries/net/minecraft/server/{version}/server-{version}.jar"),
        "server.jar".to_owned(),
    ];
    if let Some(LaunchSpec::Jar { jar, .. }) = &meta.server.launch {
        base_paths.insert(2, jar.clone());
    }
    for candidate in base_paths {
        let before = resources.recipes.len();
        if let Ok(path) = path_in(root, &candidate) {
            if let Ok(file) = File::open(path) {
                resources.read_archive(file, &candidate, "minecraft", Some(version), true);
            }
        }
        if resources.recipes.len() > before {
            break;
        }
    }
    for input in mods {
        if let Ok(path) = path_in(root, &input.path) {
            if let Ok(file) = File::open(path) {
                let owner = if input.ids.len() == 1 {
                    &input.ids[0]
                } else {
                    input.slug.as_deref().unwrap_or("Unattributed")
                };
                resources.read_archive(file, &input.path, owner, None, false);
            }
        }
    }
    let pack_root = format!("{}/datapacks", meta.runtime.level_name);
    if let Ok(dir) = path_in(root, &pack_root) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let relative = format!("{pack_root}/{name}");
                if kind.is_dir() {
                    resources.read_directory(root, &relative, name == PACK);
                } else if kind.is_file() && name.ends_with(".zip") {
                    if let Ok(file) = File::open(entry.path()) {
                        resources.read_archive(file, &relative, "Unattributed", None, false);
                    }
                }
            }
        }
    }
    if let Ok(Some(report)) = optional_text(root, "reports/registries.json") {
        if let Ok(value) = serde_json::from_str::<Value>(&report) {
            if let Some(items) = value
                .pointer("/minecraft:item/entries")
                .and_then(Value::as_object)
            {
                resources
                    .items
                    .extend(items.keys().filter(|id| valid_id(id)).cloned());
                resources.inventory_complete = true;
            }
        }
    }
    resources
        .recipes
        .sort_by(|a, b| (&a.id, &a.source).cmp(&(&b.id, &b.source)));
    resources
}

impl Resources {
    fn read_directory(&mut self, root: &Path, relative: &str, managed: bool) {
        let Ok(pack) = path_in(root, relative) else {
            return;
        };
        let data = pack.join("data");
        if data.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            for entry in WalkDir::new(&data)
                .max_depth(16)
                .into_iter()
                .flatten()
                .filter(|e| e.file_type().is_file())
            {
                let Ok(pack_path) = entry.path().strip_prefix(&pack) else {
                    continue;
                };
                let name = pack_path.to_string_lossy().replace('\\', "/");
                let Some((id, kind)) = resource_id(&name) else {
                    continue;
                };
                if kind == "tag" {
                    self.tags.insert(id);
                } else {
                    let source = format!("{relative}/{name}");
                    if let Ok(Some(text)) = optional_text(root, &source) {
                        let owner = if managed { "cubecli" } else { "Unattributed" };
                        self.add_recipe(id, source, owner, &text, false, managed);
                    }
                }
            }
        }
    }

    pub(super) fn add_recipe(
        &mut self,
        id: String,
        source: String,
        owner: &str,
        text: &str,
        base: bool,
        managed: bool,
    ) {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        if !value.is_object() {
            return;
        }
        if base {
            for key in [
                "key",
                "ingredients",
                "ingredient",
                "result",
                "base",
                "addition",
                "template",
                "input",
            ] {
                if let Some(value) = value.get(key) {
                    collect_items(value, &mut self.items);
                }
            }
        }
        self.recipes.push(Resource {
            id,
            source,
            owner: owner.to_owned(),
            value,
            managed,
        });
    }
}

fn collect_items(value: &Value, items: &mut BTreeSet<String>) {
    match value {
        Value::String(id) if id.starts_with("minecraft:") && valid_id(id) => {
            items.insert(id.clone());
        }
        Value::Array(values) => values.iter().for_each(|v| collect_items(v, items)),
        Value::Object(values) => values
            .iter()
            .filter(|(key, _)| *key != "tag" && *key != "components")
            .for_each(|(_, v)| collect_items(v, items)),
        _ => {}
    }
}

pub(super) fn resource_id(path: &str) -> Option<(String, &'static str)> {
    let (namespace, value) = path.strip_prefix("data/")?.split_once('/')?;
    let (kind, id) = if let Some(value) = value
        .strip_prefix("recipe/")
        .or_else(|| value.strip_prefix("recipes/"))
    {
        ("recipe", value)
    } else {
        (
            "tag",
            value
                .strip_prefix("tags/item/")
                .or_else(|| value.strip_prefix("tags/items/"))?,
        )
    };
    let id = format!("{namespace}:{}", id.strip_suffix(".json")?);
    valid_id(&id).then_some((id, kind))
}
