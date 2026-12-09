//! port-of: main/services/managed-worktree-remover.test.ts
//!
//! The TS wrapper spawns a helper binary; these tests run it against a fake `/bin/sh` helper. The
//! Rust wrapper calls the in-process helper (`remover::native`) directly, so the ported cases run
//! against the real helper. Where the fake helper's side effects were the evidence, the real
//! helper's are asserted instead: the fake wrote `finalized` when the wrapper called
//! `finalize-manifest`; the real finalizer deletes the manifest sidecar, so "manifest absent" is
//! the same observation. The fake's `abort-received` marker is the restored quarantine.
//!
//! Not ported (their subject is the spawn protocol, which the in-process port does not have):
//! - "managed worktree remover rejects test controls for a non-test helper": there is no helper
//!   binary or `pauseAfterScanPath` option to reject.
//! - "managed worktree manifest finalizer uses exact argv, environment, and failure mapping": no
//!   argv or environment is built; the native exit-code mapping is covered by
//!   `worktree_remover.rs` and the finalizer cases below.
//! - "managed worktree manifest finalizer rejects malformed native output",
//!   "managed worktree remover rejects a malformed ready handshake" and
//!   "managed worktree remover rejects a successful helper without a ready handshake": need a
//!   substitute helper that misbehaves; the in-process helper's output is typed.

use std::cell::RefCell;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use aiden_worktrees::remover::{
    ManagedWorktreeDirectoryIdentity, ManagedWorktreeRemovalFailure, ManagedWorktreeRemoveDirectoryError,
    finalize_managed_worktree_removal_manifest, finalize_managed_worktree_removal_manifest_with_helper,
    managed_worktree_removal_manifest_present, remove_managed_worktree_directory_with,
    remove_managed_worktree_directory_with_helper,
};
use aiden_worktrees::remover_process::{ExternalHelper, ManagedWorktreeRemoverTestControls, remover_environment};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    identity: ManagedWorktreeDirectoryIdentity,
    authorization_path: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::Builder::new().prefix("aiden-remover-wrapper-").tempdir().unwrap();
    let parent = std::fs::canonicalize(dir.path()).unwrap();
    let target = parent.join(".aiden-removing-owned-token");
    let authorization_path = parent.join(".aiden-authorizing-owned-token");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("owned"), "owned\n").unwrap();
    let stat = std::fs::symlink_metadata(&target).unwrap();
    Fixture {
        _dir: dir,
        identity: ManagedWorktreeDirectoryIdentity {
            path: target,
            device: i64::try_from(stat.dev()).unwrap(),
            inode: i64::try_from(stat.ino()).unwrap(),
            authorized_manifest_digest: None,
        },
        authorization_path,
    }
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn write_private(path: &Path, content: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).unwrap();
    file.write_all(content.as_bytes()).unwrap();
}

type Removal<E> = Result<(), ManagedWorktreeRemoveDirectoryError<E>>;

fn remove_with<E>(
    identity: &ManagedWorktreeDirectoryIdentity,
    mut authorize: impl FnMut(&Path, &str) -> Result<(), E>,
) -> Removal<E> {
    remove_managed_worktree_directory_with(identity, Some(&mut authorize))
}

/// ts: managed worktree remover authorizes the exact scanned quarantine before continuing
#[test]
fn managed_worktree_remover_authorizes_the_exact_scanned_quarantine_before_continuing() {
    let value = fixture();
    let seen = RefCell::new(Vec::<PathBuf>::new());

    remove_with::<String>(&value.identity, |scanned_path, _digest| {
        seen.borrow_mut().push(scanned_path.to_path_buf());
        Ok(())
    })
    .unwrap();

    assert_eq!(seen.into_inner(), vec![value.authorization_path.clone()]);
    // The fake helper's `finalized` marker: the wrapper finalized the manifest sidecar.
    assert!(!managed_worktree_removal_manifest_present(&value.identity.path).unwrap());
    assert!(!exists(&value.identity.path));
    assert!(!exists(&value.authorization_path));
}

