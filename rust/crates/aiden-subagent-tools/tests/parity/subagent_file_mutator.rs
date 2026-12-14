//! port-of: scripts/subagent-file-mutator.test.mjs
//!
//! TS spawns the C helper binary; the Rust production helper is the in-process
//! `SubagentFileMutatorServer` (the same server `serve_mutator_streams` runs for the file-mutation
//! client), so every case drives it line by line exactly as `startHelper().request()` does.
//! The testing binary's marker pause (`AIDEN_SUBAGENT_FILE_MUTATOR_TEST_PAUSE_*` + `.continue`)
//! becomes a one-shot checkpoint hook doing the same external change at the same point; SIGKILL
//! at a marker becomes a panic at that checkpoint (the server has no destructor cleanup, so the
//! disk is left exactly as a killed process leaves it). The two fsync-failure markers are the
//! `fail_*_fsync_once` switches. Fixture roots are canonicalized (macOS `/var` is a symlink).

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::file_mutation::core::sha256_hex;
use aiden_subagent_tools::file_mutation::helper::{
    HelperError, MutatorCheckpoint, MutatorTestHooks, ParentWriteExisting, SubagentFileMutatorServer,
    encode_wire_value, parent_edit_file, parent_write_file, serve_mutator_streams,
};
use regex::Regex;

/// TS `encoded(value)`.
fn encoded(value: &str) -> String {
    encode_wire_value(value)
}

/// TS `prepareCommand(id, expected, relativePath, contents)`.
fn prepare_command(id: &str, expected: &str, relative_path: &str, contents: &str) -> String {
    format!("prepare {id} {expected} {} {}", encoded(relative_path), encoded(contents))
}

/// TS `recoveryPattern(id)`.
fn recovery_pattern(id: &str) -> Regex {
    Regex::new(&format!(r"^\.aiden-subagent-file-{}-[a-f0-9-]{{36}}\.tmp$", regex::escape(id))).unwrap()
}

/// TS `rootIdentity(root)`.
fn root_identity(root: &Path) -> (String, String) {
    let metadata = fs::metadata(root).unwrap();
    (metadata.dev().to_string(), metadata.ino().to_string())
}

/// TS `fixture(t, prefix)`.
fn fixture(prefix: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn is_missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn run(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// TS `startHelper(t, root, executable, environment)`.
struct Helper {
    server: SubagentFileMutatorServer,
}

impl Helper {
    fn start(root: &Path, hooks: MutatorTestHooks) -> Self {
        let (device, inode) = root_identity(root);
        let server = SubagentFileMutatorServer::open(root.to_str().unwrap(), &device, &inode, hooks).unwrap();
        Self { server }
    }

    fn request(&mut self, command: &str) -> String {
        self.server.handle_line(command)
    }

    fn close(mut self) {
        assert_eq!(self.request("close"), "ok");
    }
}

/// The testing binary's `PAUSE_*` marker: `action` runs once, at `checkpoint`, while the helper waits.
fn pause_at(checkpoint: MutatorCheckpoint, action: impl FnOnce() + Send + 'static) -> MutatorTestHooks {
    let action: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(Some(Box::new(action)));
    MutatorTestHooks {
        on_checkpoint: Some(Arc::new(move |reached| {
            if reached == checkpoint
                && let Some(action) = action.lock().unwrap().take()
            {
                action();
            }
        })),
        ..MutatorTestHooks::default()
    }
}

/// SIGKILL while paused at `checkpoint`.
fn crash_at(checkpoint: MutatorCheckpoint) -> MutatorTestHooks {
    MutatorTestHooks {
        on_checkpoint: Some(Arc::new(move |reached| {
            if reached == checkpoint {
                std::panic::panic_any("helper killed at its pause marker");
            }
        })),
        ..MutatorTestHooks::default()
    }
}

/// `helper.request(command).catch(() => undefined)` on a helper killed mid-request.
fn request_until_killed(helper: &mut Helper, command: &str) {
    let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| helper.request(command)));
    assert!(killed.is_err(), "the helper reached its pause marker and was killed");
}

/// TS `parentEdit` / `parentWrite` results: the one-shot helper exits 0 with `edited`/`written`,
/// or 1 with the wire error on stderr.
fn one_shot(result: Result<(), HelperError>, success: &str) -> (i32, String, String) {
    match result {
        Ok(()) => (0, format!("{success}\n"), String::new()),
        Err(error) => (1, String::new(), format!("{}\n", error.as_wire())),
    }
}

/// TS `parentEdit(root, relativePath, fileIdentity, original, updated)`.
fn parent_edit(
    root: &Path,
    relative_path: &str,
    identity: &(String, String),
    original: &str,
    updated: &str,
) -> (i32, String, String) {
    let (device, inode) = root_identity(root);
    one_shot(
        parent_edit_file(
            root.to_str().unwrap(),
            &device,
            &inode,
            relative_path,
            &identity.0,
            &identity.1,
            &sha256_hex(original),
            updated,
        ),
        "edited",
    )
}

/// TS `parentWrite(root, relativePath, before, updated)`.
fn parent_write(
    root: &Path,
    relative_path: &str,
    before: Option<(&(String, String), &str)>,
    updated: &str,
) -> (i32, String, String) {
    let (device, inode) = root_identity(root);
    let existing = before.map(|(identity, contents)| ParentWriteExisting {
        device: identity.0.clone(),
        inode: identity.1.clone(),
        expected_sha256: sha256_hex(contents),
    });
    one_shot(
        parent_write_file(root.to_str().unwrap(), &device, &inode, relative_path, existing.as_ref(), updated),
        "written",
    )
}

fn file_identity(path: &Path) -> (String, String) {
    let metadata = fs::metadata(path).unwrap();
    (metadata.dev().to_string(), metadata.ino().to_string())
}

fn last_word(line: &str) -> String {
    line.split(' ').next_back().unwrap().to_owned()
}

fn starts(line: String, prefix: &str) {
    assert!(line.starts_with(prefix), "{line:?} does not start with {prefix:?}");
}

/// ts: creates an absent file only after a matching prepare
#[test]
fn creates_an_absent_file_only_after_a_matching_prepare() {
    let (_dir, root) = fixture("aiden-file-mutator-create-");
    fs::create_dir(root.join("src")).unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    let contents = "export const value = 1;\n";
    assert_eq!(
        helper.request(&prepare_command("create-1", "absent", "src/new.ts", contents)),
        format!("prepared create-1 {} {}", sha256_hex(contents), contents.len())
    );
    assert_eq!(
        helper.request("commit create-1"),
        format!("committed create-1 {} {} none", sha256_hex(contents), contents.len())
    );
    assert_eq!(read(root.join("src/new.ts")), contents);
    assert!(names(&root.join("src")).iter().all(|name| !name.starts_with(".aiden-")));
    helper.close();
}

