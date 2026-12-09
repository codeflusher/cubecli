use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{Catalog, Entry, EntryKind};
use crate::tuning::files::{optional_text, path_in};
use crate::tuning::recipes::{Format, PACK, read_resources};
use crate::tuning::{Activation, Diagnostic, Recipe, Severity, fingerprint};
use crate::{CoreError, ProjectHandle, Result};

impl Catalog {
    pub fn load(handle: &ProjectHandle) -> Result<Self> {
        let meta = handle.meta();
        let root = handle
            .root()
            .canonicalize()
            .map_err(|e| CoreError::io(handle.root(), e))?;
        let level_name = meta.runtime.level_name.clone();
        let mods = crate::tuning::mods::discover(handle);
        let (mut entries, mut sources, mut diagnostics) =
            super::settings::load(handle, &root, &level_name, &mods);
        let formats = read_resources(handle, &mods);
        for recipe in formats.recipes.iter().filter(|recipe| recipe.managed) {
            if let Ok(Some(text)) = optional_text(&root, &recipe.source) {
                sources.insert(recipe.source.clone(), text);
            }
        }
        let format = Format::for_version(&meta.server.mc_version);
        let mut recipe_counts = BTreeMap::<&str, (usize, bool)>::new();
        for resource in &formats.recipes {
            let (sources, managed) = recipe_counts.entry(&resource.id).or_default();
            if resource.managed {
                *managed = true;
            } else {
                *sources += 1;
            }
        }
        for recipe in &formats.recipes {
            let class = recipe
                .value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let group = match class {
                "minecraft:crafting_shaped" => "Shaped",
                "minecraft:crafting_shapeless" => "Shapeless",
                other => other,
            };
            let signature = json!([recipe.id, recipe.source]);
            let (sources, has_managed) = recipe_counts[recipe.id.as_str()];
            let standalone = sources == 1;
            entries.push(Entry {
                id: format!("recipe:{}", &fingerprint(signature.to_string())[..24]),
                kind: EntryKind::Recipe,
                path: vec![
                    "Recipes".into(),
                    recipe.owner.clone(),
                    group.to_string(),
                    recipe.id.clone(),
                ],
                modid: recipe.owner.clone(),
                label: recipe.id.clone(),
                source: recipe.source.clone(),
                fingerprint: fingerprint(recipe.value.to_string()),
                value: recipe.value.clone(),
                editable: format.is_some()
                    && (recipe.managed || (standalone && !has_managed))
                    && Recipe::from_game(&recipe.value).is_some(),
                activation: Activation::DatapackReload,
                constraints: None,
                target: None,
                key: None,
                recipe_id: Some(recipe.id.clone()),
            });
        }
        let profiles = super::profiles::apply(handle, &mut entries, &mut diagnostics);
        entries.sort_by(|a, b| (&a.path, &a.source).cmp(&(&b.path, &b.source)));
        diagnostics.sort_by(|a, b| a.path.cmp(&b.path));

        let pack_dir = format!("{level_name}/datapacks/{PACK}");
        let pack_meta = optional_text(&root, &format!("{pack_dir}/pack.mcmeta"));
        let pack_available = pack_meta.as_ref().is_ok_and(|text| match text {
            Some(text) => format.is_some_and(|format| {
                serde_json::from_str::<Value>(text).ok()
                    == serde_json::from_str::<Value>(&format.metadata()).ok()
            }),
            None => path_in(&root, &pack_dir).is_ok_and(|path| empty_pack(&path)),
        });
        let pack_meta = pack_meta.ok().flatten();
        let scenario_path = ".cubecli/tuning/scenarios.json";
        let mut scenarios = vec![crate::tuning::scenario::Scenario::example()];
        match optional_text(&root, scenario_path) {
            Ok(Some(text)) => {
                match serde_json::from_str::<Vec<crate::tuning::scenario::Scenario>>(&text) {
                    Ok(extra) => {
                        let mut ids = BTreeSet::from(["example:energy_line".to_string()]);
                        for scenario in extra {
                            if !ids.insert(scenario.id.clone()) {
                                diagnostics.push(Diagnostic::new(
                                    "duplicate_scenario",
                                    Severity::Warning,
                                    scenario_path,
                                    scenario.id,
                                ));
                            } else {
                                scenarios.push(scenario);
                            }
                        }
                    }
                    Err(_) => diagnostics.push(Diagnostic::new(
                        "invalid_scenarios",
                        Severity::Warning,
                        scenario_path,
                        "expected a JSON array of scenarios",
                    )),
                }
            }
            Err(e) => diagnostics.push(Diagnostic::new(
                "invalid_scenarios",
                Severity::Warning,
                scenario_path,
                e.to_string(),
            )),
            Ok(None) => {}
        }
        let mut revision = sha2::Sha256::new();
        use sha2::Digest;
        revision.update(serde_json::to_vec(meta).map_err(|e| CoreError::Meta(e.to_string()))?);
        for (path, text) in &sources {
            revision.update(path.as_bytes());
            revision.update([0]);
            revision.update(fingerprint(text).as_bytes());
        }
        for entry in &entries {
            revision.update(entry.id.as_bytes());
            revision.update(entry.fingerprint.as_bytes());
        }
        for row in formats.items.iter().chain(formats.tags.iter()) {
            revision.update(row.as_bytes());
            revision.update([0]);
        }
        revision.update([formats.inventory_complete.into(), pack_available.into()]);
        if let Some(profiles) = profiles {
            revision.update(fingerprint(profiles).as_bytes());
        }
        for commit in crate::tuning::storage::history_ids(&root) {
            revision.update(commit.as_bytes());
        }
        revision
            .update(serde_json::to_vec(&scenarios).map_err(|e| CoreError::Meta(e.to_string()))?);
        if let Some(text) = &pack_meta {
            revision.update(fingerprint(text).as_bytes());
        }
        Ok(Self {
            entries,
            diagnostics,
            revision: format!("{:x}", revision.finalize()),
            mc_version: meta.server.mc_version.clone(),
            core: meta.server.core.slug().to_owned(),
            project: meta.project.slug.clone(),
            project_id: fingerprint(root.to_string_lossy().as_bytes()),
            level_name,
            scenarios,
            sources,
            formats,
            pack_meta,
            pack_available,
        })
    }
}

fn empty_pack(path: &std::path::Path) -> bool {
    if !path.exists() {
        return true;
    }
    path.is_dir()
        && walkdir::WalkDir::new(path)
            .into_iter()
            .all(|entry| entry.is_ok_and(|entry| entry.file_type().is_dir()))
}
