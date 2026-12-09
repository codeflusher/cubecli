mod tuning_support;

use serde_json::{Value, json};
use std::io::Write;
use std::process::Stdio;
use tuning_support::{call, cli, draft, fixture};

#[test]
fn mcp_uses_the_same_catalog_plan_and_analysis_as_cli() {
    let project = fixture("26.3");
    let root = project.path();
    let request = draft();
    let plan = call(
        root,
        &["project", "tune", "plan", "-i", "-"],
        Some(&request),
    );
    let comparison = json!({
        "schema_version": 1, "scenario_id": "example:energy_line",
        "candidate": {"values": {"bridge_input_limit": {"value": 220, "unit": "FE/t"}}}
    });
    let cli_comparison = call(
        root,
        &["project", "tune", "compare", "-i", "-"],
        Some(&comparison),
    );
    assert_eq!(cli_comparison["baseline"]["delivered"], 16);
    assert_eq!(cli_comparison["candidate"]["status"], "pass");

    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tuning_plan","arguments":request}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"tuning_compare","arguments":comparison}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"project_config_get","arguments":{"key":"pvp"}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"tuning_apply","arguments":{}}}),
    ];
    let mut process = cli(root)
        .args(["mcp", "--project"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = process.stdin.take().unwrap();
    for message in messages {
        writeln!(stdin, "{message}").unwrap();
    }
    drop(stdin);
    let output = process.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-11-25");
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "tuning_plan" && tool["inputSchema"]["type"] == "object")
    );
    assert!(!tools.iter().any(|tool| tool["name"] == "tuning_apply"));
    assert_eq!(replies[2]["result"]["structuredContent"], plan);
    assert_eq!(replies[3]["result"]["structuredContent"], cli_comparison);
    assert!(replies[4]["result"]["structuredContent"]["settings"][0]["value"].is_boolean());
    assert_eq!(replies[5]["result"]["isError"], true);
}
