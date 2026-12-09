//! port-of: scripts/worktree-remover.test.mjs
//!
//! The native helper is `aiden_worktrees::remover::native` in process: `remove` / `finalize_manifest`
//! / `audit_session` return the helper's `{ code, stdout, stderr }` (stderr compared trimmed, as the
//! script does). The `AIDEN_REMOVER_TEST_PAUSE_*` marker/`.continue` barrier is
//! `native::with_pauses`: the hook runs at the same pause and returns `Continue` once the test's
//! swap is done, or `Kill` where the script SIGKILLs the helper (`{ code: null, stderr: "" }`). The
//! stdin handshake is the `respond(isolated, digest)` closure, which checks the `ready:` line the
//! script matches.
//!
//! "production remover ignores test-only pause controls" and "production manifest finalizer
//! ignores test-only pause controls": the production helper the apps install is in process
//! (`InProcessHelper` → `native::remove` / `native::finalize_manifest` with no `with_pauses`
//! hook), so the script's `productionBinary` run is this test binary re-executed as a child
//! process whose environment carries every `AIDEN_REMOVER_TEST_*` control the script sets; the
//! child runs the production entry point and the parent asserts the outcome, that no marker was
//! created and that the target is gone.
//!
//! Not ported: "main test lifecycle builds the native worktree remover before GitService tests"
//! asserts the npm `pretest:serial` script and the CI registry plan (`naCategory: build-tooling`).

use std::cell::Cell;
use std::ffi::OsStr;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use aiden_worktrees::remover::native::{self, NativeResult, PauseAction, with_pauses};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

struct Fixture {
    _dir: Option<TempDir>,
    root: PathBuf,
    target: PathBuf,
    authorization_target: PathBuf,
    device: String,
    inode: String,
}

fn fixture(name: &str) -> Fixture {
    let dir = tempfile::Builder::new().prefix("aiden-remover-test-").tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir(root.join(format!(".aiden-removing-{name}"))).unwrap();
    Fixture { _dir: Some(dir), ..fixture_at(root, name) }
}

