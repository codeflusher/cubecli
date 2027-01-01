use assert_cmd::Command;
use predicates::str::contains;
use serde_json::json;
use std::io::Write;
use std::path::Path;

fn pack(path: &Path, name: &str, loader: &str, version: &str) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("modrinth.index.json", opts).unwrap();
    let index = json!({"name":name,"formatVersion":1,"versionId":version,"game":"minecraft",
        "dependencies":{"minecraft":"1.21.1","neoforge":loader},"files":[]});
    zip.write_all(index.to_string().as_bytes()).unwrap();
    zip.start_file("server-overrides/config/example.toml", opts)
        .unwrap();
    zip.write_all(version.as_bytes()).unwrap();
    zip.start_file("overrides/config/example.toml", opts)
        .unwrap();
    zip.write_all(b"common").unwrap();
    zip.start_file(format!("overrides/mods/dependency-{version}.jar"), opts)
        .unwrap();
    zip.write_all(version.as_bytes()).unwrap();
    zip.finish().unwrap();
}

#[test]
fn update_modpack_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let first = tmp.path().join("first.mrpack");
    let second = tmp.path().join("second.mrpack");
    pack(&first, "Example", "21.1.268", "1");
    pack(&second, "Example", "21.1.269", "2");
    let cli = || {
        let mut cmd = Command::cargo_bin("cubecli").unwrap();
        cmd.env("HOME", tmp.path())
            .env("CUBECLI_NO_DOWNLOAD", "1")
            .current_dir(&root);
        cmd
    };
    cli()
        .args(["create", "--from-pack"])
        .arg(&first)
        .assert()
        .success();
    let config = root.join("config/example.toml");
    let state = root.join(".cubecli/mrpack.json");
    std::fs::write(root.join("mods/local.jar"), b"local").unwrap();
    let update = || {
        let mut cmd = cli();
        cmd.args(["project", "update-modpack"]).arg(&second);
        cmd
    };
    update()
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(contains("remove mods/dependency-1.jar"));
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "1");
    std::fs::remove_file(&state).unwrap();
    update().assert().failure().stderr(contains("--previous"));
    update().arg("--previous").arg(&first).assert().success();
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "2");
    assert!(!root.join("mods/dependency-1.jar").exists());
    assert!(root.join("mods/dependency-2.jar").exists());
    assert!(root.join("mods/local.jar").exists());
    assert!(
        std::fs::read_to_string(root.join(".cubecli.meta"))
            .unwrap()
            .contains("21.1.269")
    );
    update().assert().success();
    pack(&second, "Different", "21.1.269", "3");
    update().assert().failure().stderr(contains("Example"));
    pack(&second, "Example", "21.1.269", "3");
    std::fs::write(&config, b"local edit").unwrap();
    update()
        .assert()
        .failure()
        .stderr(contains("locally modified"));
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "local edit");
    assert!(!root.join("mods/dependency-3.jar").exists());
}
