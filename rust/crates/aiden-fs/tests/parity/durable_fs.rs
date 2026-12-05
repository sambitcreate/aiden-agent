//! port-of: main/services/durable-fs.test.ts

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_fs::{DurableIo, StoreError, WriteAtomic, WriteJson, write_file_atomic, write_json_atomic};
use aiden_json::json;

use crate::support::{Scratch, is_root};

fn scratch() -> Scratch {
    Scratch::new("aiden-durable-fs-")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// ts: replaces a file atomically with the requested owner-only mode
#[test]
fn replaces_a_file_atomically_with_the_requested_owner_only_mode() {
    let dir = scratch();
    let target = dir.join("state.json");
    fs::write(&target, "old").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();

    write_file_atomic(&target, b"new", WriteAtomic { mode: Some(0o600), ..Default::default() }).unwrap();

    assert_eq!(read(&target), "new");
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(dir.names(), ["state.json"]);
}

/// ts: a target whose name is near the file system's limit still saves
#[test]
fn a_target_whose_name_is_near_the_file_systems_limit_still_saves() {
    let dir = scratch();
    let name = "进".repeat(80);
    assert_eq!(name.len(), 240);
    let target = dir.join(&name);
    write_file_atomic(&target, b"first", WriteAtomic::default()).unwrap();
    write_file_atomic(&target, b"second", WriteAtomic { mode: Some(0o600), ..Default::default() }).unwrap();
    assert_eq!(read(&target), "second");
    assert_eq!(dir.names(), [name]);
}

struct FailSyncFile;
impl DurableIo for FailSyncFile {
    fn sync_file(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::other("injected EIO"))
    }
}

/// ts: a failed staged-file fsync keeps the previous bytes and leaves no staging file
#[test]
fn a_failed_staged_file_fsync_keeps_the_previous_bytes_and_leaves_no_staging_file() {
    let dir = scratch();
    let target = dir.join("state.json");
    fs::write(&target, "previous").unwrap();

    let error =
        write_file_atomic(&target, b"replacement", WriteAtomic { io: Some(&FailSyncFile), ..Default::default() })
            .unwrap_err();
    assert!(error.to_string().contains("injected EIO"));

    assert_eq!(read(&target), "previous");
    assert_eq!(dir.names(), ["state.json"]);
}

/// ts: a rejecting publication fence keeps the previous bytes and leaves no staging file
#[test]
fn a_rejecting_publication_fence_keeps_the_previous_bytes_and_leaves_no_staging_file() {
    let dir = scratch();
    let target = dir.join("state.json");
    fs::write(&target, "previous").unwrap();

    let staged_when_fenced = std::sync::Mutex::new(Vec::new());
    let fence = || -> Result<(), StoreError> {
        *staged_when_fenced.lock().unwrap() = dir.names();
        Err(StoreError::other("access changed"))
    };
    let error =
        write_file_atomic(&target, b"replacement", WriteAtomic { before_publish: Some(&fence), ..Default::default() })
            .unwrap_err();
    assert!(error.to_string().contains("access changed"));

    assert_eq!(staged_when_fenced.lock().unwrap().len(), 2, "the fence runs once the replacement is staged");
    assert_eq!(read(&target), "previous");
    assert_eq!(dir.names(), ["state.json"]);
}

struct FailRename;
impl DurableIo for FailRename {
    fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::other("injected ENOSPC"))
    }
}

/// ts: a crash-equivalent rename failure keeps the previous bytes
#[test]
fn a_crash_equivalent_rename_failure_keeps_the_previous_bytes() {
    let dir = scratch();
    let target = dir.join("state.json");
    fs::write(&target, "previous").unwrap();

    let error = write_file_atomic(&target, b"replacement", WriteAtomic { io: Some(&FailRename), ..Default::default() })
        .unwrap_err();
    assert!(error.to_string().contains("injected ENOSPC"));

    assert_eq!(read(&target), "previous");
    assert_eq!(dir.names(), ["state.json"]);
}

struct FailDirSync;
impl DurableIo for FailDirSync {
    fn sync_directory(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::other("injected dir sync"))
    }
}

/// ts: a post-rename directory fsync failure is reported after the new bytes are whole
#[test]
fn a_post_rename_directory_fsync_failure_is_reported_after_the_new_bytes_are_whole() {
    let dir = scratch();
    let target = dir.join("state.json");
    fs::write(&target, "previous").unwrap();

    let error =
        write_file_atomic(&target, b"replacement", WriteAtomic { io: Some(&FailDirSync), ..Default::default() })
            .unwrap_err();
    assert!(error.to_string().contains("injected dir sync"));

    // The caller learns durability is uncertain, but readers never see a mix.
    assert_eq!(read(&target), "replacement");
    assert_eq!(dir.names(), ["state.json"]);
}