/// ts: inspect pins descriptor-relative content before preparing a postimage
#[test]
fn inspect_pins_descriptor_relative_content_before_preparing_a_postimage() {
    let (_dir, root) = fixture("aiden-file-mutator-inspect-");
    let target = root.join("file.txt");
    fs::write(&target, "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    assert_eq!(
        helper.request(&format!("inspect inspect-1 {}", encoded("file.txt"))),
        format!("inspected inspect-1 {} 9 {}", sha256_hex("original\n"), encoded("original\n"))
    );
    assert_eq!(
        helper.request(&format!(
            "prepare-inspected inspect-1 {} {}",
            sha256_hex("original\n"),
            encoded("replacement\n")
        )),
        format!("prepared inspect-1 {} 12", sha256_hex("replacement\n"))
    );
    starts(helper.request("commit inspect-1"), "committed inspect-1 ");
    assert_eq!(helper.request("finalize inspect-1"), "finalized inspect-1");
    assert_eq!(read(&target), "replacement\n");
    assert_eq!(
        helper.request(&format!("inspect inspect-create {}", encoded("new.txt"))),
        "inspected inspect-create absent"
    );
    assert_eq!(
        helper.request(&format!("prepare-inspected inspect-create absent {}", encoded("created\n"))),
        format!("prepared inspect-create {} 8", sha256_hex("created\n"))
    );
    starts(helper.request("commit inspect-create"), "committed inspect-create ");
    assert_eq!(read(root.join("new.txt")), "created\n");
    helper.close();
}

/// ts: read-html stays beneath the pinned root and rejects multiply-linked files
#[test]
fn read_html_stays_beneath_the_pinned_root_and_rejects_multiply_linked_files() {
    let (_dir, root) = fixture("aiden-file-mutator-html-");
    let (_outside_dir, outside) = fixture("aiden-file-mutator-html-outside-");
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/chart.html"), "<p>workspace chart</p>").unwrap();
    fs::write(outside.join("secret.html"), "<p>outside secret</p>").unwrap();
    symlink(&outside, root.join("redirect")).unwrap();
    fs::hard_link(outside.join("secret.html"), root.join("hardlinked.html")).unwrap();

    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    let html = "<p>workspace chart</p>";
    assert_eq!(
        helper.request(&format!("read-html html-read {}", encoded("nested/chart.html"))),
        format!("html-read html-read {} {}", html.len(), encoded(html))
    );
    assert_eq!(
        helper.request(&format!("read-html html-symlink {}", encoded("redirect/secret.html"))),
        "error conflict"
    );
    assert_eq!(helper.request(&format!("read-html html-hardlink {}", encoded("hardlinked.html"))), "error conflict");
    helper.close();
}