/// The fixture `name` whose target already exists under `root` (a child process's view of its
/// parent's fixture; the parent owns the temporary directory).
fn fixture_at(root: PathBuf, name: &str) -> Fixture {
    let target = root.join(format!(".aiden-removing-{name}"));
    let authorization_target = root.join(format!(".aiden-authorizing-{name}"));
    let identity = std::fs::symlink_metadata(&target).unwrap();
    Fixture {
        _dir: None,
        root,
        target,
        authorization_target,
        device: identity.dev().to_string(),
        inode: identity.ino().to_string(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    code: Option<i32>,
    stderr: String,
}

fn outcome(code: Option<i32>, stderr: &str) -> Outcome {
    Outcome { code, stderr: stderr.to_owned() }
}

fn trimmed(result: &NativeResult) -> Outcome {
    outcome(result.code, result.stderr.trim())
}

/// `runRemover(value, environment, binary, handshake)`: `target` is the name passed to `--name`
/// (the script swaps in `authorizationTarget` for the resume runs) and `handshake` is
/// `"continue\n"`, `"abort\n"`, a malformed line, or `"resume"`.
fn run_remover_named(value: &Fixture, target: &Path, device: &str, inode: &str, handshake: &str) -> Outcome {
    let expected_ready = value.authorization_target.file_name().unwrap().to_string_lossy().into_owned();
    let mode = if handshake == "resume" { "resume" } else { "fresh" };
    let result =
        native::remove(value.root.as_os_str(), target.file_name().unwrap(), device, inode, mode, |isolated, digest| {
            assert_eq!(isolated, expected_ready);
            assert!(digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
            if handshake == "resume" { format!("resume:{digest}\n") } else { handshake.to_owned() }
        });
    trimmed(&result)
}

fn run_remover(value: &Fixture) -> Outcome {
    run_remover_named(value, &value.target, &value.device, &value.inode, "continue\n")
}

fn resume_at(value: &Fixture, target: &Path) -> Outcome {
    run_remover_named(value, target, &value.device, &value.inode, "resume")
}

/// Runs `run` with a hook that fires once at `pause` (and `entry`, when given).
fn pausing<R>(
    pause: &'static str,
    entry: Option<&'static str>,
    mut at: impl FnMut() -> PauseAction + 'static,
    run: impl FnOnce() -> R,
) -> (R, bool) {
    let fired = Rc::new(Cell::new(false));
    let seen = fired.clone();
    let result = with_pauses(
        move |name, name_entry| {
            if seen.get() || name != pause || entry.is_some_and(|entry| entry != name_entry) {
                return PauseAction::Continue;
            }
            seen.set(true);
            at()
        },
        run,
    );
    (result, fired.get())
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn prefixed(directory: &Path, prefix: &str) -> Vec<String> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect()
}

/// ts: native session audit sees a surviving member and clears after exit
#[test]
fn native_session_audit_sees_a_surviving_member_and_clears_after_exit() {
    // `spawn(..., { detached: true })` makes the child a session leader; perl's `setsid` does the
    // same without `unsafe` `pre_exec`.
    let mut child = std::process::Command::new("/usr/bin/perl")
        .args(["-e", "use POSIX; POSIX::setsid() or die; exec '/bin/sleep', '10'"])
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(pid > 0);
    // The member is a session leader once `setsid` has run; poll the audit until it sees it.
    let mut active = String::new();
    for _ in 0..500 {
        active = native::audit_session(&pid.to_string()).stdout;
        if active == "active\n" {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(active, "active\n");
    child.kill().unwrap();
    child.wait().unwrap();
    let empty = native::audit_session(&pid.to_string());
    assert_eq!(empty.stdout, "empty\n");
}

/// ts: Linux session audit refuses a hidden process inventory instead of reporting empty
#[cfg(target_os = "linux")]
#[test]
fn linux_session_audit_refuses_a_hidden_process_inventory_instead_of_reporting_empty() {
    let absent_session = "2147483647";
    let root = tempfile::Builder::new().prefix("aiden-proc-audit-").tempdir().unwrap();
    let mounts = root.path().join("mounts");
    let mut hidden_or_incomplete: Vec<String> = ["2", "invisible", "1", "ptraceable"]
        .iter()
        .map(|hidepid| format!("proc /proc proc rw,relatime,hidepid={hidepid} 0 0\n"))
        .collect();
    hidden_or_incomplete.extend(
        [
            "tmpfs /proc tmpfs rw 0 0\n",
            "proc /other proc rw 0 0\n",
            "proc /proc proc rw,pidns=/proc/1/ns/pid 0 0\n",
            "proc /proc proc rw 0\n",
        ]
        .map(str::to_owned),
    );
    for fixture in hidden_or_incomplete {
        std::fs::write(&mounts, &fixture).unwrap();
        let result = native::audit_session_with_mounts(absent_session, Some(&mounts));
        assert_eq!((result.code, result.stdout.as_str()), (Some(22), ""), "{fixture}");
    }
    let mut member = std::process::Command::new("/usr/bin/perl")
        .args(["-e", "use POSIX; POSIX::setsid() or die; exec '/bin/sleep', '10'"])
        .spawn()
        .unwrap();
    assert!(member.id() > 0);
    std::fs::write(&mounts, "proc /proc proc rw,relatime,hidepid=2 0 0\n").unwrap();
    let result = native::audit_session_with_mounts(&member.id().to_string(), Some(&mounts));
    assert_eq!((result.code, result.stdout.as_str()), (Some(22), ""));
    member.kill().unwrap();
    member.wait().unwrap();
    for fixture in [
        "proc /proc proc rw,relatime,hidepid=off 0 0\n",
        "proc /proc proc rw,relatime,hidepid=0 0 0\n",
        "proc /proc proc rw,relatime 0 0\n",
    ] {
        std::fs::write(&mounts, fixture).unwrap();
        let complete = native::audit_session_with_mounts(absent_session, Some(&mounts));
        assert_eq!(complete.stdout, "empty\n");
    }
    std::fs::write(&mounts, "proc /proc proc rw,relatime,hidepid=2 0 0\n").unwrap();
    // "production ignores fixture controls": without the override the real /proc is audited.
    let production = native::audit_session(absent_session);
    assert_eq!(production.stdout, "empty\n", "production ignores fixture controls");
}

/// ts: descriptor remover deletes nested owned entries without following symlinks
#[test]
fn descriptor_remover_deletes_nested_owned_entries_without_following_symlinks() {
    let value = fixture("owned");
    let outside = value.root.join("outside");
    std::fs::create_dir(value.target.join("nested")).unwrap();
    std::fs::write(value.target.join("nested/file"), "owned\n").unwrap();
    std::fs::write(&outside, "must survive\n").unwrap();
    symlink(&outside, value.target.join("outside-link")).unwrap();

    assert_eq!(run_remover(&value), outcome(Some(0), ""));
    assert!(!exists(&value.target));
    assert!(std::fs::symlink_metadata(&outside).unwrap().is_file());
}

/// ts: descriptor remover preserves a file created after its stable scan
#[test]
fn descriptor_remover_preserves_a_file_created_after_its_stable_scan() {
    let value = fixture("late-file");
    std::fs::write(value.target.join("original"), "owned\n").unwrap();
    let authorization_target = value.authorization_target.clone();
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN",
        None,
        move || {
            std::fs::write(authorization_target.join("late-user-file"), "must survive\n").unwrap();
            PauseAction::Continue
        },
        || run_remover(&value),
    );
    assert!(fired);
    assert_eq!(result, outcome(Some(21), "mutation_detected"));
    assert!(std::fs::symlink_metadata(&value.target).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(value.target.join("late-user-file")).unwrap().is_file());
}

/// ts: descriptor remover preserves a nested file created after its full-tree scan
#[test]
fn descriptor_remover_preserves_a_nested_file_created_after_its_full_tree_scan() {
    let value = fixture("late-nested-file");
    let nested = value.target.join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("original"), "owned\n").unwrap();
    let authorization_target = value.authorization_target.clone();
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN",
        None,
        move || {
            std::fs::write(authorization_target.join("nested/late-user-file"), "must survive\n").unwrap();
            PauseAction::Continue
        },
        || run_remover(&value),
    );
    assert!(fired);
    assert_eq!(result, outcome(Some(21), "mutation_detected"));
    assert!(std::fs::symlink_metadata(&value.target).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(value.target.join("nested/late-user-file")).unwrap().is_file());
}

/// ts: entry isolation preserves replacements at the exact removal boundary
///
/// The script's per-kind `t.test` subtests (`file`, `symlink`, `directory`) run in this loop.
#[test]
fn entry_isolation_preserves_replacements_at_the_exact_removal_boundary() {
    for kind in ["file", "symlink", "directory"] {
        let value = fixture(&format!("entry-swap-{kind}"));
        let original_victim = value.target.join("victim");
        let original_link_target = value.root.join("original-link-target");
        let replacement_link_target = value.root.join("replacement-link-target");
        match kind {
            "file" => std::fs::write(&original_victim, "owned original\n").unwrap(),
            "symlink" => {
                std::fs::write(&original_link_target, "original target\n").unwrap();
                std::fs::write(&replacement_link_target, "replacement target\n").unwrap();
                symlink(&original_link_target, &original_victim).unwrap();
            }
            _ => {
                std::fs::create_dir(&original_victim).unwrap();
                std::fs::write(original_victim.join("owned"), "owned original\n").unwrap();
            }
        }

        let victim = value.authorization_target.join("victim");
        let moved = value.authorization_target.join(format!("moved-{kind}"));
        let hook_replacement = replacement_link_target.clone();
        let (result, fired) = pausing(
            "AIDEN_REMOVER_TEST_PAUSE_BEFORE_ENTRY_ISOLATION",
            None,
            move || {
                std::fs::rename(&victim, &moved).unwrap();
                match kind {
                    "file" => std::fs::write(&victim, "unrelated replacement\n").unwrap(),
                    "symlink" => symlink(&hook_replacement, &victim).unwrap(),
                    _ => {
                        std::fs::create_dir(&victim).unwrap();
                        std::fs::write(victim.join("replacement"), "unrelated replacement\n").unwrap();
                    }
                }
                PauseAction::Continue
            },
            || run_remover(&value),
        );
        assert!(fired, "{kind}");
        assert_eq!(result, outcome(Some(21), "mutation_detected"), "{kind}");
        let restored_victim = value.target.join("victim");
        let restored_moved = value.target.join(format!("moved-{kind}"));
        match kind {
            "file" => {
                assert_eq!(read(&restored_moved), "owned original\n");
                assert_eq!(read(&restored_victim), "unrelated replacement\n");
            }
            "symlink" => {
                assert_eq!(std::fs::read_link(&restored_moved).unwrap(), original_link_target);
                assert_eq!(std::fs::read_link(&restored_victim).unwrap(), replacement_link_target);
            }
            _ => {
                assert_eq!(read(&restored_moved.join("owned")), "owned original\n");
                assert_eq!(read(&restored_victim.join("replacement")), "unrelated replacement\n");
            }
        }
        assert_eq!(prefixed(&value.target, ".aiden-isolated-"), Vec::<String>::new(), "{kind}");
    }
}

/// ts: descriptor remover never traverses a replacement swapped in before root isolation
#[test]
fn descriptor_remover_never_traverses_a_replacement_swapped_in_before_root_isolation() {
    let value = fixture("root-swap");
    std::fs::write(value.target.join("owned"), "owned\n").unwrap();
    let moved = value.root.join("moved-owned");
    let sentinel = value.target.join("replacement-sentinel");
    let (target, hook_moved, hook_sentinel) = (value.target.clone(), moved.clone(), sentinel.clone());
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_BEFORE_ROOT",
        None,
        move || {
            std::fs::rename(&target, &hook_moved).unwrap();
            std::fs::create_dir(&target).unwrap();
            std::fs::write(&hook_sentinel, "must survive\n").unwrap();
            PauseAction::Continue
        },
        || run_remover(&value),
    );
    assert!(fired);
    assert_eq!(result, outcome(Some(20), "identity_changed"));
    assert!(std::fs::symlink_metadata(&moved).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(&sentinel).unwrap().is_file());
}

/// ts: descriptor remover authorizes its isolated root and preserves a replacement at the original path
#[test]
fn descriptor_remover_authorizes_its_isolated_root_and_preserves_a_replacement_at_the_original_path() {
    let value = fixture("root-authorization-swap");
    std::fs::write(value.target.join("owned"), "owned\n").unwrap();
    let sentinel = value.target.join("replacement-sentinel");
    let (target, hook_sentinel) = (value.target.clone(), sentinel.clone());
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN",
        None,
        move || {
            std::fs::create_dir(&target).unwrap();
            std::fs::write(&hook_sentinel, "must survive\n").unwrap();
            PauseAction::Continue
        },
        || run_remover(&value),
    );
    assert!(fired);
    assert_eq!(result, outcome(Some(20), "identity_changed"));
    assert!(std::fs::symlink_metadata(&value.target).unwrap().is_dir());
    assert_eq!(read(&sentinel), "must survive\n");
    assert!(!exists(&value.authorization_target));
}

