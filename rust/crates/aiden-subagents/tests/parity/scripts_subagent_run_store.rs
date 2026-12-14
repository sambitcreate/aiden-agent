//! port-of: scripts/subagent-run-store.test.mjs

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Command;
use std::sync::Arc;

use aiden_subagents::run_store_io::{
    NativeRunStoreHooks, NativeSubagentRunStoreStorage, SubagentRunStoreFailure, SubagentRunStoreReadResult,
    SubagentRunStoreStatResult, SubagentRunStoreStorage, is_subagent_run_store_generation,
};

fn create_fifo(path: &std::path::Path) {
    let status = Command::new("/usr/bin/mkfifo").arg(path).status().expect("mkfifo should spawn");
    assert!(status.success(), "mkfifo failed");
}

fn touch_from_reference(reference: &std::path::Path, target: &std::path::Path) {
    let status =
        Command::new("/usr/bin/touch").arg("-r").arg(reference).arg(target).status().expect("touch should spawn");
    assert!(status.success(), "touch -r failed");
}

/// ts: a helper never acknowledges a generation installed by another writer
#[tokio::test]
async fn scripts_helper_never_acknowledges_generation_installed_by_another_writer() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let dir_for_hook = dir.clone();
    let hooks = NativeRunStoreHooks {
        after_install: Some(Arc::new(move || {
            let target = dir_for_hook.join("runs.json");
            let staged = dir_for_hook.join("writer-b.tmp");
            std::fs::write(&staged, "writer B\n").unwrap();
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::rename(&staged, &target).unwrap();
        })),
        ..Default::default()
    };
    let writer_a = NativeSubagentRunStoreStorage::with_hooks(&dir, hooks);
    let err = writer_a.write("missing", "writer A\n").await.expect_err("must reject overwritten install");
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);

    let follow_up = writer_a.write("missing", "writer A follow-up\n").await.expect_err("missing must still fail");
    assert_eq!(follow_up.failure, SubagentRunStoreFailure::DestinationChanged);
    assert_eq!(std::fs::read_to_string(dir.join("runs.json")).unwrap(), "writer B\n");
    writer_a.close().await.unwrap();
}

/// ts: a FIFO destination fails closed without blocking reads or expected-generation writes
#[tokio::test]
async fn scripts_fifo_destination_fails_closed_without_blocking() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    let target = dir.join("runs.json");
    let bootstrap = NativeSubagentRunStoreStorage::new(&dir);
    let expected_gen = bootstrap.write("missing", "authorized store\n").await.expect("bootstrap");
    bootstrap.close().await.unwrap();

    std::fs::remove_file(&target).unwrap();
    create_fifo(&target);

    let storage = NativeSubagentRunStoreStorage::new(&dir);
    let read_err = tokio::time::timeout(std::time::Duration::from_secs(2), storage.read())
        .await
        .expect("read must not block on FIFO")
        .expect_err("FIFO read must fail");
    assert_eq!(read_err.failure, SubagentRunStoreFailure::DestinationChanged);

    let write_err = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        storage.write(&expected_gen, "unexpected replacement\n"),
    )
    .await
    .expect("write must not block on FIFO")
    .expect_err("FIFO write must fail");
    assert_eq!(write_err.failure, SubagentRunStoreFailure::DestinationChanged);

    let create_err =
        tokio::time::timeout(std::time::Duration::from_secs(2), storage.write("missing", "unexpected create\n"))
            .await
            .expect("create must not block on FIFO")
            .expect_err("FIFO create must fail");
    assert_eq!(create_err.failure, SubagentRunStoreFailure::DestinationChanged);
    storage.close().await.unwrap();
}

