use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Entry;
use crate::ProjectHandle;
use crate::tuning::files::optional_text;
use crate::tuning::{Diagnostic, Severity};

const PATH: &str = ".cubecli/tuning/profiles.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Constraints {
    pub unit: Option<String>,
    pub default: Option<Value>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub choices: Vec<Value>,
}

impl Constraints {
    pub fn check(&self, value: &Value) -> Result<(), String> {
        if let Some(min) = self.min {
            if !value.as_f64().is_some_and(|number| number >= min) {
                return Err(format!("value must be at least {min}"));
            }
        }
        if let Some(max) = self.max {
            if !value.as_f64().is_some_and(|number| number <= max) {
                return Err(format!("value must be at most {max}"));
            }
        }
        if !self.choices.is_empty() && !self.choices.contains(value) {
            return Err("select one of the values allowed by the profile".into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    target: String,
    key: Vec<String>,
    #[serde(default)]
    mc_version: Option<String>,
    #[serde(default)]
    core: Option<String>,
    #[serde(default)]
    mod_version: Option<String>,
    #[serde(default)]
    group: Option<String>,
    constraints: Constraints,
}

pub(super) fn apply(
    handle: &ProjectHandle,
    entries: &mut [Entry],
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<String> {
    let source = match optional_text(handle.root(), PATH) {
        Ok(Some(text)) => text,
        Ok(None) => return None,
        Err(error) => {
            diagnostics.push(Diagnostic::new(
                "invalid_profiles",
                Severity::Warning,
                PATH,
                error.to_string(),
            ));
            return None;
        }
    };
    let profiles = match serde_json::from_str::<Vec<Profile>>(&source) {
        Ok(profiles) => profiles,
        Err(_) => {
            diagnostics.push(Diagnostic::new(
                "invalid_profiles",
                Severity::Warning,
                PATH,
                "expected a JSON array of setting profiles",
            ));
            return Some(source);
        }
    };
    let meta = handle.meta();
    for profile in profiles {
        if profile
            .mc_version
            .as_ref()
            .is_some_and(|version| version != &meta.server.mc_version)
            || profile
                .core
                .as_deref()
                .is_some_and(|core| core != meta.server.core.slug())
        {
            continue;
        }
        let Some(entry) = entries.iter_mut().find(|entry| {
            entry.target.as_deref() == Some(&profile.target)
                && entry.key.as_deref() == Some(&profile.key)
        }) else {
            continue;
        };
        if let Some(version) = &profile.mod_version {
            let from_installed = meta.addons.installed.iter().any(|addon| {
                crate::tuning::mods::normalized(&addon.slug)
                    == crate::tuning::mods::normalized(&entry.modid)
                    && &addon.version == version
            });
            if !from_installed {
                continue;
            }
        }
        if entry.constraints.is_some() {
            diagnostics.push(Diagnostic::new(
                "duplicate_profile",
                Severity::Warning,
                PATH,
                &entry.id,
            ));
            entry.editable = false;
            continue;
        }
        if let Some(group) = profile.group.filter(|group| !group.trim().is_empty()) {
            entry.path[2] = group;
        }
        entry.constraints = Some(profile.constraints);
    }
    Some(source)
}
