use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::json;
use walkdir::WalkDir;

use super::{Entry, EntryKind};
use crate::ProjectHandle;
use crate::tuning::files::{optional_text, path_in, sensitive, settings};
use crate::tuning::mods::{ModFile, normalized};
use crate::tuning::{Activation, Diagnostic, Severity, fingerprint};

type Settings = (Vec<Entry>, BTreeMap<String, String>, Vec<Diagnostic>);

pub(super) fn load(
    handle: &ProjectHandle,
    root: &Path,
    level_name: &str,
    mods: &[ModFile],
) -> Settings {
    let mut sources = BTreeMap::new();
    let mut entries = Vec::new();
    let mut diagnostics = Vec::new();
    let settings_dirs = ["config".to_owned(), format!("{level_name}/serverconfig")];
    for directory in &settings_dirs {
        let Ok(path) = path_in(root, directory) else {
            continue;
        };
        if !path.is_dir() {
            continue;
        }
        for file in WalkDir::new(&path)
            .max_depth(12)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let Some(extension) = file.path().extension().and_then(|ext| ext.to_str()) else {
                continue;
            };
            if !matches!(extension, "toml" | "properties") {
                continue;
            }
            let Ok(relative) = file.path().strip_prefix(root) else {
                continue;
            };
            let relative = relative.to_string_lossy().replace('\\', "/");
            let (owner, target, group_scope) = setting_owner(handle, mods, &relative);
            let text = match optional_text(root, &relative) {
                Ok(Some(text)) => text,
                Ok(None) => continue,
                Err(error) => {
                    diagnostics.push(Diagnostic::new(
                        "unsupported_file",
                        Severity::Warning,
                        &relative,
                        error.to_string(),
                    ));
                    continue;
                }
            };
            match settings(&relative, &text) {
                Ok(rows) => {
                    for (key, value) in rows {
                        if sensitive(&key) {
                            continue;
                        }
                        let last = key.last().expect("settings always have a key").clone();
                        let group = if key.len() == 1 {
                            "General".to_string()
                        } else {
                            key[..key.len() - 1].join(" / ")
                        };
                        let signature = json!([relative, key]);
                        entries.push(Entry {
                            id: format!("setting:{}", &fingerprint(signature.to_string())[..24]),
                            kind: EntryKind::Setting,
                            path: vec![
                                "ModConfig".into(),
                                owner.clone(),
                                format!("{group} ({group_scope})"),
                                last.clone(),
                            ],
                            modid: owner.clone(),
                            label: last,
                            source: relative.clone(),
                            fingerprint: fingerprint(value.to_string()),
                            value,
                            editable: true,
                            constraints: None,
                            activation: Activation::Restart,
                            target: Some(target.clone()),
                            key: Some(key),
                            recipe_id: None,
                        });
                    }
                }
                Err(error) => diagnostics.push(Diagnostic::new(
                    "unsupported_file",
                    Severity::Warning,
                    &relative,
                    error,
                )),
            }
            sources.insert(relative, text);
        }
    }

    // Aliases are convenient for profiles and machine-written requests. If
    // two files claim an alias, give both their stable file identifiers.
    let mut target_sources: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in &entries {
        if let Some(target) = &entry.target {
            target_sources
                .entry(target.clone())
                .or_default()
                .insert(entry.source.clone());
        }
    }
    for entry in &mut entries {
        if entry
            .target
            .as_ref()
            .is_some_and(|target| target_sources[target].len() > 1)
        {
            entry.target = Some(format!("file:{}", entry.source));
        }
    }

    (entries, sources, diagnostics)
}

fn setting_owner(handle: &ProjectHandle, mods: &[ModFile], path: &str) -> (String, String, String) {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let scope = if path.starts_with("config/") {
        "config"
    } else {
        "world"
    };
    let prefix = stem.split(['.', '+']).next().unwrap_or(stem);
    let primary = ["-common", "-server", "-client"]
        .into_iter()
        .find_map(|suffix| prefix.strip_suffix(suffix))
        .unwrap_or(prefix);
    let filename_key = normalized(primary);
    let declared_id = mods
        .iter()
        .flat_map(|file| file.ids.iter().map(move |id| (file, id)))
        .find(|(_, id)| normalized(id) == filename_key)
        .or_else(|| {
            mods.iter()
                .find(|file| {
                    file.ids.len() == 1
                        && file
                            .slug
                            .as_ref()
                            .is_some_and(|slug| normalized(slug) == filename_key)
                })
                .map(|file| (file, &file.ids[0]))
        })
        .map(|(_, id)| id.clone());
    let owner = declared_id.or_else(|| {
        handle
            .meta()
            .addons
            .installed
            .iter()
            .find(|addon| {
                addon.kind == crate::model::AddonKind::Mod
                    && normalized(&addon.slug) == filename_key
            })
            .map(|addon| normalized(&addon.slug))
    });
    let target = if let Some(owner) = &owner {
        let suffix = stem.split_once('.').map_or(scope, |(_, suffix)| suffix);
        format!("{owner}:{suffix}")
    } else {
        format!("file:{path}")
    };
    let owner = owner.unwrap_or_else(|| prefix.to_owned());
    (owner, target, format!("{scope}/{file}"))
}