/// ts: managed worktree remover preserves an authorization rejection
#[test]
fn managed_worktree_remover_preserves_an_authorization_rejection() {
    #[derive(Debug, PartialEq, Eq)]
    struct Rejection(&'static str);
    let value = fixture();

    let error = remove_with(&value.identity, |_path, _digest| Err(Rejection("late ignored data"))).unwrap_err();
    assert!(matches!(error, ManagedWorktreeRemoveDirectoryError::Authorization(Rejection("late ignored data"))));
    assert!(std::fs::symlink_metadata(&value.identity.path).unwrap().is_dir());
    assert!(!exists(&value.authorization_path));
    // The fake helper's `abort-received`: the abort restored the quarantine's contents untouched.
    assert_eq!(std::fs::read_to_string(value.identity.path.join("owned")).unwrap(), "owned\n");
}

/// ts: managed worktree remover resumes only the journal-authorized manifest digest
///
/// The fake helper reported a fixed digest; the real one reports the scanned tree's digest, which
/// the first (rejected) attempt records the way the deletion journal does.
#[test]
fn managed_worktree_remover_resumes_only_the_journal_authorized_manifest_digest() {
    let value = fixture();
    let journal = RefCell::new(String::new());
    assert!(
        remove_with(&value.identity, |_path, digest| {
            *journal.borrow_mut() = digest.to_owned();
            Err("stop")
        })
        .is_err()
    );
    let seen = RefCell::new(Vec::<PathBuf>::new());
    let resume = ManagedWorktreeDirectoryIdentity {
        authorized_manifest_digest: Some(journal.into_inner()),
        ..value.identity.clone()
    };

    remove_with::<String>(&resume, |scanned_path, _digest| {
        seen.borrow_mut().push(scanned_path.to_path_buf());
        Ok(())
    })
    .unwrap();

    assert_eq!(seen.into_inner(), Vec::<PathBuf>::new());
    assert!(!exists(&value.identity.path));
    assert!(!exists(&value.authorization_path));
}

/// ts: managed worktree manifest inspection treats any exact sidecar object as untrusted presence
#[test]
fn managed_worktree_manifest_inspection_treats_any_exact_sidecar_object_as_untrusted_presence() {
    let value = fixture();
    let manifest_path = value.identity.path.parent().unwrap().join(".aiden-removal-manifest-owned-token");

    assert!(!managed_worktree_removal_manifest_present(&value.identity.path).unwrap());
    symlink("attacker-selected-target", &manifest_path).unwrap();
    assert!(managed_worktree_removal_manifest_present(&value.identity.path).unwrap());
    assert_eq!(std::fs::read_link(&manifest_path).unwrap(), PathBuf::from("attacker-selected-target"));
}

/// ts: managed worktree manifest finalization resumes every verified capture phase
#[test]
fn managed_worktree_manifest_finalization_resumes_every_verified_capture_phase() {
    for suffix in ["", ".finalizing", ".deleting"] {
        let value = fixture();
        let contents = format!("authorized manifest {}\n", if suffix.is_empty() { "reserved" } else { suffix });
        let manifest_path =
            value.identity.path.parent().unwrap().join(format!(".aiden-removal-manifest-owned-token{suffix}"));
        write_private(&manifest_path, &contents);
        let digest = sha256(contents.as_bytes());

        finalize_managed_worktree_removal_manifest(&value.identity.path, &digest).unwrap();

        assert!(!exists(&manifest_path), "{suffix:?}");
        assert!(!managed_worktree_removal_manifest_present(&value.identity.path).unwrap());
    }
}

/// ts: managed worktree manifest finalization preserves conflicting capture phases
#[test]
fn managed_worktree_manifest_finalization_preserves_conflicting_capture_phases() {
    let value = fixture();
    let parent = value.identity.path.parent().unwrap();
    let reserved = parent.join(".aiden-removal-manifest-owned-token");
    let captured = parent.join(".aiden-removal-manifest-owned-token.finalizing");
    let contents = "same authorized bytes\n";
    let digest = sha256(contents.as_bytes());
    write_private(&reserved, contents);
    write_private(&captured, contents);

    let error = finalize_managed_worktree_removal_manifest(&value.identity.path, &digest).unwrap_err();
    assert_eq!(error.failure, ManagedWorktreeRemovalFailure::MutationDetected);
    assert_eq!(std::fs::read_to_string(&reserved).unwrap(), contents);
    assert_eq!(std::fs::read_to_string(&captured).unwrap(), contents);
}

/// The fixture's fake `/bin/sh` helper: it renames the quarantine, reports its digest, and acts on
/// the parent's answer (TS `fixture()`'s script).
fn write_script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn fake_remover(parent: &Path, digest: &str) -> PathBuf {
    let binary = parent.join("fake-remover");
    write_script(
        &binary,
        &format!(
            "#!/bin/sh
if [ \"$1\" = \"finalize-manifest\" ]; then
  [ \"$7\" = \"{digest}\" ] || exit 22
  : > \"$3/finalized\"
  exit 0
fi
mv \"$3/.aiden-removing-owned-token\" \"$3/.aiden-authorizing-owned-token\"
printf 'ready:%s:%s\\n' \".aiden-authorizing-owned-token\" \"{digest}\"
IFS= read -r authorization
case \"$authorization\" in
  continue|resume:*)
    rm -rf \"$3/.aiden-authorizing-owned-token\"
    exit 0
    ;;
  abort)
    mv \"$3/.aiden-authorizing-owned-token\" \"$3/.aiden-removing-owned-token\"
    : > \"$3/abort-received\"
    exit 23
    ;;
  *)
    printf 'io_failed\\n' >&2
    exit 22
    ;;
esac
"
        ),
    );
    binary
}

