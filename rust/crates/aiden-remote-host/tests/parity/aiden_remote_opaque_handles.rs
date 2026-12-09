//! port-of: main/services/aiden-remote-opaque-handles.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_remote_host::handles::{
    FileStat, HandleClaims, HandleCode, HandleError, HandleFilesystem, HandleKind, HandleResource, HandleStore,
    IssueOptions, ManualClock, ResolveOptions, SystemFilesystem, inspect_filesystem_identity,
};

static NEXT: AtomicUsize = AtomicUsize::new(1);

fn temp_directory(prefix: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("{prefix}{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::canonicalize(&path).unwrap()
}

fn claims() -> HandleClaims {
    HandleClaims {
        instance_id: "instance-1".to_owned(),
        device_id: "device-1".to_owned(),
        workspace_id: Some("workspace-1".to_owned()),
        root_id: "root-1".to_owned(),
        policy_revision: "policy-1".to_owned(),
        canonical_root_path: "/approved/root".to_owned(),
        canonical_path: "/approved/root/project/file.swift".to_owned(),
        filesystem_device: "device-volume-1".to_owned(),
        filesystem_inode: "inode-1".to_owned(),
        expires_at: 2_000,
        depth: Some(2),
        snapshot_id: Some("snapshot-1".to_owned()),
        kind: Some("file".to_owned()),
        ..HandleClaims::default()
    }
}

fn store_at(now: i64) -> Arc<HandleStore> {
    let clock = ManualClock::new(now);
    Arc::new(HandleStore::with_options(10_000, 5_000, clock.function(), Arc::new(aiden_remote_crypto::OsRandom)))
}

fn rejects_code<T: std::fmt::Debug>(action: impl FnOnce() -> Result<T, HandleError>, code: HandleCode) {
    match action() {
        Ok(value) => panic!("expected {code:?}, got {value:?}"),
        Err(error) => assert_eq!(error.0, code),
    }
}

fn is_token_syntax(token: &str) -> bool {
    let Some((kind, rest)) = token.split_once('_') else { return false };
    matches!(kind, "loc" | "cur" | "sel" | "file")
        && rest.len() == 43
        && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// ts: opaque handles store only a digest and bind identity, root policy, path identity, and snapshot
#[test]
fn opaque_handles_store_only_a_digest_and_bind_identity_root_policy_path_identity_and_snapshot() {
    let store = store_at(1_000);
    let token = store.issue(HandleKind::File, &claims(), &IssueOptions::default()).unwrap();
    assert!(token.starts_with("file_"));
    assert_eq!(token.len(), 48, "{token}");
    assert!(is_token_syntax(&token));
    assert!(!store.stored_token_material().iter().any(|entry| entry == &token));
    assert_eq!(
        store.resolve(
            &token,
            HandleKind::File,
            &claims(),
            ResolveOptions { now: Some(1_000), ..ResolveOptions::default() }
        ),
        Ok(claims())
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &HandleClaims { device_id: "device-2".to_owned(), ..claims() },
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::WrongDevice,
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &HandleClaims { workspace_id: Some("workspace-2".to_owned()), ..claims() },
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::RootPolicyChanged,
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &HandleClaims { workspace_id: None, ..claims() },
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::RootPolicyChanged,
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &HandleClaims { policy_revision: "policy-2".to_owned(), ..claims() },
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::RootPolicyChanged,
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &HandleClaims { filesystem_inode: "inode-2".to_owned(), ..claims() },
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::FilesystemIdentityChanged,
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &HandleClaims { canonical_path: "/outside/file.swift".to_owned(), ..claims() },
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::PathOutsideRoot,
    );
    rejects_code(
        || {
            store.resolve(
                &token,
                HandleKind::File,
                &claims(),
                ResolveOptions { now: Some(2_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::Expired,
    );
    rejects_code(
        || {
            store.issue(
                HandleKind::File,
                &HandleClaims { workspace_id: None, expires_at: 3_000, ..claims() },
                &IssueOptions::default(),
            )
        },
        HandleCode::Invalid,
    );
}

/// ts: mapAidenOpaqueHandleError maps all seven handle codes for file and folder-browser resources and rethrows other errors
#[test]
fn map_maps_all_seven_handle_codes_for_file_and_folder_browser_resources_and_rethrows_other_errors() {
    // `mapAidenOpaqueHandleError` takes `unknown` and rethrows anything that is not a handle
    // error; the Rust seam's input is already a `HandleError`, so a foreign error cannot reach
    // `map` at all. The file/folder-browser mapping itself is the part with behaviour.
    let expected = [
        (
            HandleCode::WrongDevice,
            403_u16,
            false,
            "This file link is no longer valid. Refresh Files and try again.",
            "This folder-browser link is no longer valid.",
        ),
        (
            HandleCode::Expired,
            410,
            false,
            "This file link expired. Refresh Files and try again.",
            "This folder-browser link expired. Refresh the approved roots and try again.",
        ),
        (
            HandleCode::Capacity,
            429,
            true,
            "Aiden's file-handle capacity is temporarily full.",
            "Aiden's folder-browser handle capacity is temporarily full.",
        ),
        (
            HandleCode::RootPolicyChanged,
            409,
            false,
            "This file link is no longer valid. Refresh Files and try again.",
            "This folder-browser link is no longer valid.",
        ),
        (
            HandleCode::FilesystemIdentityChanged,
            409,
            false,
            "This file link is no longer valid. Refresh Files and try again.",
            "This folder-browser link is no longer valid.",
        ),
        (
            HandleCode::PathOutsideRoot,
            409,
            false,
            "This file link is no longer valid. Refresh Files and try again.",
            "This folder-browser link is no longer valid.",
        ),
        (
            HandleCode::Invalid,
            400,
            false,
            "This file link is no longer valid. Refresh Files and try again.",
            "This folder-browser link is no longer valid.",
        ),
    ];
    for (code, status, retryable, file_message, browser_message) in expected {
        for (resource, message) in
            [(HandleResource::File, file_message), (HandleResource::FolderBrowser, browser_message)]
        {
            let mapped = HandleError(code).map(resource);
            let service = mapped.as_service_error();
            assert_eq!(service.code, code.error_code(), "{code:?}");
            assert_eq!(service.status, status, "{code:?}");
            assert_eq!(service.retryable, retryable, "{code:?}");
            assert_eq!(service.message, message, "{code:?}");
        }
    }
}

/// ts: filesystem inspection canonicalizes roots and rejects symlink escapes
#[test]
fn filesystem_inspection_canonicalizes_roots_and_rejects_symlink_escapes() {
    let directory = temp_directory("aiden-handle-root-");
    let root = directory.join("root");
    let outside = directory.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("safe.txt"), "safe").unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    let filesystem = SystemFilesystem;
    let root_text = root.to_string_lossy().into_owned();
    let safe = inspect_filesystem_identity(&filesystem, &root_text, &root.join("safe.txt").to_string_lossy()).unwrap();
    assert!(safe.canonical_path.starts_with(&format!("{}/", safe.canonical_root_path)));
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("escape.txt")).unwrap();
    let escape = inspect_filesystem_identity(&filesystem, &root_text, &root.join("escape.txt").to_string_lossy());
    assert_eq!(escape.unwrap_err().0, HandleCode::PathOutsideRoot);
    std::fs::hard_link(outside.join("secret.txt"), root.join("hardlink.txt")).unwrap();
    let hardlink = inspect_filesystem_identity(&filesystem, &root_text, &root.join("hardlink.txt").to_string_lossy());
    assert_eq!(hardlink.unwrap_err().0, HandleCode::PathOutsideRoot);
    let directory_identity = inspect_filesystem_identity(&filesystem, &root_text, &root_text).unwrap();
    assert_eq!(directory_identity.kind, "directory");
    std::fs::remove_dir_all(&directory).unwrap();
}

/// ts: selection handles are atomic single-use even under concurrent consumers
#[test]
fn selection_handles_are_atomic_single_use_even_under_concurrent_consumers() {
    let store = store_at(1_000);
    let selection =
        HandleClaims { workspace_id: None, snapshot_id: None, kind: Some("directory".to_owned()), ..claims() };
    let token = store.issue(HandleKind::Selection, &selection, &IssueOptions::default()).unwrap();
    let (first, second) = std::thread::scope(|scope| {
        let spawn = |workspace: &'static str| {
            let store = Arc::clone(&store);
            let token = token.clone();
            let selection = selection.clone();
            scope.spawn(move || store.consume_selection(&token, &selection, 1_000, |_claims| Ok(workspace)))
        };
        let first = spawn("workspace-1");
        let second = spawn("workspace-2");
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!([first.is_ok(), second.is_ok()].iter().filter(|ok| **ok).count(), 1);
    assert_eq!([first.is_err(), second.is_err()].iter().filter(|err| **err).count(), 1);

    let retry_store = store_at(1_000);
    let retry_token = retry_store.issue(HandleKind::Selection, &selection, &IssueOptions::default()).unwrap();
    let failed = retry_store.consume_selection(&retry_token, &selection, 1_000, |_claims| {
        Err::<&'static str, HandleError>(HandleError(HandleCode::Invalid))
    });
    assert!(failed.is_err());
    rejects_code(
        || retry_store.consume_selection(&retry_token, &selection, 1_000, |_claims| Ok("workspace-retried")),
        HandleCode::Invalid,
    );
    let file_selection = HandleClaims { snapshot_id: None, kind: Some("file".to_owned()), ..claims() };
    let file_token = retry_store.issue(HandleKind::Selection, &file_selection, &IssueOptions::default()).unwrap();
    rejects_code(
        || retry_store.consume_selection(&file_token, &file_selection, 1_000, |_claims| Ok("bad")),
        HandleCode::Invalid,
    );
}

/// ts: selection transactions reject async callbacks before invocation and consume promise escape attempts
#[test]
fn selection_transactions_reject_async_callbacks_before_invocation_and_consume_promise_escape_attempts() {
    // A JS `Promise` has no Rust equivalent: `consume_selection`'s callback is a typed
    // `FnOnce(&HandleClaims) -> Result<T, HandleError>`, so an async callback is a type error
    // before it can be invoked, and a returned future cannot be mistaken for a workspace id.
    // What remains observable is the transaction: the token is consumed before the callback
    // runs, so neither a failed callback nor a retry can reuse it.
    let selection =
        HandleClaims { workspace_id: None, snapshot_id: None, kind: Some("directory".to_owned()), ..claims() };
    let store = store_at(1_000);
    let token = store.issue(HandleKind::Selection, &selection, &IssueOptions::default()).unwrap();
    let invoked = AtomicBool::new(false);
    assert_eq!(
        store.consume_selection(&token, &selection, 1_000, |_claims| {
            invoked.store(true, Ordering::SeqCst);
            Ok("workspace-sync")
        }),
        Ok("workspace-sync")
    );
    assert!(invoked.load(Ordering::SeqCst));
    rejects_code(
        || store.consume_selection(&token, &selection, 1_000, |_claims| Ok("must-not-retry")),
        HandleCode::Invalid,
    );

    let escaped_store = store_at(1_000);
    let escaped_token = escaped_store.issue(HandleKind::Selection, &selection, &IssueOptions::default()).unwrap();
    rejects_code(
        || {
            escaped_store.consume_selection(&escaped_token, &selection, 1_000, |_claims| {
                Err::<&'static str, HandleError>(HandleError(HandleCode::Invalid))
            })
        },
        HandleCode::Invalid,
    );
    rejects_code(
        || escaped_store.consume_selection(&escaped_token, &selection, 1_000, |_claims| Ok("must-not-retry")),
        HandleCode::Invalid,
    );
}

/// ts: opaque handle storage prunes consumed and expired entries and fails closed at capacity
#[test]
fn opaque_handle_storage_prunes_consumed_and_expired_entries_and_fails_closed_at_capacity() {
    let clock = ManualClock::new(1_000);
    let store = HandleStore::with_options(2, 2, clock.function(), Arc::new(aiden_remote_crypto::OsRandom));
    let first = store
        .issue(
            HandleKind::File,
            &HandleClaims { filesystem_inode: "inode-1".to_owned(), ..claims() },
            &IssueOptions::default(),
        )
        .unwrap();
    let second_claims = HandleClaims { filesystem_inode: "inode-2".to_owned(), ..claims() };
    let second = store.issue(HandleKind::File, &second_claims, &IssueOptions::default()).unwrap();
    rejects_code(
        || {
            store.issue(
                HandleKind::File,
                &HandleClaims { filesystem_inode: "inode-3".to_owned(), ..claims() },
                &IssueOptions::default(),
            )
        },
        HandleCode::Capacity,
    );

    store
        .resolve(
            &first,
            HandleKind::File,
            &HandleClaims { filesystem_inode: "inode-1".to_owned(), ..claims() },
            ResolveOptions { consume: true, now: Some(1_000), ..ResolveOptions::default() },
        )
        .unwrap();
    assert!(
        store
            .issue(
                HandleKind::File,
                &HandleClaims { filesystem_inode: "inode-3".to_owned(), ..claims() },
                &IssueOptions::default(),
            )
            .is_ok()
    );
    clock.set(2_000);
    rejects_code(
        || {
            store.resolve(
                &second,
                HandleKind::File,
                &second_claims,
                ResolveOptions { now: Some(2_000), ..ResolveOptions::default() },
            )
        },
        HandleCode::Expired,
    );
    assert!(
        store
            .issue(
                HandleKind::File,
                &HandleClaims { filesystem_inode: "inode-4".to_owned(), expires_at: 3_000, ..claims() },
                &IssueOptions::default(),
            )
            .is_ok()
    );
    assert!(store.stored_token_material().len() <= 2);
}

/// A filesystem whose root `realpath` blocks until released, so a failed candidate lookup can be
/// watched from outside (the TS test holds the root lookup the same way).
struct HeldRootFilesystem {
    held: bool,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
}

impl HandleFilesystem for HeldRootFilesystem {
    fn realpath(&self, path: &Path) -> Result<PathBuf, String> {
        if self.held && path == Path::new("/held-root") {
            let _ = self.release.lock().unwrap().recv_timeout(Duration::from_secs(5));
            return Ok(PathBuf::from("/held-root"));
        }
        Err("ENOENT: no such file or directory".to_owned())
    }

    fn stat(&self, _path: &Path) -> Result<FileStat, String> {
        Err("ENOENT: no such file or directory".to_owned())
    }
}

/// ts: failed identity inspection drains its other path lookup before releasing metadata admission
#[test]
fn failed_identity_inspection_drains_its_other_path_lookup_before_releasing_metadata_admission() {
    let (release, held) = mpsc::channel();
    let filesystem = HeldRootFilesystem { held: true, release: std::sync::Mutex::new(held) };
    let (result, outcome) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let inspection = inspect_filesystem_identity(&filesystem, "/held-root", "/held-root/missing");
            result.send(inspection.map(|_| ()).map_err(|error| error.0)).unwrap();
        });
        // The candidate lookup fails at once; the inspection must still be draining the root
        // lookup, so nothing can be settled yet.
        assert!(
            outcome.recv_timeout(Duration::from_millis(150)).is_err(),
            "failed candidate must not leave the root lookup detached"
        );
        release.send(()).unwrap();
        let settled = outcome.recv_timeout(Duration::from_secs(5)).unwrap();
        // The TS seam rethrows the OS error; the Rust seam answers `handle_invalid` for an
        // unreadable path (the mapping both callers use on the wire).
        assert_eq!(settled, Err(HandleCode::Invalid));
    });
}

/// ts: one device cannot take the whole handle store from other paired devices
#[test]
fn one_device_cannot_take_the_whole_handle_store_from_other_paired_devices() {
    let clock = ManualClock::new(1_000);
    let store = HandleStore::with_options(4, 2, clock.function(), Arc::new(aiden_remote_crypto::OsRandom));
    let phone =
        |inode: &str| HandleClaims { device_id: "phone".to_owned(), filesystem_inode: inode.to_owned(), ..claims() };
    store
        .issue(
            HandleKind::File,
            &phone("1"),
            &IssueOptions { listing: Some("phone:workspace".to_owned()), ..IssueOptions::default() },
        )
        .unwrap();
    store
        .issue(
            HandleKind::File,
            &phone("2"),
            &IssueOptions { listing: Some("phone:workspace".to_owned()), ..IssueOptions::default() },
        )
        .unwrap();
    rejects_code(|| store.issue(HandleKind::File, &phone("3"), &IssueOptions::default()), HandleCode::Capacity);

    let tablet = HandleClaims { device_id: "tablet".to_owned(), filesystem_inode: "t".to_owned(), ..claims() };
    store.issue(HandleKind::File, &tablet, &IssueOptions::default()).unwrap();
    store
        .issue(
            HandleKind::File,
            &HandleClaims { filesystem_inode: "t2".to_owned(), ..tablet.clone() },
            &IssueOptions::default(),
        )
        .unwrap();

    // Re-listing frees the phone's own superseded, never-opened handles.
    store.supersede_listing("phone:workspace");
    let fresh = store
        .issue(
            HandleKind::File,
            &phone("3"),
            &IssueOptions { listing: Some("phone:workspace".to_owned()), ..IssueOptions::default() },
        )
        .unwrap();
    assert_eq!(
        store
            .resolve(
                &fresh,
                HandleKind::File,
                &phone("3"),
                ResolveOptions { now: Some(1_000), ..ResolveOptions::default() }
            )
            .unwrap()
            .filesystem_inode,
        "3"
    );
}

/// ts: pressure reclamation prunes expired first, then superseded, then device-local lazy LRU while preserving protected and other-device handles
#[test]
fn pressure_reclamation_prunes_expired_first_then_superseded_then_device_local_lazy_lru() {
    let clock = ManualClock::new(1_000);
    let store = HandleStore::with_options(6, 5, clock.function(), Arc::new(aiden_remote_crypto::OsRandom));
    let dev1 = |inode: &str| HandleClaims {
        device_id: "device-1".to_owned(),
        filesystem_inode: inode.to_owned(),
        expires_at: 10_000,
        ..claims()
    };
    let dev2 = |inode: &str| HandleClaims {
        device_id: "device-2".to_owned(),
        filesystem_inode: inode.to_owned(),
        expires_at: 10_000,
        ..claims()
    };
    let lazy = |listing: &str, generation: &str| IssueOptions {
        listing: Some(listing.to_owned()),
        generation: Some(generation.to_owned()),
        lazy_page: true,
        protected_document: false,
    };

    let other_device_handle = store
        .issue(HandleKind::File, &dev2("other-1"), &lazy("lazy\u{0}device-2\u{0}ws\u{0}r\u{0}d", "other-gen-1"))
        .unwrap();
    let expiring_soon = store
        .issue(
            HandleKind::File,
            &HandleClaims { expires_at: 1_500, ..dev1("expiring") },
            &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d0", "gen-0"),
        )
        .unwrap();
    let superseded_unopened = store
        .issue(HandleKind::File, &dev1("sup-unopened"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d1", "gen-1"))
        .unwrap();
    let superseded_opened = store
        .issue(HandleKind::File, &dev1("sup-opened"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d1", "gen-1"))
        .unwrap();
    // Opening as a document protects `superseded_opened` even after its directory generation is superseded.
    store
        .resolve(
            &superseded_opened,
            HandleKind::File,
            &dev1("sup-opened"),
            ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
        )
        .unwrap();
    store.supersede_listing("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d1");

    let dir_older = store
        .issue(
            HandleKind::File,
            &HandleClaims { kind: Some("directory".to_owned()), ..dev1("dir-older") },
            &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}root", "gen-root"),
        )
        .unwrap();
    let dir_untouched = store
        .issue(
            HandleKind::File,
            &HandleClaims { kind: Some("directory".to_owned()), ..dev1("dir-untouched") },
            &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}root", "gen-root"),
        )
        .unwrap();
    // Navigating dir_older moves it ahead of dir_untouched in the LRU without making it immortal.
    store
        .resolve(
            &dir_older,
            HandleKind::File,
            &HandleClaims { kind: Some("directory".to_owned()), ..dev1("dir-older") },
            ResolveOptions { now: Some(1_000), navigation: true, ..ResolveOptions::default() },
        )
        .unwrap();

    // 1. Advance past expiring_soon (1,500): the expired entry is pruned BEFORE superseded_unopened.
    clock.set(1_600);
    let issued_after_expiry = store
        .issue(HandleKind::File, &dev1("after-expiry"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d2", "gen-2"))
        .unwrap();
    rejects_code(|| store.claims_for(&expiring_soon, HandleKind::File), HandleCode::Invalid);
    assert_eq!(store.claims_for(&superseded_unopened, HandleKind::File).unwrap().filesystem_inode, "sup-unopened");
    assert_eq!(store.claims_for(&issued_after_expiry, HandleKind::File).unwrap().filesystem_inode, "after-expiry");

    // 2. With no expired entries left, superseded_unopened is reclaimed BEFORE live lazy-page handles.
    let issued_after_superseded = store
        .issue(HandleKind::File, &dev1("after-superseded"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d2", "gen-2"))
        .unwrap();
    rejects_code(|| store.claims_for(&superseded_unopened, HandleKind::File), HandleCode::Invalid);
    assert_eq!(store.claims_for(&superseded_opened, HandleKind::File).unwrap().filesystem_inode, "sup-opened");
    assert_eq!(store.claims_for(&dir_untouched, HandleKind::File).unwrap().filesystem_inode, "dir-untouched");
    assert_eq!(store.claims_for(&dir_older, HandleKind::File).unwrap().filesystem_inode, "dir-older");
    assert_eq!(
        store.claims_for(&issued_after_superseded, HandleKind::File).unwrap().filesystem_inode,
        "after-superseded"
    );

    // 3. With no superseded entries left, the LRU lazy-page handle (dir_untouched) is reclaimed
    // BEFORE the recently navigated dir_older.
    let save_reserved = store
        .issue(
            HandleKind::File,
            &dev1("save-reserved"),
            &IssueOptions { protected_document: true, ..IssueOptions::default() },
        )
        .unwrap();
    rejects_code(|| store.claims_for(&dir_untouched, HandleKind::File), HandleCode::Invalid);
    assert_eq!(store.claims_for(&dir_older, HandleKind::File).unwrap().filesystem_inode, "dir-older");
    assert_eq!(store.claims_for(&superseded_opened, HandleKind::File).unwrap().filesystem_inode, "sup-opened");
    assert_eq!(store.claims_for(&save_reserved, HandleKind::File).unwrap().filesystem_inode, "save-reserved");

    // 4. Continued pressure CAN still reclaim dir_older (navigation did not make it immortal),
    // while preserving device-2.
    store.issue(HandleKind::File, &dev1("next-1"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}d3", "gen-3")).unwrap();
    rejects_code(|| store.claims_for(&dir_older, HandleKind::File), HandleCode::Invalid);
    assert_eq!(store.claims_for(&other_device_handle, HandleKind::File).unwrap().filesystem_inode, "other-1");
    assert!(store.stored_token_material().len() <= 6);
}

/// ts: retireGeneration retires only the targeted generation and batch assembly protects in-flight handles and rolls back failures
#[test]
fn retire_generation_retires_only_the_targeted_generation_and_batch_assembly_protects_in_flight_handles_and_rolls_back_failures()
 {
    let clock = ManualClock::new(1_000);
    let store = HandleStore::with_options(4, 4, clock.function(), Arc::new(aiden_remote_crypto::OsRandom));
    let store = Arc::new(store);
    let c = |inode: &str| HandleClaims {
        device_id: "device-1".to_owned(),
        filesystem_inode: inode.to_owned(),
        expires_at: 10_000,
        ..claims()
    };
    let lazy = |listing: &str, generation: &str| IssueOptions {
        listing: Some(listing.to_owned()),
        generation: Some(generation.to_owned()),
        lazy_page: true,
        protected_document: false,
    };
    let scope = "lazy\u{0}device-1\u{0}ws\u{0}r\u{0}dir";
    let gen1_open = store.issue(HandleKind::File, &c("g1-open"), &lazy(scope, "gen-1")).unwrap();
    let gen1_idle = store.issue(HandleKind::File, &c("g1-idle"), &lazy(scope, "gen-1")).unwrap();
    store
        .resolve(
            &gen1_open,
            HandleKind::File,
            &c("g1-open"),
            ResolveOptions { now: Some(1_000), ..ResolveOptions::default() },
        )
        .unwrap();

    // Start gen-2 on the same scope, then retire gen-1 explicitly: gen-2 stays active and
    // gen1_open stays protected.
    store.supersede_listing(scope);
    let gen2_live = store.issue(HandleKind::File, &c("g2-live"), &lazy(scope, "gen-2")).unwrap();
    store.retire_generation("gen-1");
    let sibling =
        store.issue(HandleKind::File, &c("sib-1"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}sib", "gen-sib")).unwrap();

    // Four handles: gen1_open (protected), gen1_idle (superseded), gen2_live (live), sibling
    // (live). Pinning gen2_live and assembling a 3-handle batch can reclaim gen1_idle and
    // sibling, but not gen1_open, the pinned gen2_live, or earlier handles of the batch itself,
    // so the third batch handle hits capacity and the batch rolls back.
    let unpin_gen2 = store.pin(Some(&gen2_live));
    let mut failed_batch = store.begin_batch(vec![Some(gen2_live.clone())]);
    let (b1, b2);
    {
        b1 = failed_batch
            .issue(HandleKind::File, &c("batch-1"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}b", "gen-b"))
            .unwrap();
        b2 = failed_batch
            .issue(HandleKind::File, &c("batch-2"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}b", "gen-b"))
            .unwrap();
        rejects_code(
            || {
                failed_batch.issue(
                    HandleKind::Cursor,
                    &HandleClaims { kind: None, cursor_offset: Some(200), ..c("batch-cur") },
                    &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}b", "gen-b"),
                )
            },
            HandleCode::Capacity,
        );
    }
    failed_batch.dispose();
    unpin_gen2.release();
    // Rollback discarded b1 and b2 (after reclaiming gen1_idle and sibling), while gen1_open and
    // gen2_live survived intact.
    rejects_code(|| store.claims_for(&gen1_idle, HandleKind::File), HandleCode::Invalid);
    rejects_code(|| store.claims_for(&sibling, HandleKind::File), HandleCode::Invalid);
    rejects_code(|| store.claims_for(&b1, HandleKind::File), HandleCode::Invalid);
    rejects_code(|| store.claims_for(&b2, HandleKind::File), HandleCode::Invalid);
    assert_eq!(store.claims_for(&gen1_open, HandleKind::File).unwrap().filesystem_inode, "g1-open");
    assert_eq!(store.claims_for(&gen2_live, HandleKind::File).unwrap().filesystem_inode, "g2-live");

    // A 2-handle batch (1 file + 1 outgoing cursor) fits the 2 free slots and keeps both alive
    // through commit.
    let mut ok_batch = store.begin_batch(vec![Some(gen2_live.clone())]);
    let (ok_file, ok_cursor) = {
        let ok_file = ok_batch
            .issue(HandleKind::File, &c("ok-file"), &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}ok", "gen-ok"))
            .unwrap();
        let ok_cursor = ok_batch
            .issue(
                HandleKind::Cursor,
                &HandleClaims { kind: None, cursor_offset: Some(200), ..c("ok-cur") },
                &lazy("lazy\u{0}device-1\u{0}ws\u{0}r\u{0}ok", "gen-ok"),
            )
            .unwrap();
        ok_batch.commit();
        (ok_file, ok_cursor)
    };
    ok_batch.dispose();
    assert_eq!(store.claims_for(&ok_file, HandleKind::File).unwrap().filesystem_inode, "ok-file");
    assert_eq!(store.claims_for(&ok_cursor, HandleKind::Cursor).unwrap().cursor_offset, Some(200));
}