/// ts: descriptor remover restores its quarantine when authorization aborts
#[test]
fn descriptor_remover_restores_its_quarantine_when_authorization_aborts() {
    let value = fixture("authorization-abort");
    std::fs::write(value.target.join("owned"), "owned\n").unwrap();

    assert_eq!(run_remover_named(&value, &value.target, &value.device, &value.inode, "abort\n"), outcome(Some(23), ""));
    assert_eq!(read(&value.target.join("owned")), "owned\n");
    assert!(!exists(&value.authorization_target));
}

/// ts: descriptor remover restores its quarantine after a malformed authorization
#[test]
fn descriptor_remover_restores_its_quarantine_after_a_malformed_authorization() {
    let value = fixture("authorization-malformed");
    std::fs::write(value.target.join("owned"), "owned\n").unwrap();

    assert_eq!(
        run_remover_named(&value, &value.target, &value.device, &value.inode, "malformed\n"),
        outcome(Some(22), "io_failed")
    );
    assert_eq!(read(&value.target.join("owned")), "owned\n");
    assert!(!exists(&value.authorization_target));
}

/// ts: descriptor remover resumes an already isolated authorization root
#[test]
fn descriptor_remover_resumes_an_already_isolated_authorization_root() {
    let value = fixture("authorization-recovery");
    std::fs::write(value.target.join("owned"), "owned\n").unwrap();
    std::fs::rename(&value.target, &value.authorization_target).unwrap();

    assert_eq!(
        run_remover_named(&value, &value.authorization_target, &value.device, &value.inode, "continue\n"),
        outcome(Some(0), "")
    );
    assert!(!exists(&value.target));
    assert!(!exists(&value.authorization_target));
}