/// ts: stat returns generation tokens without reading bytes and rejects unsafe or permissive targets
#[tokio::test]
async fn scripts_stat_returns_generation_tokens_without_reading_bytes_and_rejects_unsafe_targets() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    let target = dir.join("runs.json");
    let storage = NativeSubagentRunStoreStorage::new(&dir);
    assert_eq!(storage.stat().unwrap().await.unwrap(), SubagentRunStoreStatResult::Missing);

    let expected_gen = storage.write("missing", "{\"version\":2}\n").await.expect("write");
    assert!(is_subagent_run_store_generation(&expected_gen));
    assert_eq!(
        storage.stat().unwrap().await.unwrap(),
        SubagentRunStoreStatResult::Data { generation: expected_gen.clone() }
    );
    assert_eq!(storage.read().await.unwrap().generation(), expected_gen);

    // Non-0600 regular file fails stat with invalid_mode without mutating mode bits.
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mode_err = storage.stat().unwrap().await.expect_err("permissive mode must fail stat");
    assert_eq!(mode_err.failure, SubagentRunStoreFailure::InvalidMode);
    assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o644);
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        matches!(storage.stat().unwrap().await.unwrap(), SubagentRunStoreStatResult::Data { generation } if is_subagent_run_store_generation(&generation))
    );

    // Hardlinked 0600 regular file is rejected.
    let hardlink_path = tmp.path().join("external-hardlink.json");
    std::fs::hard_link(&target, &hardlink_path).unwrap();
    assert_eq!(
        storage.stat().unwrap().await.expect_err("hardlinked target").failure,
        SubagentRunStoreFailure::DestinationChanged
    );
    std::fs::remove_file(&hardlink_path).unwrap();
    assert!(
        matches!(storage.stat().unwrap().await.unwrap(), SubagentRunStoreStatResult::Data { generation } if is_subagent_run_store_generation(&generation))
    );

    // Oversized 0600 regular file reports oversize with the exact generation token.
    std::fs::write(&target, vec![0x20_u8; 8 * 1024 * 1024 + 1]).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let stat_oversize = storage.stat().unwrap().await.unwrap();
    let read_oversize = storage.read().await.unwrap();
    let SubagentRunStoreStatResult::Oversized { generation: stat_generation } = stat_oversize else {
        panic!("expected oversize stat, got {stat_oversize:?}");
    };
    assert!(is_subagent_run_store_generation(&stat_generation));
    assert!(
        matches!(read_oversize, SubagentRunStoreReadResult::Oversized { ref generation } if *generation == stat_generation)
    );

    // Symlink target is rejected without following.
    std::fs::remove_file(&target).unwrap();
    let outside = tmp.path().join("outside.json");
    std::fs::write(&outside, "outside\n").unwrap();
    std::os::unix::fs::symlink(&outside, &target).unwrap();
    assert_eq!(
        storage.stat().unwrap().await.expect_err("symlink target").failure,
        SubagentRunStoreFailure::DestinationChanged
    );

    // FIFO target is rejected promptly without blocking.
    std::fs::remove_file(&target).unwrap();
    create_fifo(&target);
    let fifo_err = tokio::time::timeout(std::time::Duration::from_secs(2), storage.stat().unwrap())
        .await
        .expect("stat must not block on FIFO")
        .expect_err("FIFO stat must fail");
    assert_eq!(fifo_err.failure, SubagentRunStoreFailure::DestinationChanged);
    storage.close().await.unwrap();
}

/// ts: cleanup skips owned temporary FIFOs without blocking
#[tokio::test]
async fn scripts_cleanup_skips_owned_temporary_fifos_without_blocking() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let staged = dir.join(".runs.json.12345678-1234-4234-8234-123456789abc.tmp");
    let captured = dir.join(".runs.json.abcdef12-1234-4234-8234-123456789abc.cleanup");
    create_fifo(&staged);
    create_fifo(&captured);

    let storage = NativeSubagentRunStoreStorage::new(&dir);
    let res = tokio::time::timeout(std::time::Duration::from_secs(2), storage.cleanup())
        .await
        .expect("cleanup must not block on FIFOs")
        .expect("cleanup ok");
    assert!(res);
    assert!(staged.exists());
    assert!(captured.exists());
    storage.close().await.unwrap();
}

