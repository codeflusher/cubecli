use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::Catalog;
use crate::tuning::files::replace_setting;
use crate::tuning::{
    Activation, Change, Diagnostic, Operation, Patch, Plan, Request, SCHEMA_VERSION, Severity,
    fingerprint,
};

impl Catalog {
    pub fn plan(&self, request: &Request) -> Plan {
        let mut plan = Plan {
            base_revision: self.revision.clone(),
            plan_id: fingerprint(json!([self.project_id, self.revision, request]).to_string()),
            request: request.clone(),
            changes: Vec::new(),
            diagnostics: Vec::new(),
            patches: Vec::new(),
        };
        if request.schema_version != SCHEMA_VERSION || request.operations.len() > 256 {
            plan.diagnostics.push(Diagnostic::new(
                "invalid_request",
                Severity::Error,
                "/",
                "expected schema version 1 and at most 256 operations",
            ));
            return plan;
        }

        let mut patches = BTreeMap::new();
        let mut subjects = BTreeSet::new();
        for (index, operation) in request.operations.iter().enumerate() {
            let subject = match operation {
                Operation::ConfigSet { target, key, .. } => json!([target, key]).to_string(),
                Operation::RecipeUpsert { id, .. } | Operation::RecipeRemove { id } => id.clone(),
            };
            if !subjects.insert(subject) {
                plan.diagnostics.push(Diagnostic::new(
                    "duplicate_operation",
                    Severity::Error,
                    format!("/operations/{index}"),
                    "the same setting or recipe appears twice",
                ));
                continue;
            }
            let result = match operation {
                Operation::ConfigSet { target, key, value } => {
                    self.plan_setting(target, key, value, &mut patches, &mut plan.changes)
                }
                _ => self.plan_recipe(operation, &mut patches, &mut plan.changes),
            };
            if let Err((code, field, message)) = result {
                plan.diagnostics.push(Diagnostic::new(
                    code,
                    Severity::Error,
                    format!("/operations/{index}{field}"),
                    message,
                ));
            }
        }
        plan.patches = patches.into_values().collect();
        plan
    }

    fn plan_setting(
        &self,
        target: &str,
        key: &[String],
        value: &Value,
        patches: &mut BTreeMap<String, Patch>,
        changes: &mut Vec<Change>,
    ) -> PlanResult {
        let entry = self
            .entries
            .iter()
            .find(|entry| {
                entry.target.as_deref() == Some(target) && entry.key.as_deref() == Some(key)
            })
            .ok_or_else(|| {
                issue(
                    "unknown_setting",
                    "/key",
                    "setting is unavailable in this catalog",
                )
            })?;
        if !entry.editable {
            return Err(issue(
                "read_only_setting",
                "/key",
                "setting has conflicting profiles",
            ));
        }
        if let Some(constraints) = &entry.constraints {
            constraints
                .check(value)
                .map_err(|error| issue("out_of_bounds", "/value", error))?;
        }
        if &entry.value == value {
            return Ok(());
        }
        let before = self
            .sources
            .get(&entry.source)
            .expect("catalog setting has a source");
        let text = patches
            .get(&entry.source)
            .and_then(|p| p.after.as_ref())
            .unwrap_or(before);
        let after = replace_setting(&entry.source, text, key, &entry.value, value)
            .map_err(|e| issue("invalid_value", "/value", e))?;
        patches.insert(
            entry.source.clone(),
            Patch {
                path: entry.source.clone(),
                before: Some(before.clone()),
                after: Some(after),
            },
        );
        changes.push(Change {
            path: entry.source.clone(),
            subject: entry.path.join(" > "),
            before: Some(entry.value.clone()),
            after: Some(value.clone()),
            activation: Activation::Restart,
        });
        Ok(())
    }
}

pub(super) type PlanResult = std::result::Result<(), (&'static str, &'static str, String)>;

pub(super) fn issue(
    code: &'static str,
    path: &'static str,
    message: impl Into<String>,
) -> (&'static str, &'static str, String) {
    (code, path, message.into())
}