/// ts: descriptor remover resumes only the remaining entries from its durable manifest
#[test]
fn descriptor_remover_resumes_only_the_remaining_entries_from_its_durable_manifest() {
    let value = fixture("partial-manifest-recovery");
    std::fs::write(value.target.join("a-tracked"), "first\n").unwrap();
    std::fs::write(value.target.join("b-tracked"), "second\n").unwrap();
    let (interrupted, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK",
        Some("a-tracked"),
        || PauseAction::Kill,
        || run_remover(&value),
    );
    assert!(fired);
    assert_eq!(interrupted, outcome(None, ""));
    assert!(!exists(&value.authorization_target.join("a-tracked")));
    assert_eq!(read(&value.authorization_target.join("b-tracked")), "second\n");

    assert_eq!(resume_at(&value, &value.authorization_target), outcome(Some(0), ""));
    assert!(!exists(&value.target));
    assert!(!exists(&value.authorization_target));
}

/// `interruptAfterDirectoryIsolation`: SIGKILL the helper right after it isolates `directory_name`
/// and return the single `.aiden-isolated-<sha256>` name it left behind.
fn interrupt_after_directory_isolation(value: &Fixture, directory_name: &'static str) -> String {
    let authorization_target = value.authorization_target.clone();
    let isolated = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let seen = isolated.clone();
    let (interrupted, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_AFTER_DIRECTORY_ISOLATION",
        Some(directory_name),
        move || {
            *seen.borrow_mut() = prefixed(&authorization_target, ".aiden-isolated-");
            PauseAction::Kill
        },
        || run_remover(value),
    );
    assert!(fired);
    let isolated_names = isolated.borrow().clone();
    assert_eq!(isolated_names.len(), 1);
    let name = &isolated_names[0];
    let suffix = name.strip_prefix(".aiden-isolated-").unwrap();
    assert!(suffix.len() == 64 && suffix.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    assert_eq!(interrupted, outcome(None, ""));
    name.clone()
}

/// ts: descriptor remover resumes a crash-durable isolated non-empty directory
#[test]
fn descriptor_remover_resumes_a_crash_durable_isolated_non_empty_directory() {
    let value = fixture("isolated-directory-recovery");
    let nested = value.target.join("a-nested");
    std::fs::create_dir_all(nested.join("deeper")).unwrap();
    std::fs::write(nested.join("a-owned"), "first\n").unwrap();
    std::fs::write(nested.join("deeper/b-owned"), "second\n").unwrap();
    std::fs::write(value.target.join("z-sibling"), "sibling\n").unwrap();

    let isolated_name = interrupt_after_directory_isolation(&value, "a-nested");
    assert_eq!(read(&value.authorization_target.join(&isolated_name).join("a-owned")), "first\n");
    assert_eq!(read(&value.authorization_target.join("z-sibling")), "sibling\n");

    assert_eq!(resume_at(&value, &value.authorization_target), outcome(Some(0), ""));
    assert!(!exists(&value.target));
    assert!(!exists(&value.authorization_target));
}

/// ts: descriptor remover rejects and preserves data injected into an isolated directory
#[test]
fn descriptor_remover_rejects_and_preserves_data_injected_into_an_isolated_directory() {
    let value = fixture("isolated-directory-injection");
    let nested = value.target.join("a-nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("owned"), "owned\n").unwrap();
    let isolated_name = interrupt_after_directory_isolation(&value, "a-nested");
    let injected = value.authorization_target.join(&isolated_name).join("late-user-data");
    std::fs::write(&injected, "must survive\n").unwrap();

    assert_eq!(resume_at(&value, &value.authorization_target), outcome(Some(21), "mutation_detected"));
    let restored_isolated = value.target.join(&isolated_name);
    assert_eq!(read(&restored_isolated.join("late-user-data")), "must survive\n");
    assert_eq!(read(&restored_isolated.join("owned")), "owned\n");

    std::fs::remove_file(restored_isolated.join("late-user-data")).unwrap();
    assert_eq!(resume_at(&value, &value.target), outcome(Some(0), ""));
    assert!(!exists(&value.target));
}

/// ts: descriptor remover rejects and preserves replacements inside an isolated directory
#[test]
fn descriptor_remover_rejects_and_preserves_replacements_inside_an_isolated_directory() {
    let value = fixture("isolated-directory-replacement");
    let nested = value.target.join("a-nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("owned"), "owned\n").unwrap();
    let isolated_name = interrupt_after_directory_isolation(&value, "a-nested");
    let isolated_directory = value.authorization_target.join(&isolated_name);
    std::fs::rename(isolated_directory.join("owned"), isolated_directory.join("moved-owned")).unwrap();
    std::fs::write(isolated_directory.join("owned"), "replacement\n").unwrap();

    assert_eq!(resume_at(&value, &value.authorization_target), outcome(Some(21), "mutation_detected"));
    let restored_isolated = value.target.join(&isolated_name);
    assert_eq!(read(&restored_isolated.join("owned")), "replacement\n");
    assert_eq!(read(&restored_isolated.join("moved-owned")), "owned\n");
}

/// ts: isolated entry deletion preserves source replacements at its atomic capture boundary
///
/// The script's per-kind `t.test` subtests (`file`, `directory`) run in this loop.
#[test]
fn isolated_entry_deletion_preserves_source_replacements_at_its_atomic_capture_boundary() {
    for kind in ["file", "directory"] {
        let value = fixture(&format!("isolated-delete-capture-{kind}"));
        let victim = value.target.join("victim");
        if kind == "file" {
            std::fs::write(&victim, "authorized original\n").unwrap();
        } else {
            std::fs::create_dir(&victim).unwrap();
        }

        let authorization_target = value.authorization_target.clone();
        let (result, fired) = pausing(
            "AIDEN_REMOVER_TEST_PAUSE_BEFORE_ISOLATED_CAPTURE",
            Some("victim"),
            move || {
                let isolated_names = prefixed(&authorization_target, ".aiden-isolated-");
                assert_eq!(isolated_names.len(), 1);
                let isolated = authorization_target.join(&isolated_names[0]);
                let moved_original = authorization_target.join(format!("moved-original-{kind}"));
                std::fs::rename(&isolated, &moved_original).unwrap();
                if kind == "file" {
                    std::fs::write(&isolated, "unrelated replacement\n").unwrap();
                } else {
                    std::fs::create_dir(&isolated).unwrap();
                    std::fs::write(isolated.join("must-survive"), "unrelated replacement\n").unwrap();
                }
                PauseAction::Continue
            },
            || run_remover(&value),
        );
        assert!(fired, "{kind}");
        assert_eq!(result, outcome(Some(21), "mutation_detected"), "{kind}");
        if kind == "file" {
            assert_eq!(read(&value.target.join("victim")), "unrelated replacement\n");
            assert_eq!(read(&value.target.join(format!("moved-original-{kind}"))), "authorized original\n");
        } else {
            assert_eq!(read(&value.target.join("victim/must-survive")), "unrelated replacement\n");
            assert!(std::fs::symlink_metadata(value.target.join(format!("moved-original-{kind}"))).unwrap().is_dir());
        }
        assert_eq!(prefixed(&value.target, ".aiden-capture-"), Vec::<String>::new(), "{kind}");
    }
}

/// ts: root deletion preserves a replacement at its final atomic capture boundary
#[test]
fn root_deletion_preserves_a_replacement_at_its_final_atomic_capture_boundary() {
    let value = fixture("root-delete-capture");
    std::fs::write(value.target.join("authorized"), "authorized original\n").unwrap();
    let moved_original = value.root.join("moved-authorized-root");
    let (authorization_target, hook_moved) = (value.authorization_target.clone(), moved_original.clone());
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_BEFORE_ROOT_CAPTURE",
        None,
        move || {
            std::fs::rename(&authorization_target, &hook_moved).unwrap();
            std::fs::create_dir(&authorization_target).unwrap();
            std::fs::write(authorization_target.join("must-survive"), "unrelated replacement\n").unwrap();
            PauseAction::Continue
        },
        || run_remover(&value),
    );
    assert!(fired);
    assert_eq!(result, outcome(Some(21), "mutation_detected"));
    assert_eq!(read(&value.target.join("must-survive")), "unrelated replacement\n");
    assert!(std::fs::symlink_metadata(&moved_original).unwrap().is_dir());
}

/// ts: descriptor remover rejects the wrong root identity without changing contents
#[test]
fn descriptor_remover_rejects_the_wrong_root_identity_without_changing_contents() {
    let value = fixture("wrong-identity");
    let sentinel = value.target.join("sentinel");
    std::fs::write(&sentinel, "must survive\n").unwrap();
    let wrong_inode = (value.inode.parse::<u64>().unwrap() + 1).to_string();

    assert_eq!(
        run_remover_named(&value, &value.target, &value.device, &wrong_inode, "continue\n"),
        outcome(Some(20), "identity_changed")
    );
    assert!(std::fs::symlink_metadata(&sentinel).unwrap().is_file());
}

/// ts: descriptor remover rejects non-canonical or overflowing identity numbers
#[test]
fn descriptor_remover_rejects_non_canonical_or_overflowing_identity_numbers() {
    let value = fixture("malformed-identity");
    let sentinel = value.target.join("sentinel");
    std::fs::write(&sentinel, "must survive\n").unwrap();

    for invalid_device in ["+1", " 1", "18446744073709551616"] {
        assert_eq!(
            run_remover_named(&value, &value.target, invalid_device, &value.inode, "continue\n"),
            outcome(Some(64), "invalid_input"),
            "{invalid_device:?}"
        );
    }
    assert!(std::fs::symlink_metadata(&sentinel).unwrap().is_file());
}

struct ManifestFixture {
    _dir: TempDir,
    root: PathBuf,
    token: String,
    manifest: PathBuf,
    finalizing: PathBuf,
    deleting: PathBuf,
    content: Vec<u8>,
    digest: String,
}

fn write_private(path: &Path, content: &[u8]) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).unwrap();
    file.write_all(content).unwrap();
}

