//! Rust-only: `xtask new-feature` writes a feature crate and its workspace lines, or nothing.

#![allow(clippy::unwrap_used, reason = "scaffold fixtures fail loudly")]

use std::fs;

use aiden_xtask::new_feature::run;
use aiden_xtask::paths::Repo;

const MANIFEST: &str = r#"[workspace]
members = [
    "crates/aiden-core",
    "features/bots",
    "features/images",
    "apps/aiden-desktop",
]
default-members = [
    "crates/aiden-core",
    "features/images",
    "apps/aiden-desktop",
]

[workspace.dependencies]
aiden-core = { path = "crates/aiden-core" }
aiden-feature-images = { path = "features/images" }
serde = "1"
"#;

fn repo() -> (tempfile::TempDir, Repo) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("rust/features/images")).unwrap();
    fs::write(dir.path().join("rust/Cargo.toml"), MANIFEST).unwrap();
    let repo = Repo::at(dir.path());
    (dir, repo)
}

#[test]
fn a_feature_lands_in_both_member_lists_and_the_dependency_table() {
    let (_dir, repo) = repo();
    let scaffold = run(&repo, "file-notes").unwrap();
    assert_eq!(
        scaffold.files,
        [
            "rust/features/file-notes/Cargo.toml",
            "rust/features/file-notes/src/lib.rs",
            "rust/features/file-notes/tests/view.rs",
            "rust/Cargo.toml",
        ]
    );
    let expected = MANIFEST
        .replace("    \"features/images\",\n", "    \"features/images\",\n    \"features/file-notes\",\n")
        .replace("serde =", "aiden-feature-file-notes = { path = \"features/file-notes\" }\nserde =");
    assert_eq!(fs::read_to_string(repo.rust().join("Cargo.toml")).unwrap(), expected);

    let lib = fs::read_to_string(repo.rust().join("features/file-notes/src/lib.rs")).unwrap();
    assert!(lib.contains("pub trait FileNotesHost"), "{lib}");
    assert!(lib.contains("pub const FILE_NOTES_KEY: &str = \"file-notes\";"), "{lib}");
    for file in &scaffold.files[..3] {
        let text = fs::read_to_string(repo.root.join(file)).unwrap();
        for hole in ["{id}", "{Name}", "{snake}", "{SNAKE}"] {
            assert!(!text.contains(hole), "{file} still has {hole}");
        }
    }
}

#[test]
fn a_bad_or_taken_id_writes_nothing() {
    let (_dir, repo) = repo();
    for id in ["", "Notes", "file_notes", "-notes", "notes-", "a--b", "2fa", "../notes", "images"] {
        run(&repo, id).unwrap_err();
    }
    run(&repo, "file-notes").unwrap();
    run(&repo, "file-notes").unwrap_err();
    let left: Vec<_> = fs::read_dir(repo.rust().join("features")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left.len(), 2, "{left:?}");
}