/// ts: inspect refuses to prepare after the pinned path is replaced
#[test]
fn inspect_refuses_to_prepare_after_the_pinned_path_is_replaced() {
    let (_dir, root) = fixture("aiden-file-mutator-inspect-race-");
    let target = root.join("file.txt");
    fs::write(&target, "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(helper.request(&format!("inspect inspect-race {}", encoded("file.txt"))), "inspected inspect-race ");
    fs::rename(&target, root.join("moved.txt")).unwrap();
    fs::write(&target, "external\n").unwrap();
    assert_eq!(
        helper.request(&format!(
            "prepare-inspected inspect-race {} {}",
            sha256_hex("original\n"),
            encoded("replacement\n")
        )),
        "error conflict"
    );
    assert_eq!(helper.request("cancel inspect-race"), "cancelled inspect-race");
    assert_eq!(read(&target), "external\n");
    helper.close();
}

/// ts: atomically replaces an expected revision and retains recovery until finalize
#[test]
fn atomically_replaces_an_expected_revision_and_retains_recovery_until_finalize() {
    let (_dir, root) = fixture("aiden-file-mutator-replace-");
    let target = root.join("file.txt");
    let (original, replacement) = ("original\n", "replacement\n");
    fs::write(&target, original).unwrap();
    chmod(&target, 0o640);
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    assert_eq!(
        helper.request(&prepare_command("replace-1", &sha256_hex(original), "file.txt", replacement)),
        format!("prepared replace-1 {} {}", sha256_hex(replacement), replacement.len())
    );
    let committed = helper.request("commit replace-1");
    let pattern = Regex::new(&format!(
        r"^committed replace-1 {} {} (\.aiden-subagent-file-replace-1-[a-f0-9-]{{36}}\.tmp)$",
        sha256_hex(replacement),
        replacement.len()
    ))
    .unwrap();
    let captures = pattern.captures(&committed).unwrap_or_else(|| panic!("{committed:?}"));
    let recovery = root.join(&captures[1]);
    assert_eq!(read(&target), replacement);
    assert_eq!(read(&recovery), original);
    assert_eq!(mode(&target), 0o640);
    assert_eq!(helper.request("finalize replace-1"), "finalized replace-1");
    assert!(is_missing(&recovery));
    helper.close();
}

/// ts: preserve revalidates and retains the exact displaced inode
#[test]
fn preserve_revalidates_and_retains_the_exact_displaced_inode() {
    let (_dir, root) = fixture("aiden-file-mutator-preserve-");
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        helper.request(&prepare_command("preserve-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared preserve-1 ",
    );
    let recovery_name = last_word(&helper.request("commit preserve-1"));
    assert!(recovery_pattern("preserve-1").is_match(&recovery_name), "{recovery_name:?}");
    assert_eq!(helper.request("preserve preserve-1"), "preserved preserve-1");
    assert_eq!(read(root.join(&recovery_name)), "original\n");
    starts(
        helper.request(&prepare_command("after-preserve", "absent", "next.txt", "next\n")),
        "prepared after-preserve ",
    );
    assert_eq!(helper.request("cancel after-preserve"), "cancelled after-preserve");
    helper.close();
}

/// ts: preserve and finalize reject a modified recovery
#[test]
fn preserve_and_finalize_reject_a_modified_recovery() {
    let (_dir, root) = fixture("aiden-file-mutator-recovery-tamper-");
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        helper.request(&prepare_command("tamper-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared tamper-1 ",
    );
    let recovery_name = last_word(&helper.request("commit tamper-1"));
    assert!(!recovery_name.is_empty());
    fs::write(root.join(&recovery_name), "tampered\n").unwrap();
    assert_eq!(helper.request("preserve tamper-1"), "error conflict");
    assert_eq!(helper.request("finalize tamper-1"), "error conflict");
    assert_eq!(read(root.join("file.txt")), "replacement\n");
    assert_eq!(read(root.join(&recovery_name)), "tampered\n");
    helper.close();
}

/// ts: preserve and finalize reject a missing recovery
#[test]
fn preserve_and_finalize_reject_a_missing_recovery() {
    let (_dir, root) = fixture("aiden-file-mutator-recovery-delete-");
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        helper.request(&prepare_command("delete-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared delete-1 ",
    );
    let recovery_name = last_word(&helper.request("commit delete-1"));
    assert!(!recovery_name.is_empty());
    fs::remove_file(root.join(&recovery_name)).unwrap();
    assert_eq!(helper.request("preserve delete-1"), "error conflict");
    assert_eq!(helper.request("finalize delete-1"), "error conflict");
    helper.close();
}

/// `xattr -w com.apple.provenance <value> <path>`, reporting whether the value changed. Recent macOS
/// kernels own `com.apple.provenance` once set and silently ignore the write (exit 0, value kept);
/// then there is no drift, and the caller asserts the exact no-drift outcome instead.
fn write_provenance(path: &str, value: &str) -> bool {
    let before = run("/usr/bin/xattr", &["-px", "com.apple.provenance", path]);
    run("/usr/bin/xattr", &["-w", "com.apple.provenance", value, path]);
    let changed = run("/usr/bin/xattr", &["-px", "com.apple.provenance", path]) != before;
    if !changed {
        eprintln!("note: this kernel refused to change com.apple.provenance on {path}; asserting no drift instead");
    }
    changed
}

/// TS `setLinuxUserXattr(target, value)`.
fn set_linux_user_xattr(target: &Path, value: &str) {
    run(
        "/usr/bin/python3",
        &[
            "-c",
            "import os, sys; os.setxattr(sys.argv[1], b'user.aiden-test', sys.argv[2].encode())",
            target.to_str().unwrap(),
            value,
        ],
    );
}

/// TS `readLinuxUserXattr(target)`.
fn read_linux_user_xattr(target: &Path) -> String {
    run(
        "/usr/bin/python3",
        &[
            "-c",
            "import os, sys; sys.stdout.write(os.getxattr(sys.argv[1], b'user.aiden-test').decode())",
            target.to_str().unwrap(),
        ],
    )
}

/// ts: preserve and finalize reject recovery metadata drift
#[test]
fn preserve_and_finalize_reject_recovery_metadata_drift() {
    let variants: &[&str] = if cfg!(target_os = "linux") {
        &["mode", "user-xattr"]
    } else {
        &["mode", "provenance", "unknown-xattr", "acl"]
    };
    for variant in variants {
        let (_dir, root) = fixture(&format!("aiden-file-mutator-recovery-{variant}-"));
        fs::write(root.join("file.txt"), "original\n").unwrap();
        chmod(&root.join("file.txt"), 0o640);
        let mut helper = Helper::start(&root, MutatorTestHooks::default());
        let id = format!("recovery-{variant}");
        starts(
            helper.request(&prepare_command(&id, &sha256_hex("original\n"), "file.txt", "replacement\n")),
            &format!("prepared {id} "),
        );
        let recovery_name = last_word(&helper.request(&format!("commit {id}")));
        assert!(!recovery_name.is_empty());
        let recovery = root.join(&recovery_name);
        let recovery_arg = recovery.to_str().unwrap();
        let mut drifted = true;
        match *variant {
            "mode" => chmod(&recovery, 0o777),
            "user-xattr" => set_linux_user_xattr(&recovery, "changed"),
            "provenance" => drifted = write_provenance(recovery_arg, "changed"),
            "unknown-xattr" => {
                run("/usr/bin/xattr", &["-w", "user.aiden-test", "value", recovery_arg]);
            }
            _ => {
                run("/bin/chmod", &["+a", "everyone deny delete", recovery_arg]);
            }
        }
        if drifted {
            assert_eq!(helper.request(&format!("preserve {id}")), "error conflict", "{variant}");
            assert_eq!(helper.request(&format!("finalize {id}")), "error conflict", "{variant}");
        } else {
            assert_eq!(helper.request(&format!("preserve {id}")), format!("preserved {id}"), "{variant}");
        }
        if *variant == "acl" {
            run("/bin/chmod", &["-N", recovery_arg]);
        }
        helper.close();
    }
}

/// ts: finalize fsync failure stays indeterminate and can be reconciled
#[test]
fn finalize_fsync_failure_stays_indeterminate_and_can_be_reconciled() {
    let (_dir, root) = fixture("aiden-file-mutator-finalize-fsync-");
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let hooks =
        MutatorTestHooks { fail_finalize_fsync_once: Arc::new(AtomicBool::new(true)), ..MutatorTestHooks::default() };
    let mut helper = Helper::start(&root, hooks);
    starts(
        helper.request(&prepare_command("fsync-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared fsync-1 ",
    );
    let recovery_name = last_word(&helper.request("commit fsync-1"));
    assert!(!recovery_name.is_empty());
    assert_eq!(helper.request("finalize fsync-1"), "error indeterminate");
    assert!(is_missing(&root.join(&recovery_name)));
    assert_eq!(helper.request("preserve fsync-1"), "error indeterminate");
    assert_eq!(helper.request("finalize fsync-1"), "finalized fsync-1");
    assert_eq!(read(root.join("file.txt")), "replacement\n");
    helper.close();
}

/// ts: replacement commit fsync failure requires a successful preserve sync
#[test]
fn replacement_commit_fsync_failure_requires_a_successful_preserve_sync() {
    let (_dir, root) = fixture("aiden-file-mutator-commit-fsync-");
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let hooks =
        MutatorTestHooks { fail_commit_fsync_once: Arc::new(AtomicBool::new(true)), ..MutatorTestHooks::default() };
    let mut helper = Helper::start(&root, hooks);
    starts(
        helper.request(&prepare_command("commit-fsync-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared commit-fsync-1 ",
    );
    assert_eq!(helper.request("commit commit-fsync-1"), "error indeterminate");
    let recovery_name =
        names(&root).into_iter().find(|name| recovery_pattern("commit-fsync-1").is_match(name)).expect("recovery");
    assert_eq!(read(root.join("file.txt")), "replacement\n");
    assert_eq!(read(root.join(&recovery_name)), "original\n");
    assert_eq!(helper.request("preserve commit-fsync-1"), "preserved commit-fsync-1");
    assert_eq!(read(root.join(&recovery_name)), "original\n");
    starts(
        helper.request(&prepare_command("after-commit-fsync", "absent", "next.txt", "next\n")),
        "prepared after-commit-fsync ",
    );
    assert_eq!(helper.request("cancel after-commit-fsync"), "cancelled after-commit-fsync");
    helper.close();
}

/// ts: active, cancel, replay, and double-effect transitions fail closed
#[test]
fn active_cancel_replay_and_double_effect_transitions_fail_closed() {
    let (_dir, root) = fixture("aiden-file-mutator-state-");
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(helper.request(&prepare_command("state-1", "absent", "first.txt", "first\n")), "prepared state-1 ");
    assert_eq!(helper.request(&prepare_command("state-2", "absent", "second.txt", "second\n")), "error conflict");
    assert_eq!(helper.request("cancel state-1"), "cancelled state-1");
    assert_eq!(helper.request("cancel state-1"), "error invalid_input");
    assert_eq!(helper.request("commit state-1"), "error invalid_input");
    starts(helper.request(&prepare_command("state-2", "absent", "second.txt", "second\n")), "prepared state-2 ");
    starts(helper.request("commit state-2"), "committed state-2 ");
    assert_eq!(helper.request("commit state-2"), "error invalid_input");
    assert_eq!(helper.request("cancel state-2"), "error invalid_input");
    helper.close();
}

/// ts: a replayed replacement commit cannot clear its recovery transaction
#[test]
fn a_replayed_replacement_commit_cannot_clear_its_recovery_transaction() {
    let (_dir, root) = fixture("aiden-file-mutator-commit-replay-");
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        helper.request(&prepare_command("replay-replace", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared replay-replace ",
    );
    starts(helper.request("commit replay-replace"), "committed replay-replace ");
    assert_eq!(helper.request("commit replay-replace"), "error invalid_input");
    assert_eq!(helper.request("finalize replay-replace"), "finalized replay-replace");
    helper.close();
}

/// ts: rejects stale revisions, symlinks, and multiply-linked targets
#[test]
fn rejects_stale_revisions_symlinks_and_multiply_linked_targets() {
    let (_dir, root) = fixture("aiden-file-mutator-links-");
    fs::create_dir(root.join("real")).unwrap();
    fs::write(root.join("real/file.txt"), "current\n").unwrap();
    fs::hard_link(root.join("real/file.txt"), root.join("hardlink.txt")).unwrap();
    symlink(root.join("real"), root.join("linked-directory")).unwrap();
    symlink(root.join("real/file.txt"), root.join("linked-file")).unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    assert_eq!(
        helper.request(&prepare_command("stale", &sha256_hex("old\n"), "real/file.txt", "new\n")),
        "error conflict"
    );
    assert_eq!(
        helper.request(&prepare_command("parent-link", &sha256_hex("current\n"), "linked-directory/file.txt", "new\n")),
        "error conflict"
    );
    assert_eq!(
        helper.request(&prepare_command("leaf-link", &sha256_hex("current\n"), "linked-file", "new\n")),
        "error conflict"
    );
    assert_eq!(
        helper.request(&prepare_command("hard-link", &sha256_hex("current\n"), "hardlink.txt", "new\n")),
        "error conflict"
    );
    assert_eq!(read(root.join("real/file.txt")), "current\n");
    helper.close();
}

/// ts: a path replacement after prepare is reported as a conflict and preserved
#[test]
fn a_path_replacement_after_prepare_is_reported_as_a_conflict_and_preserved() {
    let (_dir, root) = fixture("aiden-file-mutator-race-");
    let target = root.join("file.txt");
    let moved = root.join("prepared-original.txt");
    fs::write(&target, "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        helper.request(&prepare_command("race-1", &sha256_hex("original\n"), "file.txt", "authorized\n")),
        "prepared race-1 ",
    );
    fs::rename(&target, &moved).unwrap();
    fs::write(&target, "external\n").unwrap();
    assert_eq!(helper.request("commit race-1"), "error conflict");
    assert_eq!(read(&target), "external\n");
    assert_eq!(read(&moved), "original\n");
    helper.close();
}

/// ts: parent edit opens below the pinned root and refuses swapped symlinks
#[test]
fn parent_edit_opens_below_the_pinned_root_and_refuses_swapped_symlinks() {
    let (_dir, root) = fixture("aiden-parent-edit-root-");
    let (_outside_dir, outside) = fixture("aiden-parent-edit-outside-");
    let directory = root.join("nested");
    let target = directory.join("edit.txt");
    let outside_file = outside.join("edit.txt");
    fs::create_dir(&directory).unwrap();
    fs::write(&target, "before\n").unwrap();
    fs::write(&outside_file, "outside\n").unwrap();
    let identity = file_identity(&target);
    let edited = parent_edit(&root, "nested/edit.txt", &identity, "before\n", "after\n");
    assert_eq!(edited, (0, "edited\n".to_owned(), String::new()));
    assert_eq!(read(&target), "after\n");

    fs::rename(&target, directory.join("original.txt")).unwrap();
    symlink(&outside_file, &target).unwrap();
    let rejected_target = parent_edit(&root, "nested/edit.txt", &identity, "after\n", "changed\n");
    assert_eq!(rejected_target.0, 1);
    assert_eq!(rejected_target.2, "conflict\n");
    assert_eq!(read(&outside_file), "outside\n");

    fs::remove_file(&target).unwrap();
    fs::rename(&directory, root.join("original-directory")).unwrap();
    symlink(&outside, &directory).unwrap();
    let rejected_ancestor = parent_edit(&root, "nested/original.txt", &identity, "after\n", "changed\n");
    assert_eq!(rejected_ancestor.0, 1);
    assert_eq!(rejected_ancestor.2, "conflict\n");
    assert_eq!(read(&outside_file), "outside\n");
    assert_eq!(read(root.join("original-directory/original.txt")), "after\n");
}

/// ts: parent write creates directories and refuses changed or linked targets
#[test]
fn parent_write_creates_directories_and_refuses_changed_or_linked_targets() {
    let (_dir, root) = fixture("aiden-parent-write-root-");
    let (_outside_dir, outside) = fixture("aiden-parent-write-outside-");
    let relative = "nested/deeper/write.txt";
    let target = root.join(relative);
    let outside_file = outside.join("write.txt");
    fs::write(&outside_file, "outside\n").unwrap();
    assert_eq!(parent_write(&root, relative, None, "created\n"), (0, "written\n".to_owned(), String::new()));
    assert_eq!(read(&target), "created\n");
    let first_inode = fs::metadata(&target).unwrap().ino();
    let identity = file_identity(&target);
    assert_eq!(
        parent_write(&root, relative, Some((&identity, "created\n")), "overwritten\n"),
        (0, "written\n".to_owned(), String::new())
    );
    assert_eq!(read(&target), "overwritten\n");
    assert_eq!(fs::metadata(&target).unwrap().ino(), first_inode);
    let stale = parent_write(&root, relative, Some((&identity, "created\n")), "stale\n");
    assert_eq!(stale.2, "conflict\n");
    assert_eq!(read(&target), "overwritten\n");
    let outside_link = outside.join("linked.txt");
    fs::hard_link(&target, &outside_link).unwrap();
    let linked = parent_write(&root, relative, Some((&identity, "overwritten\n")), "escaped\n");
    assert_eq!(linked.2, "conflict\n");
    assert_eq!(read(&outside_link), "overwritten\n");
    fs::remove_file(&outside_link).unwrap();

    fs::rename(&target, target.parent().unwrap().join("original.txt")).unwrap();
    symlink(&outside_file, &target).unwrap();
    assert_eq!(parent_write(&root, relative, None, "escaped\n").2, "conflict\n");
    assert_eq!(read(&outside_file), "outside\n");
    fs::remove_file(&target).unwrap();
    fs::rename(root.join("nested"), root.join("original-directory")).unwrap();
    symlink(&outside, root.join("nested")).unwrap();
    assert_eq!(parent_write(&root, relative, None, "escaped\n").2, "conflict\n");
    assert_eq!(read(&outside_file), "outside\n");
    assert_eq!(read(root.join("original-directory/deeper/original.txt")), "overwritten\n");
}

fn no_helper_files(dir: &Path) {
    let leftovers: Vec<String> =
        names(dir).into_iter().filter(|name| name.starts_with(".aiden-subagent-file-")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// ts: a replacement in the final install race is atomically rolled back
#[test]
fn a_replacement_in_the_final_install_race_is_atomically_rolled_back() {
    let (_dir, root) = fixture("aiden-file-mutator-install-race-");
    let target = root.join("file.txt");
    let moved = root.join("prepared-original.txt");
    fs::write(&target, "original\n").unwrap();
    let (paused_target, paused_moved) = (target.clone(), moved.clone());
    let mut helper = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::BeforeInstall, move || {
            fs::rename(&paused_target, &paused_moved).unwrap();
            fs::write(&paused_target, "external\n").unwrap();
        }),
    );
    starts(
        helper.request(&prepare_command("race-final", &sha256_hex("original\n"), "file.txt", "authorized\n")),
        "prepared race-final ",
    );
    assert_eq!(helper.request("commit race-final"), "error conflict");
    assert_eq!(read(&target), "external\n");
    assert_eq!(read(&moved), "original\n");
    no_helper_files(&root);
    helper.close();
}

/// ts: a late mode change to the staged inode is rejected before install
#[test]
fn a_late_mode_change_to_the_staged_inode_is_rejected_before_install() {
    let (_dir, root) = fixture("aiden-file-mutator-stage-mode-race-");
    let target = root.join("file.txt");
    fs::write(&target, "original\n").unwrap();
    chmod(&target, 0o640);
    let paused_root = root.clone();
    let mut helper = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::BeforeInstall, move || {
            let stage_name = names(&paused_root)
                .into_iter()
                .find(|name| recovery_pattern("mode-race").is_match(name))
                .expect("the staged inode");
            chmod(&paused_root.join(stage_name), 0o777);
        }),
    );
    starts(
        helper.request(&prepare_command("mode-race", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared mode-race ",
    );
    assert_eq!(helper.request("commit mode-race"), "error conflict");
    assert_eq!(read(&target), "original\n");
    assert_eq!(mode(&target), 0o640);
    no_helper_files(&root);
    helper.close();
}

/// ts: a late target mode change is rejected before staging
#[test]
fn a_late_target_mode_change_is_rejected_before_staging() {
    let (_dir, root) = fixture("aiden-file-mutator-target-mode-race-");
    let target = root.join("file.txt");
    fs::write(&target, "original\n").unwrap();
    chmod(&target, 0o640);
    let paused_target = target.clone();
    let mut helper =
        Helper::start(&root, pause_at(MutatorCheckpoint::BeforeStage, move || chmod(&paused_target, 0o600)));
    starts(
        helper.request(&prepare_command("target-mode-race", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared target-mode-race ",
    );
    assert_eq!(helper.request("commit target-mode-race"), "error conflict");
    assert_eq!(read(&target), "original\n");
    assert_eq!(mode(&target), 0o600);
    helper.close();
}

/// ts: metadata policy preserves provenance and rejects drift, unknown xattrs, and ACLs
#[test]
fn metadata_policy_preserves_provenance_and_rejects_drift_unknown_xattrs_and_acls() {
    if !cfg!(target_os = "macos") {
        // TS: t.skip("macOS metadata semantics are covered only on Darwin.")
        return;
    }
    let (_dir, root) = fixture("aiden-file-mutator-metadata-");
    let ordinary = root.join("ordinary.txt");
    fs::write(&ordinary, "original\n").unwrap();
    let ordinary_arg = ordinary.to_str().unwrap().to_owned();
    run("/usr/bin/xattr", &["-w", "com.apple.provenance", "fixture-provenance", &ordinary_arg]);
    let before = run("/usr/bin/xattr", &["-px", "com.apple.provenance", &ordinary_arg]).trim().to_owned();
    assert_ne!(before, "");
    let mut ordinary_helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        ordinary_helper.request(&prepare_command(
            "metadata-ordinary",
            &sha256_hex("original\n"),
            "ordinary.txt",
            "replacement\n",
        )),
        "prepared metadata-ordinary ",
    );
    starts(ordinary_helper.request("commit metadata-ordinary"), "committed metadata-ordinary ");
    assert_eq!(ordinary_helper.request("finalize metadata-ordinary"), "finalized metadata-ordinary");
    let after = run("/usr/bin/xattr", &["-px", "com.apple.provenance", &ordinary_arg]).trim().to_owned();
    assert_eq!(after, before);
    ordinary_helper.close();

    let drift = root.join("drift.txt");
    fs::write(&drift, "original\n").unwrap();
    let drift_arg = drift.to_str().unwrap().to_owned();
    let drifted = Arc::new(AtomicBool::new(false));
    let paused_drifted = Arc::clone(&drifted);
    let mut drift_helper = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::BeforeStage, move || {
            paused_drifted.store(write_provenance(&drift_arg, "changed"), Ordering::SeqCst);
        }),
    );
    starts(
        drift_helper.request(&prepare_command(
            "metadata-drift",
            &sha256_hex("original\n"),
            "drift.txt",
            "replacement\n",
        )),
        "prepared metadata-drift ",
    );
    let drift_commit = drift_helper.request("commit metadata-drift");
    if drifted.load(Ordering::SeqCst) {
        assert_eq!(drift_commit, "error conflict");
    } else {
        starts(drift_commit, "committed metadata-drift ");
        assert_eq!(drift_helper.request("finalize metadata-drift"), "finalized metadata-drift");
    }
    drift_helper.close();

    let unknown = root.join("unknown.txt");
    fs::write(&unknown, "original\n").unwrap();
    run("/usr/bin/xattr", &["-w", "user.aiden-test", "value", unknown.to_str().unwrap()]);
    let mut unknown_helper = Helper::start(&root, MutatorTestHooks::default());
    assert_eq!(
        unknown_helper.request(&prepare_command(
            "metadata-unknown",
            &sha256_hex("original\n"),
            "unknown.txt",
            "replacement\n",
        )),
        "error conflict"
    );
    unknown_helper.close();

    let acl = root.join("acl.txt");
    fs::write(&acl, "original\n").unwrap();
    let acl_arg = acl.to_str().unwrap().to_owned();
    run("/bin/chmod", &["+a", "everyone deny delete", &acl_arg]);
    let checked = std::panic::catch_unwind(|| {
        let mut acl_helper = Helper::start(&root, MutatorTestHooks::default());
        assert_eq!(
            acl_helper.request(&prepare_command("metadata-acl", &sha256_hex("original\n"), "acl.txt", "replacement\n")),
            "error conflict"
        );
        acl_helper.close();
    });
    run("/bin/chmod", &["-N", &acl_arg]);
    if let Err(panic) = checked {
        std::panic::resume_unwind(panic);
    }
}

/// ts: Linux metadata policy preserves user xattrs and rejects xattr drift
#[test]
fn linux_metadata_policy_preserves_user_xattrs_and_rejects_xattr_drift() {
    if !cfg!(target_os = "linux") {
        // TS: t.skip("Linux xattr semantics are covered only on Linux.")
        return;
    }
    let (_dir, root) = fixture("aiden-file-mutator-linux-metadata-");
    let ordinary = root.join("ordinary.txt");
    fs::write(&ordinary, "original\n").unwrap();
    set_linux_user_xattr(&ordinary, "fixture-value");

    let mut ordinary_helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        ordinary_helper.request(&prepare_command(
            "linux-metadata-ordinary",
            &sha256_hex("original\n"),
            "ordinary.txt",
            "replacement\n",
        )),
        "prepared linux-metadata-ordinary ",
    );
    starts(ordinary_helper.request("commit linux-metadata-ordinary"), "committed linux-metadata-ordinary ");
    assert_eq!(ordinary_helper.request("finalize linux-metadata-ordinary"), "finalized linux-metadata-ordinary");
    assert_eq!(read_linux_user_xattr(&ordinary), "fixture-value");
    ordinary_helper.close();

    let drift = root.join("drift.txt");
    fs::write(&drift, "original\n").unwrap();
    set_linux_user_xattr(&drift, "before");
    let paused_drift = drift.clone();
    let mut drift_helper = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::BeforeStage, move || set_linux_user_xattr(&paused_drift, "changed")),
    );
    starts(
        drift_helper.request(&prepare_command(
            "linux-metadata-drift",
            &sha256_hex("original\n"),
            "drift.txt",
            "replacement\n",
        )),
        "prepared linux-metadata-drift ",
    );
    assert_eq!(drift_helper.request("commit linux-metadata-drift"), "error conflict");
    assert_eq!(read(&drift), "original\n");
    assert_eq!(read_linux_user_xattr(&drift), "changed");
    drift_helper.close();
}

/// The env var a re-executed case reads to act as the uid-dropped helper process
/// (TS `startHelper(t, root, testingBinary, {}, 65534, 65534)`).
const CHILD_HELPER_SOCKET: &str = "AIDEN_FILE_MUTATOR_TEST_CHILD_SOCKET";
const CHILD_HELPER_ROOT: &str = "AIDEN_FILE_MUTATOR_TEST_CHILD_ROOT";

/// When this process is the re-executed helper, serves the production helper over the socket and
/// returns true.
fn serve_as_child_helper() -> bool {
    let env = aiden_core::EnvSnapshot::capture_all();
    let (Some(socket), Some(root)) = (env.get(CHILD_HELPER_SOCKET), env.get(CHILD_HELPER_ROOT)) else {
        return false;
    };
    let (socket, root) = (socket.to_owned(), root.to_owned());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async move {
        let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
        let (input, output) = stream.into_split();
        let (device, inode) = root_identity(Path::new(&root));
        serve_mutator_streams(root, device, inode, MutatorTestHooks::default(), input, output).await.unwrap();
    });
    true
}

/// A helper running as `uid`/`gid` in a separate process.
struct ChildHelper {
    lines: std::io::Lines<std::io::BufReader<std::os::unix::net::UnixStream>>,
    writer: std::os::unix::net::UnixStream,
    child: std::process::Child,
    _socket_dir: tempfile::TempDir,
}

impl ChildHelper {
    fn start(case: &str, root: &Path, uid: u32, gid: u32) -> Self {
        use std::io::BufRead as _;
        use std::os::unix::process::CommandExt as _;
        let socket_dir = tempfile::tempdir().unwrap();
        chmod(socket_dir.path(), 0o777);
        let socket = socket_dir.path().join("helper.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        chmod(&socket, 0o777);
        let child = Command::new(std::env::current_exe().unwrap())
            .args([case, "--exact", "--test-threads=1"])
            .env(CHILD_HELPER_SOCKET, &socket)
            .env(CHILD_HELPER_ROOT, root)
            .uid(uid)
            .gid(gid)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (stream, _) = listener.accept().unwrap();
        let writer = stream.try_clone().unwrap();
        let mut lines = std::io::BufReader::new(stream).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "ready");
        Self { lines, writer, child, _socket_dir: socket_dir }
    }

    fn request(&mut self, command: &str) -> String {
        use std::io::Write as _;
        self.writer.write_all(format!("{command}\n").as_bytes()).unwrap();
        self.lines.next().unwrap().unwrap()
    }

    fn close(mut self) {
        assert_eq!(self.request("close"), "ok");
        assert!(self.child.wait().unwrap().success());
    }
}

fn is_root() -> bool {
    run("/usr/bin/id", &["-u"]).trim() == "0"
}

const SELINUX_CASE: &str =
    "subagent_file_mutator::enforcing_selinux_preserves_a_non_default_label_when_ownership_matches";

/// ts: enforcing SELinux preserves a non-default label when ownership matches
#[test]
fn enforcing_selinux_preserves_a_non_default_label_when_ownership_matches() {
    if serve_as_child_helper() {
        return;
    }
    if !cfg!(target_os = "linux") || !is_root() {
        // TS: t.skip("Root on an enforcing SELinux host is required.")
        return;
    }
    let Ok(enforcement) = Command::new("/usr/sbin/getenforce").output() else {
        // TS: t.skip("An enforcing SELinux host is required.")
        return;
    };
    if String::from_utf8_lossy(&enforcement.stdout).trim() != "Enforcing" {
        return;
    }
    let (_dir, root) = fixture("aiden-file-mutator-selinux-metadata-");
    let ordinary = root.join("labelled.txt");
    fs::write(&ordinary, "original\n").unwrap();
    let (root_arg, ordinary_arg) = (root.to_str().unwrap(), ordinary.to_str().unwrap());
    run("/bin/chown", &["-R", "65534:65534", root_arg]);
    run("/bin/chmod", &["700", root_arg]);
    run("/usr/bin/chcon", &["-t", "bin_t", ordinary_arg]);
    let mut helper = ChildHelper::start(SELINUX_CASE, &root, 65534, 65534);
    starts(
        helper.request(&prepare_command("selinux-label", &sha256_hex("original\n"), "labelled.txt", "replacement\n")),
        "prepared selinux-label ",
    );
    starts(helper.request("commit selinux-label"), "committed selinux-label ");
    assert_eq!(read(&ordinary), "replacement\n");
    let label = run("/usr/bin/ls", &["-Z", ordinary_arg]);
    assert!(label.contains(":bin_t:"), "{label:?}");
    assert_eq!(helper.request("finalize selinux-label"), "finalized selinux-label");
    helper.close();
}

const CAPABILITY_CASE: &str =
    "subagent_file_mutator::linux_denied_capability_copying_fails_closed_without_changing_the_original";

/// ts: Linux denied capability copying fails closed without changing the original
#[test]
fn linux_denied_capability_copying_fails_closed_without_changing_the_original() {
    if serve_as_child_helper() {
        return;
    }
    if !cfg!(target_os = "linux") || !is_root() {
        // TS: t.skip("Root on a Linux host with file capabilities is required.")
        return;
    }
    let (_dir, root) = fixture("aiden-file-mutator-capability-metadata-");
    let ordinary = root.join("capability.txt");
    fs::write(&ordinary, "original\n").unwrap();
    let (root_arg, ordinary_arg) = (root.to_str().unwrap(), ordinary.to_str().unwrap());
    run("/bin/chown", &["-R", "65534:65534", root_arg]);
    run("/bin/chmod", &["700", root_arg]);
    let set = Command::new("/usr/sbin/setcap").args(["cap_net_bind_service=ep", ordinary_arg]).status();
    if !set.is_ok_and(|status| status.success()) {
        // TS: t.skip("Linux file capabilities are unavailable on this filesystem.")
        return;
    }
    let mut helper = ChildHelper::start(CAPABILITY_CASE, &root, 65534, 65534);
    starts(
        helper.request(&prepare_command(
            "linux-capability",
            &sha256_hex("original\n"),
            "capability.txt",
            "replacement\n",
        )),
        "prepared linux-capability ",
    );
    assert_eq!(helper.request("commit linux-capability"), "error io_failed");
    assert_eq!(read(&ordinary), "original\n");
    let capability = run("/usr/sbin/getcap", &[ordinary_arg]);
    assert!(capability.contains("cap_net_bind_service=ep"), "{capability:?}");
    helper.close();
}

/// ts: moving a prepared parent directory makes commit roll back
#[test]
fn moving_a_prepared_parent_directory_makes_commit_roll_back() {
    let (_dir, root) = fixture("aiden-file-mutator-parent-race-");
    let directory = root.join("src");
    let moved = root.join("moved-src");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("file.txt"), "original\n").unwrap();
    let (paused_directory, paused_moved) = (directory.clone(), moved.clone());
    let mut helper = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::BeforeInstall, move || fs::rename(&paused_directory, &paused_moved).unwrap()),
    );
    starts(
        helper.request(&prepare_command("parent-race", &sha256_hex("original\n"), "src/file.txt", "authorized\n")),
        "prepared parent-race ",
    );
    assert_eq!(helper.request("commit parent-race"), "error conflict");
    assert_eq!(read(moved.join("file.txt")), "original\n");
    assert!(is_missing(&directory.join("file.txt")));
    no_helper_files(&moved);
    helper.close();
}

/// ts: replacing the pinned workspace root invalidates commit
#[test]
fn replacing_the_pinned_workspace_root_invalidates_commit() {
    let (_dir, outer) = fixture("aiden-file-mutator-root-race-");
    let root = outer.join("workspace");
    let moved = outer.join("moved-workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file.txt"), "original\n").unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    starts(
        helper.request(&prepare_command("root-race", &sha256_hex("original\n"), "file.txt", "authorized\n")),
        "prepared root-race ",
    );
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file.txt"), "external\n").unwrap();
    assert_eq!(helper.request("commit root-race"), "error conflict");
    assert_eq!(read(root.join("file.txt")), "external\n");
    assert_eq!(read(moved.join("file.txt")), "original\n");
    helper.close();
}