fn manifest_fixture(name: &str, stage: &str) -> ManifestFixture {
    let dir = tempfile::Builder::new().prefix("aiden-manifest-finalizer-test-").tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let token = format!("finalize-{name}");
    let manifest = root.join(format!(".aiden-removal-manifest-{token}"));
    let finalizing = PathBuf::from(format!("{}.finalizing", manifest.display()));
    let deleting = PathBuf::from(format!("{}.deleting", manifest.display()));
    let content = format!("authorized manifest {name}\n").into_bytes();
    let digest: String = Sha256::digest(&content).iter().map(|byte| format!("{byte:02x}")).collect();
    let staged = match stage {
        "manifest" => &manifest,
        "finalizing" => &finalizing,
        _ => &deleting,
    };
    write_private(staged, &content);
    ManifestFixture { _dir: dir, root, token, manifest, finalizing, deleting, content, digest }
}

#[derive(Debug, PartialEq, Eq)]
struct Finalized {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn finalized(code: i32, stderr: &str) -> Finalized {
    Finalized { code: Some(code), stdout: String::new(), stderr: stderr.to_owned() }
}

fn run_manifest_finalizer(value: &ManifestFixture) -> Finalized {
    let result = native::finalize_manifest(OsStr::new(&value.root), &value.token, &value.digest);
    Finalized { code: result.code, stdout: result.stdout, stderr: result.stderr.trim().to_owned() }
}

/// ts: manifest finalizer resumes every singleton capture stage
///
/// The script's per-stage `t.test` subtests (`manifest`, `finalizing`, `deleting`) run in this loop.
#[test]
fn manifest_finalizer_resumes_every_singleton_capture_stage() {
    for stage in ["manifest", "finalizing", "deleting"] {
        let value = manifest_fixture(&format!("singleton-{stage}"), stage);
        assert_eq!(run_manifest_finalizer(&value), finalized(0, ""), "{stage}");
        for candidate in [&value.manifest, &value.finalizing, &value.deleting] {
            assert!(!exists(candidate), "{stage}");
        }
    }
}

/// ts: manifest finalizer treats an already absent sidecar as durably complete
#[test]
fn manifest_finalizer_treats_an_already_absent_sidecar_as_durably_complete() {
    let value = manifest_fixture("absent", "manifest");
    std::fs::remove_file(&value.manifest).unwrap();

    assert_eq!(run_manifest_finalizer(&value), finalized(0, ""));
}

/// ts: manifest finalizer preserves conflicting capture stages
#[test]
fn manifest_finalizer_preserves_conflicting_capture_stages() {
    let value = manifest_fixture("conflict", "manifest");
    write_private(&value.finalizing, &value.content);

    assert_eq!(run_manifest_finalizer(&value), finalized(21, "mutation_detected"));
    assert_eq!(std::fs::read(&value.manifest).unwrap(), value.content);
    assert_eq!(std::fs::read(&value.finalizing).unwrap(), value.content);
}

/// ts: manifest finalizer preserves a destination collision
#[test]
fn manifest_finalizer_preserves_a_destination_collision() {
    let value = manifest_fixture("destination-collision", "manifest");
    let finalizing = value.finalizing.clone();
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_FINALIZING",
        None,
        move || {
            write_private(&finalizing, b"unrelated destination\n");
            PauseAction::Continue
        },
        || run_manifest_finalizer(&value),
    );
    assert!(fired);
    assert_eq!(result, finalized(21, "mutation_detected"));
    assert_eq!(std::fs::read(&value.manifest).unwrap(), value.content);
    assert_eq!(read(&value.finalizing), "unrelated destination\n");
}

