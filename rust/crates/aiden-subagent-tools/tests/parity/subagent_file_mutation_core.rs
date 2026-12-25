//! port-of: main/services/subagents/subagent-file-mutation-core.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_subagent_tools::file_mutation::core::{
    MAX_SUBAGENT_FILE_CONTENT_BYTES, MAX_SUBAGENT_FILE_LINES, SubagentFileInspection, SubagentFileMutationOperation,
    SubagentFileMutationPreparer, SubagentFilePreparationFailure, SubagentWorkspaceRootIdentity,
    assert_prepared_subagent_file_mutation, canonical_subagent_file_relative_path, pin_subagent_workspace_root,
    sha256_hex,
};

fn valid_root(path: &str) -> SubagentWorkspaceRootIdentity {
    SubagentWorkspaceRootIdentity { canonical_path: path.to_owned(), device: "17".to_owned(), inode: "42".to_owned() }
}

/// ts: pins an exact canonical decimal workspace identity
#[test]
fn pins_an_exact_canonical_decimal_workspace_identity() {
    let dir = tempfile::tempdir().unwrap();
    let real_dir = dir.path().join("workspace");
    let link_dir = dir.path().join("link");
    fs::create_dir(&real_dir).unwrap();
    symlink(&real_dir, &link_dir).unwrap();

    let pinned = pin_subagent_workspace_root(link_dir.to_str().unwrap(), None).unwrap();
    assert_eq!(pinned.canonical_path, fs::canonicalize(&real_dir).unwrap().to_str().unwrap());
    assert!(pinned.device.chars().all(|c| c.is_ascii_digit()) && !pinned.device.is_empty());
    assert!(pinned.inode.chars().all(|c| c.is_ascii_digit()) && !pinned.inode.is_empty());
}

/// Not in main (`subagent-file-mutation-core.ts:334` asks once): the journal refuses such an id, so
/// the write would fail before its card.
#[test]
fn a_random_id_that_the_journal_refuses_is_replaced() {
    let allocated = AtomicUsize::new(0x1f);
    let preparer = SubagentFileMutationPreparer::new(Some(Arc::new(move || {
        format!("effect-00000000-0000-4000-8000-{:012x}", allocated.fetch_add(1, Ordering::SeqCst))
    })));
    assert_eq!(preparer.create_effect_id().unwrap(), "effect-00000000-0000-4000-8000-000000000020");
    let refused = || "effect-00000000-0000-4000-8000-00000000001f".to_owned();
    assert!(SubagentFileMutationPreparer::new(Some(Arc::new(refused))).create_effect_id().is_err());
}

/// ts: write preparation binds the full postimage and exact effect identity
#[test]
fn write_preparation_binds_the_full_postimage_and_exact_effect_identity() {
    let preparer = SubagentFileMutationPreparer::new(None);
    let root = valid_root("/tmp/workspace");
    let effect_id = preparer.create_effect_id().unwrap();
    let inspection = SubagentFileInspection {
        version: 1,
        effect_id: effect_id.clone(),
        workspace_root: root.clone(),
        relative_path: "src/app.ts".to_owned(),
        expected_revision: "absent".to_owned(),
        current_content: None,
    };
    let prepared = preparer.prepare_write(&inspection, "export const value = 1;\n").unwrap();
    assert_eq!(prepared.version, 1);
    assert_eq!(prepared.effect_id, effect_id);
    assert_eq!(prepared.operation, SubagentFileMutationOperation::Write);
    assert_eq!(prepared.workspace_root, root);
    assert_eq!(prepared.relative_path, "src/app.ts");
    assert_eq!(prepared.expected_revision, "absent");
    assert_eq!(prepared.postimage.content, "export const value = 1;\n");
    assert_eq!(prepared.postimage.sha256, sha256_hex("export const value = 1;\n"));
    assert_eq!(prepared.postimage.bytes, "export const value = 1;\n".len());
    assert_prepared_subagent_file_mutation(&prepared).unwrap();

    // Tampered postimage fails verification.
    let mut tampered = prepared.clone();
    tampered.postimage.content = "export const value = 2;\n".to_owned();
    let err = assert_prepared_subagent_file_mutation(&tampered).unwrap_err();
    assert_eq!(err.failure, SubagentFilePreparationFailure::InvalidInput);
}

/// ts: effect digest changes with the path, revision, content, and effect ID
#[test]
fn effect_digest_changes_with_the_path_revision_content_and_effect_id() {
    let preparer = SubagentFileMutationPreparer::new(None);
    let root = valid_root("/tmp/workspace");
    let base_rev = sha256_hex("before");
    let make = |effect_id: &str, path: &str, rev: &str, content: &str| {
        preparer
            .prepare_write(
                &SubagentFileInspection {
                    version: 1,
                    effect_id: effect_id.to_owned(),
                    workspace_root: root.clone(),
                    relative_path: path.to_owned(),
                    expected_revision: rev.to_owned(),
                    current_content: if rev == "absent" { None } else { Some("before".to_owned()) },
                },
                content,
            )
            .unwrap()
            .effect_digest
    };
    let d0 = make("effect-1", "a.txt", &base_rev, "after");
    assert_ne!(d0, make("effect-2", "a.txt", &base_rev, "after"));
    assert_ne!(d0, make("effect-1", "b.txt", &base_rev, "after"));
    assert_ne!(d0, make("effect-1", "a.txt", "absent", "after"));
    assert_ne!(d0, make("effect-1", "a.txt", &base_rev, "different"));
}

