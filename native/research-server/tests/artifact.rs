use quantstone_research_server::{
    artifact::{capture, Source},
    Program,
};
use std::{fs, path::PathBuf, process::Command};
use uuid::Uuid;
fn setup() -> (PathBuf, Program) {
    let root = std::env::temp_dir().join(format!("qs-artifact-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    fs::copy("/bin/true", root.join("original")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let program = Program {
        executable: root.join("original"),
        args: vec![],
        revision: "test-v1".into(),
        sha256: None,
        resumable: false,
        readiness: false,
        source: Some(Source {
            root: root.clone(),
            files: vec!["src/main.rs".into()],
        }),
        report: None,
    };
    (root, program)
}
#[test]
fn launched_image_and_sources_survive_original_changes() {
    let (root, p) = setup();
    let task = root.join("task");
    fs::create_dir(&task).unwrap();
    let manifest = capture(&p, &task).unwrap();
    assert_eq!(manifest["executable"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(manifest["source_build_verified"], false);
    fs::copy("/bin/false", &p.executable).unwrap();
    fs::write(root.join("src/main.rs"), "changed").unwrap();
    assert!(Command::new(task.join("artifact/worker"))
        .status()
        .unwrap()
        .success());
    assert_eq!(
        fs::read_to_string(task.join("artifact/source/src/main.rs")).unwrap(),
        "fn main() {}\n"
    );
    assert!(capture(&p, &task).is_err());
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn rejects_digest_mismatch_escape_and_symlink() {
    let (root, mut p) = setup();
    for name in ["hash", "escape", "link"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    p.sha256 = Some("0".repeat(64));
    assert!(capture(&p, &root.join("hash")).is_err());
    p.sha256 = None;
    p.source.as_mut().unwrap().files = vec!["../outside".into()];
    assert!(capture(&p, &root.join("escape")).is_err());
    std::os::unix::fs::symlink("/etc/passwd", root.join("src/link")).unwrap();
    p.source.as_mut().unwrap().files = vec!["src/link".into()];
    assert!(capture(&p, &root.join("link")).is_err());
    fs::remove_dir_all(root).unwrap();
}