/// ts: manifest finalizer preserves a replacement captured after verification
#[test]
fn manifest_finalizer_preserves_a_replacement_captured_after_verification() {
    let value = manifest_fixture("source-replacement", "manifest");
    let moved_original = value.root.join("moved-original");
    let (manifest, hook_moved) = (value.manifest.clone(), moved_original.clone());
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_FINALIZING",
        None,
        move || {
            std::fs::rename(&manifest, &hook_moved).unwrap();
            write_private(&manifest, b"replacement\n");
            PauseAction::Continue
        },
        || run_manifest_finalizer(&value),
    );
    assert!(fired);
    assert_eq!(result, finalized(21, "mutation_detected"));
    assert_eq!(std::fs::read(&moved_original).unwrap(), value.content);
    assert_eq!(read(&value.finalizing), "replacement\n");
}

/// ts: manifest finalizer preserves a deleting-stage replacement at its atomic capture boundary
#[test]
fn manifest_finalizer_preserves_a_deleting_stage_replacement_at_its_atomic_capture_boundary() {
    let value = manifest_fixture("delete-source-replacement", "deleting");
    let moved_original = value.root.join("moved-deleting-original");
    let (deleting, hook_moved) = (value.deleting.clone(), moved_original.clone());
    let (result, fired) = pausing(
        "AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_DELETE_CAPTURE",
        None,
        move || {
            std::fs::rename(&deleting, &hook_moved).unwrap();
            write_private(&deleting, b"replacement\n");
            PauseAction::Continue
        },
        || run_manifest_finalizer(&value),
    );
    assert!(fired);
    assert_eq!(result, finalized(21, "mutation_detected"));
    assert_eq!(std::fs::read(&moved_original).unwrap(), value.content);
    assert_eq!(read(&value.deleting), "replacement\n");
    assert_eq!(prefixed(&value.root, ".aiden-capture-"), Vec::<String>::new());
}

