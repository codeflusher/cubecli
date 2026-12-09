use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use assert_cmd::cargo::cargo_bin;
use cubecli_core::{ProjectLayout, ProjectMeta};
use serde_json::{Value, json};
use tempfile::TempDir;

pub fn fixture(version: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut meta = ProjectMeta::default();
    meta.server.mc_version = version.into();
    meta.save(ProjectLayout::new(dir.path()).meta_file())
        .unwrap();
    std::fs::create_dir(dir.path().join("config")).unwrap();
    std::fs::create_dir(dir.path().join("reports")).unwrap();
    std::fs::create_dir(dir.path().join("home")).unwrap();
    std::fs::write(
        dir.path().join("config/test.properties"),
        "# keep\r\n  enabled : true\r\nlimit=5",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("config/sample.toml"),
        "# section\n[tuning]\namount = 4 # inline\n\"api.key\" = \"private test value\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("reports/registries.json"),
        json!({"minecraft:item": {
            "entries": {"minecraft:iron_ingot": {}, "minecraft:iron_nugget": {}}
        }})
        .to_string(),
    )
    .unwrap();
    dir
}

pub fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(cargo_bin("cubecli"));
    cmd.current_dir(root).env("HOME", root.join("home"));
    cmd
}

pub fn call(root: &Path, args: &[&str], input: Option<&Value>) -> Value {
    let mut child = cli(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        writeln!(child.stdin.take().unwrap(), "{input}").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

pub fn draft() -> Value {
    json!({"schema_version": 1, "operations": [
        {"op": "config.set", "target": "file:config/test.properties", "key": ["enabled"], "value": false},
        {"op": "config.set", "target": "file:config/sample.toml", "key": ["tuning", "amount"], "value": 8},
        {"op": "recipe.upsert", "id": "cubecli:test", "mode": "create", "recipe": {
            "kind": "crafting_shapeless", "ingredients": [{"item": "minecraft:iron_nugget"}],
            "result": {"item": "minecraft:iron_ingot", "count": 1}
        }}
    ]})
}
