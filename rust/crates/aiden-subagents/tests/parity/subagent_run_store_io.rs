//! port-of: main/services/subagents/subagent-run-store-io.test.ts

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use aiden_subagents::run_store_io::{
    MAX_SUBAGENT_RUN_STORE_BYTES, NativeSubagentRunStoreStorage, SubagentRunStoreFailure, SubagentRunStoreReadResult,
    SubagentRunStoreStatResult, SubagentRunStoreStorage, is_subagent_run_store_generation,
};

fn create_fifo(path: &std::path::Path) {
    let status = Command::new("/usr/bin/mkfifo").arg(path).status().expect("mkfifo should spawn");
    assert!(status.success(), "mkfifo failed");
}

/// ts: native run-store adapter accepts the platform generation and round-trips data
#[tokio::test]
async fn native_run_store_adapter_accepts_platform_generation_and_round_trips_data() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store_dir = tmp.path().join("store");
    let storage = NativeSubagentRunStoreStorage::new(&store_dir);

    assert_eq!(storage.stat().expect("stat supported").await.expect("stat"), SubagentRunStoreStatResult::Missing);
    assert_eq!(storage.read().await.expect("read"), SubagentRunStoreReadResult::Missing);

    let first = storage.write("missing", r#"{"revision":1}"#).await.expect("first write");
    assert!(is_subagent_run_store_generation(&first));
    let field_count = first.split('-').count();
    #[cfg(target_os = "macos")]
    assert_eq!(field_count, 9);
    #[cfg(target_os = "linux")]
    assert_eq!(field_count, 7);

    assert_eq!(
        storage.stat().unwrap().await.expect("stat after write"),
        SubagentRunStoreStatResult::Data { generation: first.clone() }
    );
    assert_eq!(
        storage.read().await.expect("read after write"),
        SubagentRunStoreReadResult::Data { contents: br#"{"revision":1}"#.to_vec(), generation: first.clone() }
    );

    let second = storage.write(&first, r#"{"revision":2}"#).await.expect("second write");
    assert_ne!(second, first);
    assert_eq!(storage.stat().unwrap().await.expect("stat 2"), SubagentRunStoreStatResult::Data { generation: second });
    storage.sync_directory().await.expect("sync");
    storage.close().await.expect("close");
}

/// ts: native run-store stat reports oversized stores and rejects permissive or non-regular files
#[tokio::test]
async fn native_run_store_stat_reports_oversized_and_rejects_permissive_or_non_regular_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store_dir = tmp.path().join("store");
    let target = store_dir.join("runs.json");
    let storage = NativeSubagentRunStoreStorage::new(&store_dir);

    storage.write("missing", r#"{"revision":1}"#).await.expect("write");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let err = storage.stat().unwrap().await.expect_err("permissive mode must fail stat");
    assert_eq!(err.failure, SubagentRunStoreFailure::InvalidMode);
    assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o644);
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");

    let hardlink = tmp.path().join("hardlink.json");
    std::fs::hard_link(&target, &hardlink).expect("hard link");
    let err = storage.stat().unwrap().await.expect_err("hardlink must fail stat");
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);
    std::fs::remove_file(&hardlink).expect("rm hardlink");

    std::fs::write(&target, vec![b' '; MAX_SUBAGENT_RUN_STORE_BYTES + 1]).expect("write big");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    let oversized_stat = storage.stat().unwrap().await.expect("oversized stat");
    let oversized_read = storage.read().await.expect("oversized read");
    assert!(matches!(oversized_stat, SubagentRunStoreStatResult::Oversized { .. }));
    assert_eq!(oversized_stat.generation(), oversized_read.generation());

    std::fs::remove_file(&target).expect("rm target");
    let outside = tmp.path().join("outside.json");
    std::fs::write(&outside, "{}").expect("write outside");
    std::os::unix::fs::symlink(&outside, &target).expect("symlink");
    let err = storage.stat().unwrap().await.expect_err("symlink must fail stat");
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);

    std::fs::remove_file(&target).expect("rm symlink");
    create_fifo(&target);
    let err = storage.stat().unwrap().await.expect_err("fifo must fail stat");
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);
    storage.close().await.expect("close");
}

/// ts: native generation admits exactly Linux and macOS field shapes
#[test]
fn native_generation_admits_exactly_linux_and_macos_field_shapes() {
    assert!(is_subagent_run_store_generation("missing"));
    for fields in 1..=12 {
        let token = vec!["a1"; fields].join("-");
        assert_eq!(is_subagent_run_store_generation(&token), fields == 7 || fields == 9);
    }
    for bad in ["", "A-1-1-1-1-1-1", "1-1-1-1-1-1-1\n", "1--1-1-1-1-1-1"] {
        assert!(!is_subagent_run_store_generation(bad));
    }
}