/// Marks a re-executed child run (an extra libtest filter that names no test).
const PRODUCTION_CHILD: &str = "aiden-remover-production-child";

/// The arguments after [`PRODUCTION_CHILD`] when this process is the re-executed child.
fn production_child_arguments() -> Option<Vec<String>> {
    let mut arguments = std::env::args().skip_while(|argument| argument != PRODUCTION_CHILD);
    arguments.next()?;
    Some(arguments.collect())
}

/// Re-executes this test binary for exactly `test` with `environment` added (the script's
/// `runRemover(value, environment, productionBinary)`), passing `arguments` to the child, and
/// asserts the child ran that one test and it passed.
fn run_production_child(test: &str, arguments: &[&OsStr], environment: &[(&str, &OsStr)]) {
    let module = module_path!().split_once("::").map_or(module_path!(), |(_, module)| module);
    let name = format!("{module}::{test}");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name.as_str(), "--test-threads=1", "--nocapture", PRODUCTION_CHILD])
        .args(arguments)
        .envs(environment.iter().copied())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child {name}: {:?}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// ts: production remover ignores test-only pause controls
#[test]
fn production_remover_ignores_test_only_pause_controls() {
    if let Some(arguments) = production_child_arguments() {
        // The child: the production in-process helper, with the controls in its environment.
        let value = fixture_at(PathBuf::from(&arguments[0]), "production");
        assert_eq!(run_remover(&value), outcome(Some(0), ""));
        return;
    }
    let value = fixture("production");
    std::fs::write(value.target.join("owned"), "owned\n").unwrap();
    std::fs::create_dir(value.target.join("nested")).unwrap();
    let marker = value.root.join("must-not-exist");
    let marker = marker.as_os_str();
    run_production_child(
        "production_remover_ignores_test_only_pause_controls",
        &[value.root.as_os_str()],
        &[
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ROOT", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ENTRY_ISOLATION", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_AFTER_DIRECTORY_ISOLATION", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_AFTER_DIRECTORY_ISOLATION_NAME", OsStr::new("nested")),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ISOLATED_CAPTURE", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ISOLATED_CAPTURE_NAME", OsStr::new("owned")),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ROOT_CAPTURE", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_FINALIZING", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_DELETING", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_DELETE_CAPTURE", marker),
        ],
    );
    assert!(!exists(Path::new(marker)));
    assert!(!exists(&value.target));
}

/// ts: production manifest finalizer ignores test-only pause controls
#[test]
fn production_manifest_finalizer_ignores_test_only_pause_controls() {
    if let Some(arguments) = production_child_arguments() {
        let result = native::finalize_manifest(OsStr::new(&arguments[0]), &arguments[1], &arguments[2]);
        assert_eq!(
            Finalized { code: result.code, stdout: result.stdout, stderr: result.stderr.trim().to_owned() },
            finalized(0, "")
        );
        return;
    }
    let value = manifest_fixture("production-controls", "manifest");
    let marker = value.root.join("must-not-exist");
    let marker = marker.as_os_str();
    run_production_child(
        "production_manifest_finalizer_ignores_test_only_pause_controls",
        &[value.root.as_os_str(), OsStr::new(&value.token), OsStr::new(&value.digest)],
        &[
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_FINALIZING", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_DELETING", marker),
            ("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_DELETE_CAPTURE", marker),
        ],
    );
    assert!(!exists(Path::new(marker)));
    for candidate in [&value.manifest, &value.finalizing, &value.deleting] {
        assert!(!exists(candidate));
    }
}