/// ts: edit preparation requires the expected revision and one exact match
#[test]
fn edit_preparation_requires_the_expected_revision_and_one_exact_match() {
    let preparer = SubagentFileMutationPreparer::new(None);
    let root = valid_root("/tmp/workspace");
    let current = "alpha\nbeta\ngamma\n";
    let rev = sha256_hex(current);

    let ok = preparer
        .prepare_edit(
            &SubagentFileInspection {
                version: 1,
                effect_id: "edit-1".to_owned(),
                workspace_root: root.clone(),
                relative_path: "file.txt".to_owned(),
                expected_revision: rev.clone(),
                current_content: Some(current.to_owned()),
            },
            "beta",
            "BETA",
        )
        .unwrap();
    assert_eq!(ok.postimage.content, "alpha\nBETA\ngamma\n");
    assert_eq!(ok.operation, SubagentFileMutationOperation::Edit);

    // Absent file cannot be edited.
    let absent_err = preparer
        .prepare_edit(
            &SubagentFileInspection {
                version: 1,
                effect_id: "edit-2".to_owned(),
                workspace_root: root.clone(),
                relative_path: "file.txt".to_owned(),
                expected_revision: "absent".to_owned(),
                current_content: None,
            },
            "beta",
            "BETA",
        )
        .unwrap_err();
    assert_eq!(absent_err.failure, SubagentFilePreparationFailure::Conflict);

    // Zero matches -> Conflict.
    let missing_err = preparer
        .prepare_edit(
            &SubagentFileInspection {
                version: 1,
                effect_id: "edit-3".to_owned(),
                workspace_root: root.clone(),
                relative_path: "file.txt".to_owned(),
                expected_revision: rev.clone(),
                current_content: Some(current.to_owned()),
            },
            "delta",
            "DELTA",
        )
        .unwrap_err();
    assert_eq!(missing_err.failure, SubagentFilePreparationFailure::Conflict);

    // Multiple matches -> Conflict.
    let dup = "dup\ndup\n";
    let dup_err = preparer
        .prepare_edit(
            &SubagentFileInspection {
                version: 1,
                effect_id: "edit-4".to_owned(),
                workspace_root: root,
                relative_path: "file.txt".to_owned(),
                expected_revision: sha256_hex(dup),
                current_content: Some(dup.to_owned()),
            },
            "dup",
            "DUP",
        )
        .unwrap_err();
    assert_eq!(dup_err.failure, SubagentFilePreparationFailure::Conflict);
}

/// ts: relative paths and text remain strictly bounded and canonical
#[test]
fn relative_paths_and_text_remain_strictly_bounded_and_canonical() {
    assert_eq!(canonical_subagent_file_relative_path("src/index.ts").unwrap(), "src/index.ts");
    for bad in [
        "",
        "/abs/path.ts",
        "../escape.ts",
        "a/../b.ts",
        "./rel.ts",
        "a//b.ts",
        "a/b/",
        "a\\b.ts",
        "a\0b.ts",
        ".aiden-subagent-file-temp",
        "sub/.aiden-subagent-file-abc.tmp",
        "cafe\u{0301}.txt", // NFD non-NFC
    ] {
        assert!(canonical_subagent_file_relative_path(bad).is_err(), "expected invalid path for {bad:?}");
    }

    let preparer = SubagentFileMutationPreparer::new(None);
    let root = valid_root("/tmp/workspace");
    let inspection = SubagentFileInspection {
        version: 1,
        effect_id: "bound-1".to_owned(),
        workspace_root: root,
        relative_path: "a.txt".to_owned(),
        expected_revision: "absent".to_owned(),
        current_content: None,
    };
    let oversized = "x".repeat(MAX_SUBAGENT_FILE_CONTENT_BYTES + 1);
    assert_eq!(
        preparer.prepare_write(&inspection, &oversized).unwrap_err().failure,
        SubagentFilePreparationFailure::InvalidInput
    );
    let too_many_lines = "\n".repeat(MAX_SUBAGENT_FILE_LINES);
    assert_eq!(
        preparer.prepare_write(&inspection, &too_many_lines).unwrap_err().failure,
        SubagentFilePreparationFailure::InvalidInput
    );
    assert_eq!(
        preparer.prepare_write(&inspection, "null\0byte").unwrap_err().failure,
        SubagentFilePreparationFailure::InvalidInput
    );
}
