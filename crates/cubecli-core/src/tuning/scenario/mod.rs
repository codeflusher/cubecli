mod entries;
mod model;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Catalog, Request, SCHEMA_VERSION};
pub use model::{Rate, Ratio, Scenario, Step, Variant};

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareRequest {
    pub schema_version: u32,
    #[serde(default)]
    pub base_revision: Option<String>,
    #[serde(default)]
    pub scenario_id: Option<String>,
    #[serde(default)]
    pub scenario: Option<Scenario>,
    #[serde(default)]
    pub left: Option<String>,
    #[serde(default)]
    pub right: Option<String>,
    #[serde(default)]
    pub baseline: Variant,
    #[serde(default)]
    pub candidate: Variant,
    #[serde(default)]
    pub candidate_plan: Option<Request>,
}

pub fn compare(catalog: &Catalog, request: &CompareRequest) -> Result<Value, String> {
    if request.schema_version != SCHEMA_VERSION {
        return Err("unsupported schema_version".into());
    }
    if request
        .base_revision
        .as_ref()
        .is_some_and(|revision| revision != &catalog.revision)
    {
        return Err("stale_revision: inspect the catalog again".into());
    }
    if let (Some(left), Some(right), None, None) = (
        &request.left,
        &request.right,
        &request.scenario,
        &request.scenario_id,
    ) {
        return entries::compare(catalog, left, right, request.candidate_plan.as_ref());
    }
    if request.left.is_some() || request.right.is_some() {
        return Err("select either two catalog entries or a conversion scenario".into());
    }
    let scenario = match (&request.scenario, &request.scenario_id) {
        (Some(scenario), None) => scenario,
        (None, Some(id)) => catalog
            .scenarios
            .iter()
            .find(|scenario| &scenario.id == id)
            .ok_or("unknown scenario")?,
        _ => return Err("provide a scenario or scenario_id".into()),
    };
    let baseline = scenario.evaluate(&request.baseline)?;
    let candidate = scenario.evaluate(&request.candidate)?;
    let delta = baseline
        .get("delivered")
        .and_then(Value::as_u64)
        .zip(candidate.get("delivered").and_then(Value::as_u64));
    let absolute = delta.map(|(base, next)| (i128::from(next) - i128::from(base)) as f64);
    let relative = delta
        .filter(|(base, _)| *base > 0)
        .map(|(base, next)| (next as f64 / base as f64 - 1.0) * 100.0);
    Ok(json!({
        "base_revision": catalog.revision, "scenario_id": scenario.id, "baseline": baseline, "candidate": candidate,
        "delta": absolute, "delta_percent": relative, "unit": scenario.demand.unit,
    }))
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ValidateRequest {
    Plan { request: Request },
    Scenario { request: CompareRequest },
    Entry { id: String },
}

pub fn validate(catalog: &Catalog, request: &ValidateRequest) -> Result<Value, String> {
    match request {
        ValidateRequest::Plan { request } => {
            let plan = catalog.plan(request);
            let status = if !plan.valid() {
                "fail"
            } else if plan.diagnostics.is_empty() {
                "pass"
            } else {
                "warn"
            };
            Ok(json!({ "status": status, "plan": plan }))
        }
        ValidateRequest::Scenario { request } => {
            let report = compare(catalog, request)?;
            let status = report
                .pointer("/candidate/status")
                .and_then(Value::as_str)
                .ok_or("validation needs a conversion scenario")?;
            Ok(json!({ "status": status, "comparison": report }))
        }
        ValidateRequest::Entry { id } => {
            let entry = catalog
                .entry(id)
                .ok_or("entry was not found or is ambiguous")?;
            let validation = entry
                .constraints
                .as_ref()
                .map(|constraints| constraints.check(&entry.value));
            let (status, message) = match validation {
                Some(Ok(())) => ("pass", None),
                Some(Err(message)) => ("fail", Some(message)),
                None => (
                    "unknown",
                    Some("entry parsed, domain constraints are unavailable".into()),
                ),
            };
            Ok(json!({
                "status": status, "check": "settings_profile", "entry": entry, "base_revision": catalog.revision,
                "game_validation": "unknown", "message": message,
            }))
        }
    }
}