/// ts: two absent prepares cannot overwrite the winning create
#[test]
fn two_absent_prepares_cannot_overwrite_the_winning_create() {
    let (_dir, root) = fixture("aiden-file-mutator-create-race-");
    let mut first = Helper::start(&root, MutatorTestHooks::default());
    let mut second = Helper::start(&root, MutatorTestHooks::default());
    starts(first.request(&prepare_command("first", "absent", "new.txt", "first\n")), "prepared first ");
    starts(second.request(&prepare_command("second", "absent", "new.txt", "second\n")), "prepared second ");
    starts(first.request("commit first"), "committed first ");
    assert_eq!(second.request("commit second"), "error conflict");
    assert_eq!(read(root.join("new.txt")), "first\n");
    first.close();
    second.close();
}

/// ts: a crash after replacement leaves the new target and old recovery intact
#[test]
fn a_crash_after_replacement_leaves_the_new_target_and_old_recovery_intact() {
    let (_dir, root) = fixture("aiden-file-mutator-crash-");
    let target = root.join("file.txt");
    fs::write(&target, "original\n").unwrap();
    let mut helper = Helper::start(&root, crash_at(MutatorCheckpoint::AfterInstall));
    starts(
        helper.request(&prepare_command("crash-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
        "prepared crash-1 ",
    );
    request_until_killed(&mut helper, "commit crash-1");
    assert_eq!(read(&target), "replacement\n");
    let recovery_names: Vec<String> =
        names(&root).into_iter().filter(|name| name.starts_with(".aiden-subagent-file-")).collect();
    assert_eq!(recovery_names.len(), 1);
    assert!(recovery_pattern("crash-1").is_match(&recovery_names[0]), "{recovery_names:?}");
    assert_eq!(read(root.join(&recovery_names[0])), "original\n");
}

/// ts: a crash ${edge} leaves the old file and a fresh helper can still change it
#[test]
fn a_crash_before_commit_edges_leaves_the_old_file_and_a_fresh_helper_can_still_change_it() {
    // TS registers one test per edge: "before staging" and "after staging, before the rename".
    for pause in [MutatorCheckpoint::BeforeStage, MutatorCheckpoint::BeforeInstall] {
        let (_dir, root) = fixture("aiden-file-mutator-precommit-crash-");
        let target = root.join("file.txt");
        fs::write(&target, "original\n").unwrap();
        let mut helper = Helper::start(&root, crash_at(pause));
        starts(
            helper.request(&prepare_command("precommit-1", &sha256_hex("original\n"), "file.txt", "replacement\n")),
            "prepared precommit-1 ",
        );
        request_until_killed(&mut helper, "commit precommit-1");
        assert_eq!(read(&target), "original\n", "{pause:?}");

        let mut restarted = Helper::start(&root, MutatorTestHooks::default());
        starts(
            restarted.request(&prepare_command("precommit-2", &sha256_hex("original\n"), "file.txt", "second\n")),
            "prepared precommit-2 ",
        );
        starts(restarted.request("commit precommit-2"), "committed precommit-2 ");
        assert_eq!(read(&target), "second\n", "{pause:?}");
    }
}

/// ts: multiple crash recoveries remain attributable to request and parent path
#[test]
fn multiple_crash_recoveries_remain_attributable_to_request_and_parent_path() {
    let (_dir, root) = fixture("aiden-file-mutator-multi-crash-");
    let (alpha, beta) = (root.join("alpha"), root.join("beta"));
    fs::create_dir(&alpha).unwrap();
    fs::create_dir(&beta).unwrap();
    fs::write(alpha.join("file.txt"), "alpha-original\n").unwrap();
    fs::write(beta.join("file.txt"), "beta-original\n").unwrap();
    let mut alpha_helper = Helper::start(&root, crash_at(MutatorCheckpoint::AfterInstall));
    let mut beta_helper = Helper::start(&root, crash_at(MutatorCheckpoint::AfterInstall));
    starts(
        alpha_helper.request(&prepare_command(
            "orphan-alpha",
            &sha256_hex("alpha-original\n"),
            "alpha/file.txt",
            "alpha-replacement\n",
        )),
        "prepared orphan-alpha ",
    );
    starts(
        beta_helper.request(&prepare_command(
            "orphan-beta",
            &sha256_hex("beta-original\n"),
            "beta/file.txt",
            "beta-replacement\n",
        )),
        "prepared orphan-beta ",
    );
    request_until_killed(&mut alpha_helper, "commit orphan-alpha");
    request_until_killed(&mut beta_helper, "commit orphan-beta");
    let alpha_recovery =
        names(&alpha).into_iter().find(|name| recovery_pattern("orphan-alpha").is_match(name)).expect("alpha recovery");
    let beta_recovery =
        names(&beta).into_iter().find(|name| recovery_pattern("orphan-beta").is_match(name)).expect("beta recovery");
    assert_eq!(read(alpha.join(&alpha_recovery)), "alpha-original\n");
    assert_eq!(read(beta.join(&beta_recovery)), "beta-original\n");
    assert_eq!(read(alpha.join("file.txt")), "alpha-replacement\n");
    assert_eq!(read(beta.join("file.txt")), "beta-replacement\n");
}

/// ts: fixed input bounds reject oversized content and non-normal paths
#[test]
fn fixed_input_bounds_reject_oversized_content_and_non_normal_paths() {
    let (_dir, root) = fixture("aiden-file-mutator-bounds-");
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    assert_eq!(helper.request(&prepare_command("dotdot", "absent", "a/../b", "value")), "error invalid_input");
    assert_eq!(helper.request(&prepare_command("empty-part", "absent", "a//b", "value")), "error invalid_input");
    assert_eq!(
        helper.request(&prepare_command("too-large", "absent", "large.txt", &"x".repeat(200_001))),
        "error invalid_input"
    );
    let response = helper.request(&"x".repeat(275_001));
    assert_eq!(response, "error invalid_input");
    assert!(response.len() < 64);
    helper.close();
}

/// `spawn(productionBinary, ["serve", "--root", root, "--device", device, "--inode", inode])`: the
/// startup result and everything written to stdout.
fn serve_startup(root: &Path, device: &str, inode: &str) -> (bool, Vec<u8>) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (stdout, mut reader) = tokio::io::duplex(1024);
        let served = serve_mutator_streams(
            root.to_str().unwrap().to_owned(),
            device.to_owned(),
            inode.to_owned(),
            MutatorTestHooks::default(),
            tokio::io::empty(),
            stdout,
        )
        .await;
        let mut written = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut written).await.unwrap();
        (served.is_ok(), written)
    })
}