/// ts: an unwritable directory (EACCES) rejects without touching the destination
#[test]
fn an_unwritable_directory_eacces_rejects_without_touching_the_destination() {
    if is_root() {
        return; // root bypasses directory permissions
    }
    let dir = scratch();
    let target = dir.join("state.json");
    fs::write(&target, "previous").unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();

    let error = write_file_atomic(&target, b"replacement", WriteAtomic::default()).unwrap_err();
    assert_eq!(error.code(), Some("EACCES"));

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(read(&target), "previous");
    assert_eq!(dir.names(), ["state.json"]);
}

/// ts: exclusive publication never replaces an existing file
#[test]
fn exclusive_publication_never_replaces_an_existing_file() {
    let dir = scratch();
    let target = dir.join("lease.json");
    fs::write(&target, "owner-a").unwrap();

    let error =
        write_file_atomic(&target, b"owner-b", WriteAtomic { exclusive: true, ..Default::default() }).unwrap_err();
    assert_eq!(error.code(), Some("EEXIST"));
    assert_eq!(read(&target), "owner-a");
    assert_eq!(dir.names(), ["lease.json"]);

    let fresh = dir.join("fresh.json");
    write_file_atomic(&fresh, b"owner-b", WriteAtomic { exclusive: true, mode: Some(0o600), ..Default::default() })
        .unwrap();
    assert_eq!(read(&fresh), "owner-b");
    assert_eq!(dir.names(), ["fresh.json", "lease.json"]);
}

/// ts: concurrent writers to one destination never collide on a staging name
#[test]
fn concurrent_writers_to_one_destination_never_collide_on_a_staging_name() {
    let dir = Arc::new(scratch());
    let target = dir.join("state.json");
    let values: Vec<String> = (0..24).map(|i| format!("value-{i}")).collect();

    std::thread::scope(|s| {
        for value in &values {
            let target = target.clone();
            s.spawn(move || {
                write_file_atomic(&target, value.as_bytes(), WriteAtomic { no_fsync: true, ..Default::default() })
                    .unwrap();
            });
        }
    });

    assert!(values.contains(&read(&target)));
    assert_eq!(dir.names(), ["state.json"]);
}

/// ts: writeJsonAtomic creates missing parents and round-trips JSON
#[test]
fn write_json_atomic_creates_missing_parents_and_round_trips_json() {
    let dir = scratch();
    let target = dir.path().join("nested").join("deeper").join("doc.json");

    write_json_atomic(
        &target,
        &json!({ "version": 1, "items": [1, 2] }),
        WriteJson {
            trailing_newline: true,
            write: WriteAtomic { mkdir_mode: Some(0o700), ..Default::default() },
            ..Default::default()
        },
    )
    .unwrap();

    let text = read(&target);
    assert!(text.ends_with('\n'));
    assert_eq!(aiden_json::parse(&text).unwrap(), json!({ "version": 1, "items": [1, 2] }));
    // `writeJsonAtomic(target, undefined)` has no Rust counterpart: `&Value` cannot be
    // `undefined`, so the TypeError case is rejected at compile time. The file is unchanged.
    assert_eq!(aiden_json::parse(&read(&target)).unwrap(), json!({ "version": 1, "items": [1, 2] }));
}

struct CountingRename(AtomicUsize);
impl DurableIo for CountingRename {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        fs::rename(from, to)
    }
}

/// ts: the synchronous publication fence observes revocation queued by the last awaited validator
#[test]
fn the_synchronous_publication_fence_observes_revocation_queued_by_the_last_awaited_validator() {
    let dir = Scratch::new("aiden-publish-fence-");
    let target = dir.join("state.json");
    fs::write(&target, "old").unwrap();
    let current = AtomicBool::new(true);
    let io = CountingRename(AtomicUsize::new(0));
    let before = || -> Result<(), StoreError> {
        current.store(false, Ordering::SeqCst);
        Ok(())
    };
    let assert_current = || -> Result<(), StoreError> {
        if current.load(Ordering::SeqCst) { Ok(()) } else { Err(StoreError::other("source revoked")) }
    };
    let error = write_file_atomic(
        &target,
        b"new",
        WriteAtomic {
            before_publish: Some(&before),
            assert_current: Some(&assert_current),
            io: Some(&io),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("source revoked"));
    assert_eq!(read(&target), "old");
    assert_eq!(io.0.load(Ordering::SeqCst), 0);
}