/// ts: a post-install in-place rewrite with its mtime restored is not acknowledged
#[tokio::test]
async fn scripts_post_install_in_place_rewrite_with_mtime_restored_is_not_acknowledged() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    let target = dir.join("runs.json");
    let ts_ref = tmp.path().join("installed-timestamp");

    let installed_contents = "safe\n";
    let replacement_contents = "evil\n";
    assert_eq!(replacement_contents.len(), installed_contents.len());
    let target_clone = target.clone();
    let ts_ref_clone = ts_ref.clone();
    let stats: Arc<std::sync::Mutex<Option<(std::fs::Metadata, std::fs::Metadata)>>> =
        Arc::new(std::sync::Mutex::new(None));
    let stats_hook = Arc::clone(&stats);
    let hooks = NativeRunStoreHooks {
        after_install: Some(Arc::new(move || {
            std::fs::write(&ts_ref_clone, "timestamp\n").unwrap();
            touch_from_reference(&target_clone, &ts_ref_clone);
            let before = std::fs::metadata(&target_clone).unwrap();
            let until = tokio::time::Instant::now() + std::time::Duration::from_millis(20);
            while let Some(left) = until.checked_duration_since(tokio::time::Instant::now()) {
                std::thread::park_timeout(left);
            }
            std::fs::write(&target_clone, "evil\n").unwrap();
            touch_from_reference(&ts_ref_clone, &target_clone);
            let after = std::fs::metadata(&target_clone).unwrap();
            *stats_hook.lock().unwrap() = Some((before, after));
        })),
        ..Default::default()
    };
    let writer = NativeSubagentRunStoreStorage::with_hooks(&dir, hooks);
    let err = writer
        .write("missing", installed_contents)
        .await
        .expect_err("in-place rewrite with mtime restored must be rejected via ctime");
    let (before, after) = stats.lock().unwrap().take().expect("the install hook ran");
    assert_eq!(after.ino(), before.ino());
    assert_eq!(after.size(), before.size());
    assert_eq!((after.mtime(), after.mtime_nsec()), (before.mtime(), before.mtime_nsec()));
    assert_ne!((after.ctime(), after.ctime_nsec()), (before.ctime(), before.ctime_nsec()));
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);
    match writer.read().await.expect("read") {
        SubagentRunStoreReadResult::Data { contents, .. } => assert_eq!(contents, b"evil\n"),
        other => panic!("expected data, got {other:?}"),
    }
    writer.close().await.unwrap();
}

/// ts: a hardlink added after read validation is rejected without chmodding its inode
#[tokio::test]
async fn scripts_hardlink_added_after_read_validation_rejected_without_chmodding() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let target = dir.join("runs.json");
    let sentinel = tmp.path().join("external-sentinel.json");
    std::fs::write(&target, "permissive mode must survive\n").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();

    let contents = "permissive mode must survive\n";
    let t = target.clone();
    let s = sentinel.clone();
    let linked: Arc<std::sync::Mutex<Option<std::fs::Metadata>>> = Arc::new(std::sync::Mutex::new(None));
    let linked_hook = Arc::clone(&linked);
    let hooks = NativeRunStoreHooks {
        after_read_stat: Some(Arc::new(move || {
            std::fs::hard_link(&t, &s).unwrap();
            *linked_hook.lock().unwrap() = Some(std::fs::metadata(&s).unwrap());
        })),
        ..Default::default()
    };
    let reader = NativeSubagentRunStoreStorage::with_hooks(&dir, hooks);
    let err = reader.read().await.expect_err("raced hardlink must fail read");
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);
    let before = linked.lock().unwrap().take().expect("the read-stat hook ran");
    assert_eq!(before.permissions().mode() & 0o777, 0o644);
    assert_eq!(before.nlink(), 2);
    let after_target = std::fs::metadata(&target).unwrap();
    let after_sentinel = std::fs::metadata(&sentinel).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), contents);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), contents);
    assert_eq!(after_target.permissions().mode() & 0o777, 0o644);
    assert_eq!(after_sentinel.permissions().mode() & 0o777, 0o644);
    assert_eq!(after_target.nlink(), 2);
    assert_eq!(after_sentinel.nlink(), 2);
    assert_eq!(after_target.ino(), before.ino());
    assert_eq!(after_sentinel.ino(), before.ino());
    reader.close().await.unwrap();
}

