use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rate {
    pub value: u64,
    pub unit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ratio {
    pub numerator: u64,
    pub denominator: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub input_unit: String,
    pub output_unit: String,
    pub ratio: Option<Ratio>,
    #[serde(default)]
    pub input_limit: Option<u64>,
    #[serde(default)]
    pub output_limit: Option<u64>,
    #[serde(default)]
    pub limit_parameter: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    pub source: Rate,
    pub steps: Vec<Step>,
    pub demand: Rate,
}

impl Scenario {
    pub fn example() -> Self {
        Self {
            id: "example:energy_line".into(),
            source: Rate {
                value: 240,
                unit: "RF/t".into(),
            },
            steps: vec![
                Step {
                    id: "rf_to_fe".into(),
                    input_unit: "RF/t".into(),
                    output_unit: "FE/t".into(),
                    ratio: Some(Ratio {
                        numerator: 1,
                        denominator: 1,
                    }),
                    input_limit: None,
                    output_limit: None,
                    limit_parameter: None,
                },
                Step {
                    id: "fe_to_e".into(),
                    input_unit: "FE/t".into(),
                    output_unit: "E/t".into(),
                    ratio: Some(Ratio {
                        numerator: 1,
                        denominator: 10,
                    }),
                    input_limit: Some(160),
                    output_limit: None,
                    limit_parameter: Some("bridge_input_limit".into()),
                },
            ],
            demand: Rate {
                value: 20,
                unit: "E/t".into(),
            },
        }
    }

    pub fn evaluate(&self, variant: &Variant) -> Result<Value, String> {
        if self.steps.len() > 64 || self.source.unit.is_empty() || self.demand.unit.is_empty() {
            return Err("scenarios need units and at most 64 conversion steps".into());
        }
        let mut used_parameters = BTreeSet::new();
        let mut step_ids = BTreeSet::new();
        let mut trace = Vec::new();
        let mut unit = self.source.unit.as_str();
        let mut available = u128::from(self.source.value);
        for step in &self.steps {
            if step.id.is_empty() || !step_ids.insert(&step.id) || step.output_unit.is_empty() {
                return Err("each step must have a unique ID and an output unit".into());
            }
            if unit != step.input_unit {
                return Ok(unknown(
                    &step.id,
                    format!("expected {}, received {unit}", step.input_unit),
                    trace,
                ));
            }
            let mut input_limit = step.input_limit;
            if let Some(parameter) = &step.limit_parameter {
                if !used_parameters.insert(parameter) {
                    return Err(format!("duplicate scenario parameter {parameter}"));
                }
                if let Some(override_rate) = variant.values.get(parameter) {
                    if override_rate.unit != step.input_unit {
                        return Err(format!("{parameter} requires {}", step.input_unit));
                    }
                    input_limit = Some(override_rate.value);
                }
            }
            let Some(ratio) = &step.ratio else {
                return Ok(unknown(&step.id, "conversion ratio is unknown", trace));
            };
            if ratio.numerator == 0 || ratio.denominator == 0 {
                return Ok(unknown(
                    &step.id,
                    "conversion is disabled or has an invalid ratio",
                    trace,
                ));
            }
            let input = input_limit.map_or(available, |limit| available.min(u128::from(limit)));
            let converted = input
                .checked_mul(u128::from(ratio.numerator))
                .ok_or_else(|| format!("numeric overflow at {}", step.id))?;
            let calculated = converted / u128::from(ratio.denominator);
            let output = step
                .output_limit
                .map_or(calculated, |limit| calculated.min(u128::from(limit)));
            let output = u64::try_from(output)
                .map_err(|_| format!("output exceeds the supported range at {}", step.id))?;
            trace.push(json!({
                "step": step.id, "input_unit": step.input_unit, "output_unit": step.output_unit,
                "available": available as u64, "input": input as u64, "output": output,
                "ratio": ratio, "fractional_remainder": (converted % u128::from(ratio.denominator)) as u64,
                "limited_by": if u128::from(output) < calculated { "output_limit" } else if input < available { "input_limit" } else { "upstream" },
            }));
            available = output.into();
            unit = &step.output_unit;
        }
        if let Some(parameter) = variant
            .values
            .keys()
            .find(|key| !used_parameters.contains(key))
        {
            return Err(format!("unknown scenario parameter {parameter}"));
        }
        if unit != self.demand.unit {
            return Ok(unknown(
                "demand",
                format!("expected {}, received {unit}", self.demand.unit),
                trace,
            ));
        }
        Ok(json!({
            "status": if available >= u128::from(self.demand.value) { "pass" } else { "fail" },
            "check": "supply_gte_demand", "delivered": available as u64, "demand": self.demand,
            "margin": ((available as i128) - i128::from(self.demand.value)) as f64, "unit": unit, "trace": trace,
        }))
    }
}

fn unknown(step: &str, message: impl Into<String>, trace: Vec<Value>) -> Value {
    json!({ "status": "unknown", "step": step, "message": message.into(), "trace": trace })
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Variant {
    pub values: BTreeMap<String, Rate>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_chain_reports_unknown_direction_and_integer_rounding() {
        let mut scenario = Scenario::example();
        scenario.steps[1].ratio = None;
        let output = scenario.evaluate(&Variant::default()).unwrap();
        assert_eq!(output["status"], "unknown");
        assert_eq!(output["step"], "fe_to_e");

        scenario.steps[1].ratio = Some(Ratio {
            numerator: 1,
            denominator: 10,
        });
        scenario.steps[1].input_limit = Some(169);
        let output = scenario.evaluate(&Variant::default()).unwrap();
        assert_eq!(output["delivered"], 16);
        assert_eq!(output["trace"][1]["fractional_remainder"], 9);
        assert_eq!(output["status"], "fail");
    }
}