/// ts: startup refuses a root whose pinned identity does not match
#[test]
fn startup_refuses_a_root_whose_pinned_identity_does_not_match() {
    let (_dir, root) = fixture("aiden-file-mutator-root-");
    let (device, inode) = root_identity(&root);
    let wrong_inode = (inode.parse::<u128>().unwrap() + 1).to_string();
    let (started, stdout) = serve_startup(&root, &device, &wrong_inode);
    assert!(!started);
    assert_eq!(stdout, b"");
}

/// ts: startup rejects non-canonical or overflowing identity numbers
#[test]
fn startup_rejects_non_canonical_or_overflowing_identity_numbers() {
    let (_dir, root) = fixture("aiden-file-mutator-invalid-identity-");
    let (_, inode) = root_identity(&root);
    for invalid_device in ["+1", " 1", "18446744073709551616"] {
        let (started, stdout) = serve_startup(&root, invalid_device, &inode);
        assert!(!started, "{invalid_device:?}");
        assert_eq!(stdout, b"", "{invalid_device:?}");
    }
}

/// ts: read-html rejects multiply-linked guidance and link changes after open
#[test]
fn read_html_rejects_multiply_linked_guidance_and_link_changes_after_open() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (_dir, root) = fixture("aiden-read-guidance-links-");
    let (_outside_dir, outside) = fixture("aiden-outside-guidance-");
    let secret = outside.join("secret");
    let target = root.join("AGENTS.md");
    fs::write(&secret, "PRIVATE").unwrap();
    fs::hard_link(&secret, &target).unwrap();
    let mut helper = Helper::start(&root, MutatorTestHooks::default());
    assert_eq!(helper.request(&format!("read-html linked {}", encoded("AGENTS.md"))), "error conflict");
    helper.close();
    fs::remove_file(&target).unwrap();
    fs::write(&target, "SAFE").unwrap();
    let (opened_target, new_link) = (target.clone(), outside.join("new-link"));
    let mut racing = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::AfterHtmlOpen, move || fs::hard_link(&opened_target, &new_link).unwrap()),
    );
    assert_eq!(racing.request(&format!("read-html raced {}", encoded("AGENTS.md"))), "error conflict");
    racing.close();
}

/// ts: read-html rejects a hard-link replacement before descriptor open
#[test]
fn read_html_rejects_a_hard_link_replacement_before_descriptor_open() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (_dir, root) = fixture("aiden-read-guidance-swap-");
    let (_outside_dir, outside) = fixture("aiden-guidance-secret-");
    fs::create_dir(root.join("nested")).unwrap();
    let target = root.join("nested/AGENTS.md");
    let secret = outside.join("secret");
    fs::write(&target, "SAFE").unwrap();
    fs::write(&secret, "PRIVATE").unwrap();
    let (walked_target, walked_secret) = (target.clone(), secret.clone());
    let mut helper = Helper::start(
        &root,
        pause_at(MutatorCheckpoint::DuringHtmlRead, move || {
            fs::remove_file(&walked_target).unwrap();
            fs::hard_link(&walked_secret, &walked_target).unwrap();
        }),
    );
    assert_eq!(helper.request(&format!("read-html swapped {}", encoded("nested/AGENTS.md"))), "error conflict");
    helper.close();
}