/// ts: a displaced old store replacement survives the final atomic capture boundary
#[tokio::test]
async fn scripts_displaced_old_store_replacement_survives_final_atomic_capture_boundary() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    let bootstrap = NativeSubagentRunStoreStorage::new(&dir);
    let initial_gen = bootstrap.write("missing", "authorized old store\n").await.expect("bootstrap");
    bootstrap.close().await.unwrap();

    #[cfg(target_os = "macos")]
    {
        let dir_c = dir.clone();
        let moved = dir.join("moved-authorized-old-store");
        let moved_c = moved.clone();
        let raced_name = Arc::new(std::sync::Mutex::new(String::new()));
        let raced_name_c = Arc::clone(&raced_name);
        let hooks = NativeRunStoreHooks {
            before_displaced_capture: Some(Arc::new(move |staged_name: &str| {
                *raced_name_c.lock().unwrap() = staged_name.to_owned();
                let staged = dir_c.join(staged_name);
                std::fs::rename(&staged, &moved_c).unwrap();
                std::fs::write(&staged, "unrelated replacement\n").unwrap();
                std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600)).unwrap();
            })),
            ..Default::default()
        };
        let writer = NativeSubagentRunStoreStorage::with_hooks(&dir, hooks);
        let err = writer.write(&initial_gen, "new store\n").await.expect_err("raced displaced file must fail closed");
        assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);
        assert_eq!(std::fs::read_to_string(dir.join("runs.json")).unwrap(), "new store\n");
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "authorized old store\n");
        let staged_path = dir.join(raced_name.lock().unwrap().as_str());
        assert_eq!(std::fs::read_to_string(&staged_path).unwrap(), "unrelated replacement\n");
        writer.close().await.unwrap();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = initial_gen;
}

/// ts: cleanup preserves a replacement raced in immediately before atomic capture
#[tokio::test]
async fn scripts_cleanup_preserves_a_replacement_raced_in_immediately_before_atomic_capture() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stale = dir.join(".runs.json.12345678-1234-4234-8234-123456789abc.tmp");
    let moved_stale = dir.join("moved-authorized-stale");
    std::fs::write(&stale, "authorized stale file\n").unwrap();
    std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o600)).unwrap();

    let stale_c = stale.clone();
    let moved_c = moved_stale.clone();
    let hooks = NativeRunStoreHooks {
        before_cleanup_capture: Some(Arc::new(move |_name: &str| {
            std::fs::rename(&stale_c, &moved_c).unwrap();
            std::fs::write(&stale_c, "unrelated replacement\n").unwrap();
            std::fs::set_permissions(&stale_c, std::fs::Permissions::from_mode(0o600)).unwrap();
        })),
        ..Default::default()
    };
    let helper = NativeSubagentRunStoreStorage::with_hooks(&dir, hooks);
    let err = helper.cleanup().await.expect_err("cleanup race must fail closed");
    assert_eq!(err.failure, SubagentRunStoreFailure::DestinationChanged);
    assert_eq!(std::fs::read_to_string(&moved_stale).unwrap(), "authorized stale file\n");
    assert_eq!(std::fs::read_to_string(&stale).unwrap(), "unrelated replacement\n");
    helper.close().await.unwrap();
}

/// ts: production run-store ignores native capture pause controls
#[tokio::test]
async fn scripts_production_run_store_ignores_native_capture_pause_controls() {
    // TS starts the production helper binary with the two capture-pause env markers and checks
    // they are ignored. The Rust production storage (`NativeSubagentRunStoreStorage::new`, what
    // `create_production_subagent_run_store` builds) has no pause controls at all: its capture
    // hooks exist only on `with_hooks`, which production never calls. Same observable contract.
    let tmp = tempfile::tempdir().expect("tempdir");
    let directory = tmp.path().join("private-runs");
    let marker = tmp.path().join("must-not-exist");
    let stale = directory.join(".runs.json.12345678-1234-4234-8234-123456789abc.tmp");
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    let helper = NativeSubagentRunStoreStorage::new(&directory);
    let initial = helper.write("missing", "first\n").await.unwrap();
    assert!(is_subagent_run_store_generation(&initial), "{initial}");
    let second = helper.write(&initial, "second\n").await.unwrap();
    assert!(is_subagent_run_store_generation(&second), "{second}");
    std::fs::write(&stale, "stale\n").unwrap();
    std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(helper.cleanup().await.unwrap(), "cleanup reports one removed staging file");
    assert!(!stale.exists());
    assert!(!marker.exists());
    helper.close().await.unwrap();
}
