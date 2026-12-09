use super::*;
use crate::{ProjectLayout, ProjectMeta};

#[test]
fn recovers_an_interrupted_transaction_without_discarding_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(dir.path());
    ProjectMeta::default().save(layout.meta_file()).unwrap();
    let handle = ProjectHandle::open(layout).unwrap();
    let path = "config/features.toml";
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join(path), "enabled = false\n").unwrap();
    let journal = Journal {
        receipt: Receipt {
            commit_id: fingerprint("interrupted"),
            files: vec![path.into()],
            activation: vec![Activation::Restart],
            written: true,
        },
        patches: vec![Patch {
            path: path.into(),
            before: Some("enabled = true\n".into()),
            after: Some("enabled = false\n".into()),
        }],
    };
    atomic_write(
        dir.path(),
        PENDING,
        &serde_json::to_string(&journal).unwrap(),
    )
    .unwrap();
    let mut lock = open_lock(handle.layout()).unwrap();
    let _guard = lock.try_write().unwrap();
    recover(&handle).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(path)).unwrap(),
        "enabled = true\n"
    );
    assert!(!dir.path().join(PENDING).exists());

    atomic_write(
        dir.path(),
        PENDING,
        &serde_json::to_string(&journal).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.path().join(path), "enabled = false\nmanual = true\n").unwrap();
    let error = recover(&handle).unwrap_err();
    assert!(error.to_string().contains("recovery_conflict"));
    assert!(dir.path().join(PENDING).is_file());
    assert!(
        std::fs::read_to_string(dir.path().join(path))
            .unwrap()
            .contains("manual = true")
    );
}
