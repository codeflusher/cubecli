mod tuning_support;

use serde_json::{Value, json};
use tuning_support::{call, draft, fixture};

#[test]
fn plans_apply_and_rollback_preserve_config_and_emit_versioned_recipes() {
    for version in ["1.20.1", "26.3"] {
        let project = fixture(version);
        let root = project.path();
        let data = call(root, &["project", "tune", "inspect", "--json"], None);
        assert_eq!(data["groups"], json!(["ModConfig", "Recipes"]));
        assert_eq!(data["total"], 3);
        assert!(!data.to_string().contains("private test value"));

        let request = draft();
        let plan = call(
            root,
            &["project", "tune", "plan", "-i", "-", "--json"],
            Some(&request),
        );
        assert_eq!(plan["diagnostics"], json!([]));
        assert_eq!(plan["changes"].as_array().unwrap().len(), 3);
        let id = plan["plan_id"].as_str().unwrap();
        assert!(!root.join("world/datapacks/cubecli-tuning").exists());

        let result = call(
            root,
            &[
                "project",
                "tune",
                "apply",
                "-i",
                "-",
                "--plan-id",
                id,
                "--json",
            ],
            Some(&request),
        );
        assert_eq!(result["commit_id"], id);
        assert_eq!(
            std::fs::read_to_string(root.join("config/test.properties")).unwrap(),
            "# keep\r\n  enabled : false\r\nlimit=5"
        );
        assert!(
            std::fs::read_to_string(root.join("config/sample.toml"))
                .unwrap()
                .contains("amount = 8 # inline")
        );
        let (directory, field, ingredient) = if version == "1.20.1" {
            ("recipes", "item", json!({"item": "minecraft:iron_nugget"}))
        } else {
            ("recipe", "id", json!("minecraft:iron_nugget"))
        };
        let recipe = root.join(format!(
            "world/datapacks/cubecli-tuning/data/cubecli/{directory}/test.json"
        ));
        let parsed: Value = serde_json::from_slice(&std::fs::read(&recipe).unwrap()).unwrap();
        assert_eq!(parsed["result"][field], "minecraft:iron_ingot");
        assert_eq!(parsed["ingredients"][0], ingredient);

        // A later edit to an already-generated recipe must have the on-disk
        // text as its pre-image, then be rolled back independently.
        let recipe_inspection = call(root, &["project", "tune", "inspect", "cubecli:test"], None);
        let fingerprint = recipe_inspection["entry"]["fingerprint"].as_str().unwrap();
        let mut replacement = request["operations"][2].clone();
        replacement["mode"] = json!("replace");
        replacement["expected_fingerprint"] = json!(fingerprint);
        replacement["recipe"]["result"]["count"] = json!(2);
        let replacement = json!({"schema_version": 1, "operations": [replacement]});
        let next_plan = call(
            root,
            &["project", "tune", "plan", "-i", "-"],
            Some(&replacement),
        );
        let next_id = next_plan["plan_id"].as_str().unwrap();
        call(
            root,
            &["project", "tune", "apply", "-i", "-", "--plan-id", next_id],
            Some(&replacement),
        );
        call(root, &["project", "tune", "rollback", next_id], None);
        let restored: Value = serde_json::from_slice(&std::fs::read(&recipe).unwrap()).unwrap();
        assert_eq!(restored["result"]["count"], 1);

        call(root, &["project", "tune", "rollback", id], None);
        assert!(!recipe.exists());
        assert_eq!(
            std::fs::read_to_string(root.join("config/test.properties")).unwrap(),
            "# keep\r\n  enabled : true\r\nlimit=5"
        );
        let rerun = call(
            root,
            &["project", "tune", "plan", "-i", "-"],
            Some(&request),
        );
        assert_eq!(rerun["diagnostics"], json!([]));
        let fresh_id = rerun["plan_id"].as_str().unwrap();
        assert_ne!(id, fresh_id);
        call(
            root,
            &["project", "tune", "apply", "-i", "-", "--plan-id", fresh_id],
            Some(&request),
        );
    }
}

#[test]
fn profiles_group_settings_and_validate_numeric_drafts() {
    let project = fixture("26.3");
    let root = project.path();
    std::fs::create_dir_all(root.join(".cubecli/tuning")).unwrap();
    let profile = json!([{
        "target": "file:config/sample.toml",
        "key": ["tuning", "amount"],
        "mc_version": "26.3",
        "group": "Energy",
        "constraints": {"unit": "FE/t", "min": 1, "max": 8, "default": 4}
    }]);
    std::fs::write(
        root.join(".cubecli/tuning/profiles.json"),
        profile.to_string(),
    )
    .unwrap();
    let catalog = call(root, &["project", "tune", "inspect", "-q", "FE/t"], None);
    let entry = &catalog["entries"][0];
    assert_eq!(entry["path"][2], "Energy");
    assert_eq!(entry["constraints"]["max"].as_f64(), Some(8.0));
    let id = entry["id"].as_str().unwrap();
    let out_of_bounds = json!({"schema_version": 1, "operations": [
        {"op": "config.set", "target": "file:config/sample.toml", "key": ["tuning", "amount"], "value": 20}
    ]});
    let plan = call(
        root,
        &["project", "tune", "plan", "-i", "-"],
        Some(&out_of_bounds),
    );
    assert_eq!(plan["diagnostics"][0]["code"], "out_of_bounds");
    let mut draft = out_of_bounds;
    draft["operations"][0]["value"] = json!(7);
    let comparison = json!({"schema_version": 1, "left": id, "right": id, "candidate_plan": draft});
    let report = call(
        root,
        &["project", "tune", "compare", "-i", "-"],
        Some(&comparison),
    );
    assert_eq!(report["unit"], "FE/t");
    assert_eq!(report["delta"].as_f64(), Some(3.0));
}
