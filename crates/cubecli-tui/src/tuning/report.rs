use serde_json::Value;

pub(super) fn format_report(value: &Value) -> String {
    let details = serde_json::to_string_pretty(value).unwrap_or_default();
    let summary = if let Some(entry) = value.get("entry") {
        entry_summary(entry, value.get("draft"))
    } else if let Some(scenario) = value
        .get("comparison")
        .or_else(|| value.get("scenario_id").map(|_| value))
    {
        scenario_summary(scenario)
    } else if let (Some(left), Some(right)) = (value.get("left"), value.get("right")) {
        format!(
            "A  {}\n   {}\nB  {}\n   {}\n\n{}",
            label(left),
            left["value"],
            label(right),
            value["right_value"],
            value.get("delta").and_then(Value::as_f64).map_or_else(
                || value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("See values above")
                    .into(),
                |delta| format!(
                    "Difference  {delta:+} {}",
                    value["unit"].as_str().unwrap_or_default()
                ),
            ),
        )
    } else {
        String::new()
    };
    if summary.is_empty() {
        details
    } else {
        format!("{summary}\n\nDetails\n{details}")
    }
}

fn label(entry: &Value) -> String {
    entry
        .get("path")
        .and_then(Value::as_array)
        .map(|path| {
            path.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" > ")
        })
        .unwrap_or_default()
}

fn entry_summary(entry: &Value, draft: Option<&Value>) -> String {
    let source = entry["source"].as_str().unwrap_or("Unknown source");
    let mut text = format!("{}\n{source}\n\nCurrent  {}", label(entry), entry["value"]);
    if let Some(draft) = draft.filter(|draft| !draft.is_null()) {
        text.push_str(&format!(
            "\nDraft    {}",
            draft
                .get("value")
                .or_else(|| draft.get("recipe"))
                .unwrap_or(draft)
        ));
    }
    text
}

fn scenario_summary(value: &Value) -> String {
    let mut lines = vec![
        value["scenario_id"]
            .as_str()
            .unwrap_or("Scenario")
            .to_owned(),
        String::new(),
    ];
    for (field, label) in [("baseline", "Current"), ("candidate", "Candidate")] {
        let row = &value[field];
        if let Some(delivered) = row["delivered"].as_u64() {
            lines.push(format!(
                "{label:<10} {delivered} {}  ·  demand {}  ·  margin {:+}  ·  {}",
                row["unit"].as_str().unwrap_or_default(),
                row["demand"]["value"],
                row["margin"].as_f64().unwrap_or_default(),
                row["status"].as_str().unwrap_or_default(),
            ));
            if let Some(trace) = row["trace"].as_array() {
                for step in trace {
                    lines.push(format!(
                        "           {}  {} {} → {} {} ({})",
                        step["step"].as_str().unwrap_or_default(),
                        step["input"],
                        step["input_unit"].as_str().unwrap_or_default(),
                        step["output"],
                        step["output_unit"].as_str().unwrap_or_default(),
                        step["limited_by"].as_str().unwrap_or_default(),
                    ));
                }
            }
        } else {
            lines.push(format!(
                "{label:<10} {}  ·  {}",
                row["step"].as_str().unwrap_or("Unknown step"),
                row["message"].as_str().unwrap_or("No result"),
            ));
        }
    }
    lines.join("\n")
}