/// ts: managed worktree remover rejects test controls for a non-test helper
#[test]
fn managed_worktree_remover_rejects_test_controls_for_a_non_test_helper() {
    let value = fixture();
    let parent = value.identity.path.parent().unwrap();
    let controls = ManagedWorktreeRemoverTestControls {
        pause_after_scan_path: Some(parent.join("pause")),
        ..ManagedWorktreeRemoverTestControls::default()
    };

    let error = remover_environment(&parent.join("fake-remover"), Some(&controls)).unwrap_err();
    assert_eq!(error.failure, ManagedWorktreeRemovalFailure::InvalidInput);
    assert!(std::fs::symlink_metadata(&value.identity.path).unwrap().is_dir());
    // Only the test helper may be paused, and then the environment carries the pause.
    let environment = remover_environment(&parent.join("aiden-worktree-remover-test"), Some(&controls)).unwrap();
    assert_eq!(
        environment.get("AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN").map(String::as_str),
        Some(parent.join("pause").to_string_lossy().as_ref())
    );
}

/// ts: managed worktree manifest finalizer uses exact argv, environment, and failure mapping
#[test]
fn managed_worktree_manifest_finalizer_uses_exact_argv_environment_and_failure_mapping() {
    let value = fixture();
    let digest = "c".repeat(64);
    let parent = value.identity.path.parent().unwrap().to_path_buf();
    for (failure, exit_code) in [("mutation_detected", 21), ("io_failed", 22), ("invalid_input", 64)] {
        let binary = parent.join(format!("fake-finalizer-{failure}"));
        write_script(
            &binary,
            &format!(
                "#!/bin/sh
if [ \"$1\" != \"finalize-manifest\" ] || [ \"$2\" != \"--parent\" ] || [ \"$3\" != \"{parent}\" ] || [ \"$4\" != \"--token\" ] || [ \"$5\" != \"owned-token\" ] || [ \"$6\" != \"--digest\" ] || [ \"$7\" != \"{digest}\" ]; then
  printf 'invalid_input\\n' >&2
  exit 64
fi
if [ \"$PATH\" != \"/usr/bin:/bin:/usr/sbin:/sbin\" ] || [ \"$LANG\" != \"C\" ] || [ \"$LC_ALL\" != \"C\" ]; then
  printf 'io_failed\\n' >&2
  exit 22
fi
printf '{failure}\\n' >&2
exit {exit_code}
",
                parent = parent.display()
            ),
        );

        let mut helper = ExternalHelper::new(&binary).unwrap();
        let error = finalize_managed_worktree_removal_manifest_with_helper(&value.identity.path, &digest, &mut helper)
            .unwrap_err();
        assert_eq!(error.failure.as_str(), failure);
    }
}

/// ts: managed worktree manifest finalizer rejects malformed native output
#[test]
fn managed_worktree_manifest_finalizer_rejects_malformed_native_output() {
    let value = fixture();
    let binary = value.identity.path.parent().unwrap().join("fake-finalizer-malformed");
    write_script(&binary, "#!/bin/sh\nprintf 'unexpected output\\n'\nexit 0\n");

    let mut helper = ExternalHelper::new(&binary).unwrap();
    let error =
        finalize_managed_worktree_removal_manifest_with_helper(&value.identity.path, &"d".repeat(64), &mut helper)
            .unwrap_err();
    assert_eq!(error.failure, ManagedWorktreeRemovalFailure::IoFailed);
}

/// ts: managed worktree remover rejects a malformed ready handshake
#[test]
fn managed_worktree_remover_rejects_a_malformed_ready_handshake() {
    let value = fixture();
    let binary = value.identity.path.parent().unwrap().join("fake-remover");
    write_script(
        &binary,
        &format!("#!/bin/sh\nprintf 'ready:.aiden-removing-owned-token:{}\\n'\nIFS= read -r ignored\n", "a".repeat(64)),
    );

    let mut helper = ExternalHelper::new(&binary).unwrap();
    let error =
        remove_managed_worktree_directory_with_helper::<String>(&value.identity, None, &mut helper).unwrap_err();
    assert!(
        matches!(error, ManagedWorktreeRemoveDirectoryError::Remover(error) if error.failure == ManagedWorktreeRemovalFailure::IoFailed)
    );
}

/// ts: managed worktree remover rejects a successful helper without a ready handshake
#[test]
fn managed_worktree_remover_rejects_a_successful_helper_without_a_ready_handshake() {
    let value = fixture();
    let binary = value.identity.path.parent().unwrap().join("fake-remover");
    write_script(&binary, "#!/bin/sh\nexit 0\n");

    let mut helper = ExternalHelper::new(&binary).unwrap();
    let error =
        remove_managed_worktree_directory_with_helper::<String>(&value.identity, None, &mut helper).unwrap_err();
    assert!(
        matches!(error, ManagedWorktreeRemoveDirectoryError::Remover(error) if error.failure == ManagedWorktreeRemovalFailure::IoFailed)
    );
}

/// The whole wrapper protocol over the external helper: ready handshake, authorization, delete,
/// manifest finalization (TS's first three cases' subject, here with the packaged binary).
#[test]
fn managed_worktree_remover_drives_the_external_helper_through_authorization_and_finalization() {
    let value = fixture();
    let parent = value.identity.path.parent().unwrap().to_path_buf();
    let binary = fake_remover(&parent, &"a".repeat(64));
    let mut helper = ExternalHelper::new(&binary).unwrap();

    remove_managed_worktree_directory_with_helper::<String>(&value.identity, None, &mut helper).unwrap();
    assert!(!exists(&value.identity.path));
    assert!(!exists(&value.authorization_path));
    assert!(parent.join("finalized").exists());

    // The journal's authorization records the scanned digest and the helper resumes it.
    let second = fixture();
    let parent = second.identity.path.parent().unwrap().to_path_buf();
    let digest = "a".repeat(64);
    let binary = fake_remover(&parent, &digest);
    let mut helper = ExternalHelper::new(&binary).unwrap();
    let seen = RefCell::new(Vec::<PathBuf>::new());
    let mut authorize = |scanned: &Path, scanned_digest: &str| {
        seen.borrow_mut().push(scanned.to_path_buf());
        assert_eq!(scanned_digest, digest);
        Ok::<(), String>(())
    };
    remove_managed_worktree_directory_with_helper(&second.identity, Some(&mut authorize), &mut helper).unwrap();
    assert_eq!(seen.into_inner(), vec![second.authorization_path.clone()]);
    assert!(!exists(&second.identity.path));
}
