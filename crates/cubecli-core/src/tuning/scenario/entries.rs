use serde_json::{Value, json};

use crate::tuning::{Catalog, Operation, Request};

pub(super) fn compare(
    catalog: &Catalog,
    left_id: &str,
    right_id: &str,
    draft: Option<&Request>,
) -> Result<Value, String> {
    let left = catalog
        .entry(left_id)
        .ok_or("left entry was not found or is ambiguous")?;
    let right = catalog
        .entry(right_id)
        .ok_or("right entry was not found or is ambiguous")?;
    let mut value = &right.value;
    if let Some(draft) = draft {
        if !catalog.plan(draft).valid() {
            return Err("the comparison draft has validation errors".into());
        }
        if let Some(candidate) = draft.operations.iter().find_map(|op| match op {
            Operation::ConfigSet { target, key, value }
                if right.target.as_ref() == Some(target) && right.key.as_ref() == Some(key) =>
            {
                Some(value)
            }
            _ => None,
        }) {
            value = candidate;
        }
    }
    let left_unit = left
        .constraints
        .as_ref()
        .and_then(|constraints| constraints.unit.as_deref());
    let right_unit = right
        .constraints
        .as_ref()
        .and_then(|constraints| constraints.unit.as_deref());
    let same_scale = left.id == right.id || (left_unit.is_some() && left_unit == right_unit);
    let same_type = matches!(
        (&left.value, value),
        (Value::Bool(_), Value::Bool(_)) | (Value::String(_), Value::String(_))
    );
    let numbers = left
        .value
        .as_f64()
        .zip(value.as_f64())
        .filter(|_| same_scale);
    let delta = numbers.map(|(base, target)| target - base);
    let percent = numbers
        .filter(|(base, _)| *base != 0.0)
        .map(|(base, target)| 100.0 * (target - base) / base.abs());
    let comparable = numbers.is_some() || same_type;
    Ok(json!({
        "base_revision": catalog.revision, "left": left, "right": right, "right_value": value,
        "equal": &left.value == value, "status": if comparable { "comparable" } else { "incomparable" },
        "delta": delta, "delta_percent": percent, "unit": right_unit,
        "message": (!comparable).then_some("use a scenario with explicit units to normalize values across entries"),
    }))
}
