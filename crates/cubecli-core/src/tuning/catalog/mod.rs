mod discovery;
mod plan;
mod profiles;
pub use profiles::Constraints;
mod recipe_plan;
mod settings;

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::recipes::Resources;
use super::{Activation, Diagnostic, Operation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Setting,
    Recipe,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Entry {
    pub id: String,
    pub kind: EntryKind,
    pub path: Vec<String>,
    pub modid: String,
    pub label: String,
    pub source: String,
    pub value: Value,
    pub fingerprint: String,
    pub editable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraints: Option<Constraints>,
    pub activation: Activation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<String>,
}

impl Entry {
    pub fn matches(&self, query: &str) -> bool {
        if query.trim().is_empty() {
            return true;
        }
        let path = self.path.join(" ").to_ascii_lowercase();
        let details = format!(
            "{} {}",
            self.value,
            self.constraints
                .as_ref()
                .and_then(|constraints| constraints.unit.as_deref())
                .unwrap_or_default()
        )
        .to_ascii_lowercase();
        query
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .all(|word| {
                if let Some(filter) = word.strip_prefix("mod:") {
                    self.modid.eq_ignore_ascii_case(filter)
                } else if let Some(filter) = word.strip_prefix("type:") {
                    matches!(
                        (filter, self.kind),
                        ("recipe", EntryKind::Recipe) | ("setting", EntryKind::Setting)
                    )
                } else if let Some(filter) = word.strip_prefix("output:") {
                    self.kind == EntryKind::Recipe
                        && ["id", "item"].iter().any(|key| {
                            self.value
                                .get("result")
                                .and_then(|v| v.get(key))
                                .and_then(Value::as_str)
                                == Some(filter)
                        })
                } else {
                    path.contains(&word)
                        || self.id.to_ascii_lowercase().contains(&word)
                        || details.contains(&word)
                }
            })
    }

    pub fn edit(&self, value: Value) -> Option<Operation> {
        self.editable.then_some(())?;
        Some(Operation::ConfigSet {
            target: self.target.clone()?,
            key: self.key.clone()?,
            value,
        })
    }
}

#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CatalogQuery {
    pub query: String,
    pub path: Vec<String>,
    pub offset: usize,
    pub limit: Option<usize>,
}

pub struct Catalog {
    pub entries: Vec<Entry>,
    pub diagnostics: Vec<Diagnostic>,
    pub revision: String,
    pub mc_version: String,
    pub core: String,
    pub scenarios: Vec<super::scenario::Scenario>,
    pub project: String,
    sources: BTreeMap<String, String>,
    formats: Resources,
    level_name: String,
    project_id: String,
    pack_meta: Option<String>,
    pack_available: bool,
}

impl Catalog {
    pub fn catalog(&self, query: &CatalogQuery) -> Value {
        let mut groups = BTreeSet::new();
        let limit = query.limit.unwrap_or(50).clamp(1, 200);
        let mut results = Vec::new();
        let mut total = 0;
        if query.path.is_empty() && query.query.is_empty() {
            groups.extend(["ModConfig", "Recipes"]);
        }
        for entry in &self.entries {
            if !entry.path.starts_with(&query.path) || !entry.matches(&query.query) {
                continue;
            }
            if let Some(child) = entry
                .path
                .get(query.path.len())
                .filter(|_| query.path.len() + 1 < entry.path.len())
            {
                groups.insert(child);
            }
            if total >= query.offset && results.len() < limit {
                results.push(entry);
            }
            total += 1;
        }
        let next_offset = query.offset.saturating_add(results.len());
        json!({
            "project": self.project, "core": self.core, "mc_version": self.mc_version,
            "base_revision": self.revision, "path": query.path, "groups": groups,
            "entries": results, "total": total, "next_offset": (next_offset < total).then_some(next_offset),
            "diagnostics": self.diagnostics, "scenarios": self.scenarios,
        })
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id).or_else(|| {
            let mut candidates = self
                .entries
                .iter()
                .filter(|e| e.recipe_id.as_deref() == Some(id));
            let entry = candidates.next()?;
            candidates.next().is_none().then_some(entry)
        })
    }
}
