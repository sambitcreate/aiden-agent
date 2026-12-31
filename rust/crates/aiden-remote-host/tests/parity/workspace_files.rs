//! port-of: main/services/workspace-files.test.ts
//!
//! The TS cases replace `fs.stat`/`fs.open` to change a file between two steps; here the same
//! steps are the reader's and the index's own interleaving points.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_remote_host::workspace_files::{
    FileIdentity, MAX_WAITING_BATCHES, MetadataBudget, RecoveryUse, TargetPredicate, WorkspaceFileDocument,
    WorkspaceFileError, WorkspaceFileErrorCode, WorkspaceFileIndex, WorkspaceFileIndexOptions, WorkspaceFileKind,
    WorkspaceFileReadHooks, WorkspaceFileWriteHooks, WorkspaceFileWriteOptions, WorkspaceFileWriteTarget,
    has_workspace_git_segment, list_workspace_directory, list_workspace_files, list_workspace_files_with,
    read_workspace_file, read_workspace_file_observed, resolve_workspace_file_for_reveal,
    write_workspace_file_installing,
};
use aiden_tools::coding::is_protected_agent_config_path;
use aiden_worktrees::file_io::capture_managed_worktree_root_identity;
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new().prefix("aiden-files-test-").tempdir().expect("a folder");
    let root = fs::canonicalize(dir.path()).expect("its real path");
    (dir, root)
}

fn write(root: &Path, name: &str, content: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
    fs::write(path, content).expect("a file");
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).expect("a readable file")
}

fn names(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .expect("a folder")
        .map(|entry| entry.expect("an entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn recovery_files(root: &Path) -> Vec<String> {
    names(root).into_iter().filter(|name| name.contains("aiden-recovery")).collect()
}

fn read(root: &Path, path: &str) -> WorkspaceFileDocument {
    read_workspace_file(root, path, None, None).expect("a readable document")
}

fn read_error(root: &Path, path: &str) -> String {
    read_workspace_file(root, path, None, None).expect_err("a refused read").message
}

fn save(
    root: &Path,
    path: &str,
    content: &str,
    version: &str,
    hooks: WorkspaceFileWriteHooks,
) -> Result<WorkspaceFileDocument, WorkspaceFileError> {
    write_workspace_file_installing(root, path, content, version, Some(&hooks), None).map(|(document, _)| document)
}

fn recovery(use_: RecoveryUse) -> WorkspaceFileWriteHooks {
    WorkspaceFileWriteHooks { recovery_use: Some(Arc::new(move |_| use_)), ..WorkspaceFileWriteHooks::default() }
}

fn paths(index: &WorkspaceFileIndex) -> Vec<&str> {
    index.entries.iter().map(|entry| entry.path.as_str()).collect()
}

fn kind_of(index: &WorkspaceFileIndex, path: &str) -> Option<WorkspaceFileKind> {
    index.entries.iter().find(|entry| entry.path == path).map(|entry| entry.kind)
}

/// ts: workspace file index stays bounded to the workspace and skips generated directories
#[test]
fn workspace_file_index_stays_bounded_to_the_workspace_and_skips_generated_directories() {
    let (_root, root) = workspace();
    let (_outside, outside) = workspace();
    write(&root, "src/index.ts", "export {};\n");
    write(&root, "node_modules/ignored.js", "ignored\n");
    write(&outside, "secret.txt", "secret\n");
    symlink(outside.join("secret.txt"), root.join("escape.txt")).expect("a link");

    let index = list_workspace_files(&root).expect("an index");
    assert!(paths(&index).contains(&"src/index.ts"));
    assert!(!paths(&index).iter().any(|path| path.contains("node_modules")));
    assert_eq!(kind_of(&index, "escape.txt"), Some(WorkspaceFileKind::Symlink));
    assert!(read_error(&root, "escape.txt").contains("outside the workspace"));
}

/// ts: workspace file index cannot starve root files behind a large early directory
#[test]
fn workspace_file_index_cannot_starve_root_files_behind_a_large_early_directory() {
    let (_root, root) = workspace();
    write(&root, ".build/ignored.swiftmodule", "generated\n");
    write(&root, "package.json", "{}\n");
    fs::create_dir(root.join(".archive")).expect("a folder");
    for entry in 0..4_100 {
        fs::write(root.join(format!(".archive/entry-{entry:04}.txt")), "").expect("a file");
    }
    let index = list_workspace_files(&root).expect("an index");
    assert!(index.truncated);
    assert_eq!(index.entries.len(), 4_000);
    assert!(paths(&index).contains(&"package.json"));
    assert!(!paths(&index).iter().any(|path| path.starts_with(".build/")));
}

/// ts: workspace editor saves only the version the user opened
#[test]
fn workspace_editor_saves_only_the_version_the_user_opened() {
    let (_root, root) = workspace();
    write(&root, "notes.txt", "first\n");
    let opened = read(&root, "notes.txt");
    let saved = save(&root, "notes.txt", "second\n", &opened.version, WorkspaceFileWriteHooks::default())
        .expect("a save of the opened version");
    assert_eq!(saved.content, "second\n");
    if cfg!(target_os = "macos") {
        assert_eq!(saved.warning, None);
    }
    assert_eq!(text(&root.join("notes.txt")), "second\n");

    write(&root, "notes.txt", "external\n");
    let stale = save(&root, "notes.txt", "stale\n", &saved.version, WorkspaceFileWriteHooks::default())
        .expect_err("a stale save");
    assert!(stale.message.contains("changed on disk"), "{stale}");
    assert_eq!(text(&root.join("notes.txt")), "external\n");
}

/// ts: workspace editor preserves permission bits across atomic replacement
#[test]
fn workspace_editor_preserves_permission_bits_across_atomic_replacement() {
    let (_root, root) = workspace();
    write(&root, "shared.txt", "opened\n");
    let file = root.join("shared.txt");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).expect("permissions");
    let opened = read(&root, "shared.txt");
    save(&root, "shared.txt", "saved\n", &opened.version, recovery(RecoveryUse::Clear)).expect("a save");
    assert_eq!(fs::metadata(&file).expect("the file").mode() & 0o7777, 0o664);
}

/// ts: workspace editor preserves an external save that races atomic replacement
#[test]
fn workspace_editor_preserves_an_external_save_that_races_atomic_replacement() {
    let (_root, root) = workspace();
    write(&root, "notes.txt", "opened\n");
    let opened = read(&root, "notes.txt");
    let file = root.join("notes.txt");
    let external = file.clone();
    let hooks = WorkspaceFileWriteHooks {
        before_displace: Some(Arc::new(move || fs::write(&external, "external save\n").expect("an external save"))),
        ..WorkspaceFileWriteHooks::default()
    };
    let error = save(&root, "notes.txt", "aiden draft\n", &opened.version, hooks).expect_err("a raced save");
    assert_eq!(error.code, WorkspaceFileErrorCode::ChangedOnDisk);
    assert_eq!(text(&file), "external save\n");
    assert!(recovery_files(&root).is_empty());
}

/// ts: workspace editor retains an inode still open in another process
#[test]
fn workspace_editor_retains_an_inode_still_open_in_another_process() {
    let (_root, root) = workspace();
    write(&root, "notes.txt", "opened\n");
    let file = root.join("notes.txt");
    let opened = read(&root, "notes.txt");
    let mut external = File::options().read(true).write(true).open(&file).expect("another app's descriptor");

    let saved =
        save(&root, "notes.txt", "aiden draft\n", &opened.version, recovery(RecoveryUse::Open)).expect("a save");
    assert!(saved.warning.unwrap_or_default().contains("still had the previous file open"));
    assert_eq!(text(&file), "aiden draft\n");
    let recovered = recovery_files(&root);
    assert_eq!(recovered.len(), 1);
    external.set_len(0).expect("a truncate");
    external.seek(SeekFrom::Start(0)).expect("a seek");
    external.write_all(b"external descriptor write\n").expect("a write");
    assert_eq!(text(&root.join(&recovered[0])), "external descriptor write\n");
}

/// ts: workspace editor retains a displaced inode written and closed before inspection
#[test]
fn workspace_editor_retains_a_displaced_inode_written_and_closed_before_inspection() {
    let (_root, root) = workspace();
    write(&root, "notes.txt", "opened\n");
    let file = root.join("notes.txt");
    let opened = read(&root, "notes.txt");
    let external = Mutex::new(Some(File::options().write(true).open(&file).expect("another app's descriptor")));
    let hooks = WorkspaceFileWriteHooks {
        before_recovery_cleanup: Some(Arc::new(move |_| {
            let mut external = external.lock().expect("the descriptor").take().expect("one cleanup");
            external.set_len(0).expect("a truncate");
            external.write_all(b"external closed write\n").expect("a write");
        })),
        ..recovery(RecoveryUse::Clear)
    };
    let saved = save(&root, "notes.txt", "aiden draft\n", &opened.version, hooks).expect("a save");
    assert!(saved.warning.unwrap_or_default().contains("wrote to the previous file"));
    let recovered = recovery_files(&root);
    assert_eq!(recovered.len(), 1);
    assert_eq!(text(&root.join(&recovered[0])), "external closed write\n");
}

/// ts: workspace editor rejects traversal and binary files
#[test]
fn workspace_editor_rejects_traversal_and_binary_files() {
    let (_root, root) = workspace();
    write(&root, "binary.dat", [1, 0, 2]);
    assert!(read_error(&root, "../outside.txt").contains("outside the workspace"));
    assert!(read_error(&root, "binary.dat").contains("binary"));
}

/// Reads `growing.txt` while it grows to `size` bytes right after its path was checked.
fn read_while_growing(root: &Path, size: usize, max_bytes: Option<u64>) -> WorkspaceFileError {
    write(root, "growing.txt", "small");
    let grow = || write(root, "growing.txt", "x".repeat(size));
    let hooks = WorkspaceFileReadHooks { after_path_stat: Some(&grow), ..WorkspaceFileReadHooks::default() };
    let error = read_workspace_file_observed(root, "growing.txt", None, max_bytes, &hooks).expect_err("a refused read");
    assert_eq!(fs::metadata(root.join("growing.txt")).expect("the file").len(), size as u64, "the file grew");
    error
}

/// ts: workspace editor rejects a file that grows after the pathname size check
#[test]
fn workspace_editor_rejects_a_file_that_grows_after_the_pathname_size_check() {
    let (_root, root) = workspace();
    let error = read_while_growing(&root, 1_500_001, None);
    assert!(error.message.contains("too large to edit"), "{error}");
}

/// ts: a caller's tighter byte limit holds even when the file grows after the pathname stat
#[test]
fn a_callers_tighter_byte_limit_holds_even_when_the_file_grows_after_the_pathname_stat() {
    let (_root, root) = workspace();
    write(&root, "fits.txt", "x".repeat(1024));
    write(&root, "big.txt", "x".repeat(1025));
    assert_eq!(read_workspace_file(&root, "fits.txt", None, Some(1024)).expect("a file at the limit").size, 1024);
    let big = read_workspace_file(&root, "big.txt", None, Some(1024)).expect_err("a file over the limit");
    assert!(big.message.contains("too large"), "{big}");
    let grown = read_while_growing(&root, 4096, Some(1024));
    assert!(grown.message.contains("too large"), "{grown}");
}

/// ts: workspace editor bounds bytes even when a file grows after descriptor stat
#[test]
fn workspace_editor_bounds_bytes_even_when_a_file_grows_after_descriptor_stat() {
    let (_root, root) = workspace();
    write(&root, "growing.txt", "small");
    // A duplicate descriptor shares the reader's position, so it shows how much was read.
    let observed = std::cell::RefCell::new(None);
    let grow = |file: &File| {
        *observed.borrow_mut() = Some(file.try_clone().expect("a duplicate"));
        write(&root, "growing.txt", "x".repeat(2_000_000));
    };
    let hooks = WorkspaceFileReadHooks { after_open_stat: Some(&grow), ..WorkspaceFileReadHooks::default() };
    let error = read_workspace_file_observed(&root, "growing.txt", None, None, &hooks).expect_err("a refused read");
    assert!(error.message.contains("too large to edit"), "{error}");
    let read = observed.borrow_mut().as_mut().expect("the file grew").stream_position().expect("its position");
    assert_eq!(read, 1_500_001, "only the editor budget plus one overflow sentinel is read");
}

/// ts: workspace editor accepts the exact byte limit and rejects one byte over it
#[test]
fn workspace_editor_accepts_the_exact_byte_limit_and_rejects_one_byte_over_it() {
    let (_root, root) = workspace();
    let content = "é".repeat(750_000);
    write(&root, "limit.txt", &content);
    let document = read(&root, "limit.txt");
    assert!(document.content == content);
    assert_eq!(document.size, 1_500_000);
    write(&root, "limit.txt", format!("{content}x"));
    assert!(read_error(&root, "limit.txt").contains("too large to edit"));
}

/// ts: workspace editor still follows a stable symlink to a file inside the workspace
#[test]
fn workspace_editor_still_follows_a_stable_symlink_to_a_file_inside_the_workspace() {
    let (_root, root) = workspace();
    write(&root, "target.txt", "linked content\n");
    symlink("target.txt", root.join("linked.txt")).expect("a link");
    let document = read(&root, "linked.txt");
    assert_eq!(document.path, "linked.txt");
    assert_eq!(document.content, "linked content\n");
}

/// ts: lazy directory scan rejects a directory symlink
#[test]
fn lazy_directory_scan_rejects_a_directory_symlink() {
    let (_root, root) = workspace();
    let (_outside, outside) = workspace();
    write(&outside, "secret", "private");
    symlink(&outside, root.join("child")).expect("a link");
    assert!(list_workspace_directory(&root, "child", None).is_err());
}

/// ts: lazy directory scan includes files at the legacy depth boundary
#[test]
fn lazy_directory_scan_includes_files_at_the_legacy_depth_boundary() {
    let (_root, root) = workspace();
    let directory = vec!["a"; 20].join("/");
    write(&root, &format!("{directory}/last.txt"), "last");
    let index = list_workspace_directory(&root, &directory, None).expect("the deepest folder");
    assert_eq!(index.entries[0].name, "last.txt");
}

/// ts: lazy listing preserves supplied root and directory identities across replacement
#[test]
fn lazy_listing_preserves_supplied_root_and_directory_identities_across_replacement() {
    let (parent, _) = workspace();
    let root = fs::canonicalize(parent.path()).expect("its real path").join("root");
    fs::create_dir_all(root.join("inside")).expect("folders");
    let root_identity = capture_managed_worktree_root_identity(&root).expect("the root's identity");
    let inside = fs::metadata(root.join("inside")).expect("the folder");
    let (device, inode) = (inside.dev().to_string(), inside.ino().to_string());
    list_workspace_directory(&root, "inside", Some((&root_identity, (&device, &inode)))).expect("the same folder");

    fs::rename(root.join("inside"), root.join("original")).expect("a move");
    write(&root, "inside/private.txt", "private");
    assert!(list_workspace_directory(&root, "inside", Some((&root_identity, (&device, &inode)))).is_err());

    fs::remove_dir_all(root.join("inside")).expect("a removal");
    fs::rename(root.join("original"), root.join("inside")).expect("a move back");
    fs::rename(&root, root.with_file_name("root-original")).expect("a moved root");
    write(&root, "private.txt", "private");
    let whole = (root_identity.device.as_str(), root_identity.inode.as_str());
    assert!(list_workspace_directory(&root, "", Some((&root_identity, whole))).is_err());
}

/// rust-only: a case main had until v0.75.0, "Linux recovery inspection detects current-user open descriptors"
#[test]
#[cfg(target_os = "linux")]
fn linux_recovery_inspection_detects_current_user_open_descriptors() {
    use aiden_remote_host::workspace_files::linux_recovery_use;
    let (_root, root) = workspace();
    write(&root, "recovery.txt", "original");
    let file = root.join("recovery.txt");
    let handle = File::open(&file).expect("a descriptor");
    assert_eq!(linux_recovery_use(&file, Path::new("/proc")), RecoveryUse::Open);
    drop(handle);
    assert_eq!(linux_recovery_use(&file, Path::new("/proc")), RecoveryUse::Clear);
}

/// ts: workspace editor uses native recovery probe to clean clear saves and retain open handles
#[test]
fn workspace_editor_uses_native_recovery_probe_to_clean_clear_saves_and_retain_open_handles() {
    let (_root, root) = workspace();
    write(&root, "native-probe.txt", "initial\n");
    let opened = read(&root, "native-probe.txt");
    let save = |content: &str, version: &str| {
        save(&root, "native-probe.txt", content, version, WorkspaceFileWriteHooks::default()).expect("a save")
    };
    let clean = save("clean\n", &opened.version);
    assert_eq!(clean.warning, None);
    assert_eq!(names(&root).iter().filter(|name| name.starts_with('.')).count(), 0, "{:?}", names(&root));

    let held = OpenOptions::new().read(true).write(true).open(root.join("native-probe.txt")).expect("a handle");
    let kept = save("updated\n", &clean.version);
    let warning = kept.warning.expect("a warning");
    assert!(warning.contains("still had the previous file open"), "{warning}");
    assert_eq!(fs::read_to_string(root.join("native-probe.txt")).expect("the file"), "updated\n");
    assert_eq!(recovery_files(&root).len(), 1);
    drop(held);
}

/// ts: macOS native --check-open probe detects clear and open files, fails closed on symlinks and exit 11, and falls back on exit 12
///
/// Here without the helper, as in a development build; the helper and its exit codes are in
/// `workspace_files/recovery_use.rs`.
#[test]
#[cfg(target_os = "macos")]
fn macos_open_probe_detects_clear_and_open_files_and_fails_closed_on_symlinks_and_folders() {
    use aiden_remote_host::workspace_files::system_recovery_use;
    let (_root, root) = workspace();
    write(&root, "recovery.txt", "original\n");
    let file = root.join("recovery.txt");
    assert_eq!(system_recovery_use(&file), RecoveryUse::Clear);
    let handle = OpenOptions::new().read(true).write(true).open(&file).expect("a handle");
    assert_eq!(system_recovery_use(&file), RecoveryUse::Open);
    drop(handle);
    assert_eq!(system_recovery_use(&file), RecoveryUse::Clear);

    symlink(&file, root.join("recovery-link.txt")).expect("a link");
    assert_eq!(system_recovery_use(&root.join("recovery-link.txt")), RecoveryUse::Unknown);
    fs::create_dir(root.join("subdir")).expect("a folder");
    assert_eq!(system_recovery_use(&root.join("subdir")), RecoveryUse::Unknown);
}

/// ts: workspace indexing overlaps at most four stats and preserves numeric tree ordering
#[test]
fn workspace_indexing_overlaps_at_most_four_stats_and_preserves_numeric_tree_ordering() {
    let (_root, root) = workspace();
    fs::create_dir(root.join("dist")).expect("a folder");
    for name in ["file10.txt", "file2.txt", "file1.txt", "file3.txt", "file4.txt", "src/child.txt"] {
        write(&root, name, name);
    }
    let (active, peak, calls) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    // The first two reads meet, which they only can when reads overlap.
    let meeting = std::sync::Barrier::new(2);
    let stat = |path: &Path| {
        calls.fetch_add(1, Ordering::SeqCst);
        peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        if path.ends_with("file1.txt") || path.ends_with("file2.txt") {
            meeting.wait();
        }
        let metadata = fs::metadata(path);
        active.fetch_sub(1, Ordering::SeqCst);
        metadata
    };
    let options = WorkspaceFileIndexOptions { is_cancelled: None, stat: Some(&stat) };
    let index = list_workspace_files_with(&root, &options).expect("an index");
    assert_eq!(
        paths(&index),
        ["src", "src/child.txt", "file1.txt", "file2.txt", "file3.txt", "file4.txt", "file10.txt"]
    );
    assert_eq!(index.skipped_directories, 1);
    assert!(!index.truncated);
    assert_eq!(calls.into_inner(), 6);
    let peak = peak.into_inner();
    assert!((2..=4).contains(&peak), "peak metadata concurrency: {peak}");
    assert_eq!(active.into_inner(), 0);
}

/// ts: workspace indexing drains its bounded batch on ${failure}
#[test]
fn workspace_indexing_drains_its_bounded_batch_on_failure() {
    for cancel in [true, false] {
        let (_root, root) = workspace();
        for index in 0..12 {
            write(&root, &format!("{index}.txt"), "data");
        }
        let (active, calls, cancelled) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
        let stat = |path: &Path| {
            let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
            active.fetch_add(1, Ordering::SeqCst);
            let result = if first && !cancel {
                Err(std::io::Error::other("metadata unavailable"))
            } else {
                cancelled.fetch_or(first, Ordering::SeqCst);
                fs::metadata(path)
            };
            active.fetch_sub(1, Ordering::SeqCst);
            result
        };
        let is_cancelled = || cancelled.load(Ordering::SeqCst);
        let options = WorkspaceFileIndexOptions { is_cancelled: Some(&is_cancelled), stat: Some(&stat) };
        let error = list_workspace_files_with(&root, &options).expect_err("a stopped index");
        assert!(error.message.contains(if cancel { "cancelled" } else { "metadata unavailable" }), "{error}");
        assert_eq!(active.load(Ordering::SeqCst), 0, "operation must not release ownership before its reads settle");
        let calls = calls.load(Ordering::SeqCst);
        assert!(calls <= 4, "started {calls} metadata operations after failure");
    }
}

/// ts: fresh workspace indexes observe external writes, renames and root replacement
#[test]
fn fresh_workspace_indexes_observe_external_writes_renames_and_root_replacement() {
    let (_parent, parent) = workspace();
    let root = parent.join("root");
    write(&root, "first.txt", "one");
    let sizes = |index: &WorkspaceFileIndex| -> Vec<(String, Option<u64>)> {
        index.entries.iter().map(|entry| (entry.path.clone(), entry.size)).collect()
    };
    assert_eq!(sizes(&list_workspace_files(&root).expect("an index")), [("first.txt".to_owned(), Some(3))]);
    write(&root, "first.txt", "longer external edit");
    fs::rename(root.join("first.txt"), root.join("second.txt")).expect("a rename");
    assert_eq!(sizes(&list_workspace_files(&root).expect("an index")), [("second.txt".to_owned(), Some(20))]);
    fs::rename(&root, parent.join("previous")).expect("a moved root");
    write(&root, "replacement.txt", "new");
    assert_eq!(paths(&list_workspace_files(&root).expect("an index")), ["replacement.txt"]);
}

/// ts: workspace batches preserve depth cutoff and file versus directory symlinks
#[test]
fn workspace_batches_preserve_depth_cutoff_and_file_versus_directory_symlinks() {
    let (_root, root) = workspace();
    write(&root, "source.txt", "data");
    symlink(root.join("source.txt"), root.join("alias.txt")).expect("a link");
    symlink(root.join("missing"), root.join("broken")).expect("a link");
    let mut directory = String::new();
    for _ in 0..22 {
        directory.push_str("nested/");
        write(&root, &format!("{directory}leaf.txt"), "leaf");
    }
    symlink(root.join("nested"), root.join("linked-directory")).expect("a link");
    let index = list_workspace_files(&root).expect("an index");
    assert!(index.truncated);
    assert_eq!(index.entries.iter().filter(|entry| entry.name == "leaf.txt").count(), 20);
    assert_eq!(index.entries.iter().map(|entry| entry.depth).max(), Some(20));
    assert_eq!(kind_of(&index, "alias.txt"), Some(WorkspaceFileKind::File));
    assert_eq!(index.entries.iter().find(|entry| entry.path == "alias.txt").and_then(|entry| entry.size), Some(4));
    assert_eq!(kind_of(&index, "broken"), Some(WorkspaceFileKind::Symlink));
    assert_eq!(kind_of(&index, "linked-directory"), Some(WorkspaceFileKind::Symlink));
    assert!(!paths(&index).iter().any(|path| path.starts_with("linked-directory/")));
}

/// Runs `then` while one request holds the whole metadata budget, and returns what that request
/// answered. `then` gets the sender that lets it finish.
fn while_budget_is_held(
    budget: &MetadataBudget,
    then: impl FnOnce(mpsc::Sender<()>),
) -> Result<Vec<i32>, WorkspaceFileError> {
    let (started, entered) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    std::thread::scope(|scope| {
        let active = scope.spawn(|| {
            let inspect = |value: &i32| {
                started.send(()).expect("the case is listening");
                held.lock().expect("the gate").recv().ok();
                Ok(*value)
            };
            budget.map(&[1], &inspect, None)
        });
        entered.recv().expect("the holder started");
        then(release);
        active.join().expect("the holder")
    })
}

/// ts: queued metadata cancels promptly without releasing another request's active budget
#[test]
fn queued_metadata_cancels_promptly_without_releasing_another_requests_active_budget() {
    let budget = MetadataBudget::default();
    let next_started = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let mut next = None;
        let active = while_budget_is_held(&budget, |release| {
            let (cancelled_calls, polls) = (AtomicUsize::new(0), AtomicUsize::new(0));
            // Cancelled once it has queued: its first look is the admission check itself.
            let is_cancelled = || polls.fetch_add(1, Ordering::SeqCst) > 1;
            let inspect = |value: &i32| {
                cancelled_calls.fetch_add(1, Ordering::SeqCst);
                Ok(*value)
            };
            let error = budget.map(&[2], &inspect, Some(&is_cancelled)).expect_err("a cancelled request");
            assert!(error.message.contains("cancelled"), "{error}");
            assert_eq!(cancelled_calls.into_inner(), 0);
            next = Some(scope.spawn(|| {
                let inspect = |value: &i32| {
                    next_started.store(true, Ordering::SeqCst);
                    Ok(*value)
                };
                budget.map(&[3], &inspect, None)
            }));
            assert!(!next_started.load(Ordering::SeqCst));
            drop(release);
        });
        assert_eq!(active, Ok(vec![1]));
        assert_eq!(next.expect("the next request").join().expect("the next request"), Ok(vec![3]));
    });
}

/// ts: metadata admission bounds its waiting queue and recovers after queued cancellation
#[test]
fn metadata_admission_bounds_its_waiting_queue_and_recovers_after_queued_cancellation() {
    let budget = MetadataBudget::default();
    let (cancelled, waiting_calls) = (AtomicBool::new(false), AtomicUsize::new(0));
    let queued = AtomicUsize::new(0);
    while_budget_is_held(&budget, |release| {
        std::thread::scope(|scope| {
            let requests: Vec<_> = (0..MAX_WAITING_BATCHES)
                .map(|_| {
                    scope.spawn(|| {
                        let polls = AtomicUsize::new(0);
                        let is_cancelled = || {
                            // The second look happens once the request is in the queue.
                            if polls.fetch_add(1, Ordering::SeqCst) == 1 {
                                queued.fetch_add(1, Ordering::SeqCst);
                            }
                            cancelled.load(Ordering::SeqCst)
                        };
                        let inspect = |value: &i32| {
                            waiting_calls.fetch_add(1, Ordering::SeqCst);
                            Ok(*value)
                        };
                        budget.map(&[2], &inspect, Some(&is_cancelled))
                    })
                })
                .collect();
            while queued.load(Ordering::SeqCst) < MAX_WAITING_BATCHES {
                std::thread::yield_now();
            }
            let refused = budget.map(&[3], &|value: &i32| Ok(*value), None).expect_err("a full queue");
            cancelled.store(true, Ordering::SeqCst);
            assert!(refused.message.contains("Too many workspace metadata requests"), "{refused}");
            for request in requests {
                let error = request.join().expect("a request").expect_err("a cancelled request");
                assert!(error.message.contains("cancelled"), "{error}");
            }
            assert_eq!(waiting_calls.load(Ordering::SeqCst), 0);
        });
        drop(release);
    })
    .expect("the holder's answer");
    assert_eq!(budget.map(&[4], &|value: &i32| Ok(*value), None), Ok(vec![4]));
}

/// ts: a synchronous metadata inspector failure still drains its started siblings
#[test]
fn a_synchronous_metadata_inspector_failure_still_drains_its_started_siblings() {
    let budget = MetadataBudget::default();
    let (started, entered) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let settled = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let operation = scope.spawn(|| {
            let inspect = |value: &i32| {
                if *value == 1 {
                    let message = "metadata failed synchronously".to_owned();
                    return Err(WorkspaceFileError { code: WorkspaceFileErrorCode::IoError, message });
                }
                started.send(()).expect("the case is listening");
                held.lock().expect("the gate").recv().ok();
                Ok(*value)
            };
            let result = budget.map(&[1, 2], &inspect, None);
            settled.store(true, Ordering::SeqCst);
            result
        });
        entered.recv().expect("the sibling started");
        assert!(entered.recv_timeout(Duration::from_millis(30)).is_err());
        assert!(!settled.load(Ordering::SeqCst));
        drop(release);
        let error = operation.join().expect("the operation").expect_err("the failure");
        assert_eq!(error.message, "metadata failed synchronously");
    });
    assert_eq!(budget.map(&[3], &|value: &i32| Ok(*value), None), Ok(vec![3]));
}

/// ts: workspace enumeration, reads, and writes hide .git entries while keeping .gitignore, .gitattributes, and local config files editable
#[test]
fn workspace_enumeration_reads_and_writes_hide_git_entries_while_keeping_config_files_editable() {
    let (_root, root) = workspace();
    let worktree_git = "gitdir: /private/host/repo/.git/worktrees/feature-wt\n";
    let submodule_git = "gitdir: ../../.git/modules/submodule\n";
    write(&root, ".git", worktree_git);
    write(&root, "packages/submodule/.git", submodule_git);
    write(&root, "nested/.GIT", worktree_git);
    write(&root, "README.md", "# Project\n");
    write(&root, ".gitignore", "node_modules/\n");
    write(&root, ".gitattributes", "* text=auto\n");
    write(&root, ".claude/settings.json", "{\"permissions\":{}}\n");
    write(&root, ".aiden/hooks.json", "{\"hooks\":[]}\n");
    fs::create_dir(root.join("links")).expect("a folder");
    symlink(root.join("README.md"), root.join("links/.git")).expect("a link");
    symlink(root.join(".git"), root.join("git-pointer.txt")).expect("a link");

    let index = list_workspace_files(&root).expect("an index");
    let listed: BTreeSet<&str> = paths(&index).into_iter().collect();
    for hidden in [".git", "packages/submodule/.git", "nested/.GIT", "links/.git"] {
        assert!(!listed.contains(hidden), "{hidden}");
    }
    for shown in [".gitignore", ".gitattributes", "README.md"] {
        assert!(listed.contains(shown), "{shown}");
    }
    let pointer = index.entries.iter().find(|entry| entry.path == "git-pointer.txt").expect("the link");
    assert_eq!(pointer.kind, WorkspaceFileKind::Symlink);
    assert_eq!(pointer.size, None);

    for blocked in [
        ".git",
        ".GIT",
        "packages/submodule/.git",
        "nested/.GIT",
        "git-pointer.txt",
        "packages/.git/../submodule/file.txt",
    ] {
        assert!(read_error(&root, blocked).contains("Git metadata"), "{blocked}");
        let denied = save(&root, blocked, "tampered\n", &"0".repeat(64), WorkspaceFileWriteHooks::default())
            .expect_err("a refused save");
        assert!(denied.message.contains("Git metadata"), "{blocked}: {denied}");
    }
    assert_eq!(text(&root.join(".git")), worktree_git);
    assert_eq!(text(&root.join("packages/submodule/.git")), submodule_git);

    // Local desktop editing stays open for the owner.
    for (path, content) in [
        (".gitignore", "node_modules/\ndist/\n"),
        (".gitattributes", "* text=auto eol=lf\n"),
        (".claude/settings.json", "{\"permissions\":{\"allow\":[]}}\n"),
        (".aiden/hooks.json", "{\"hooks\":[{\"event\":\"stop\"}]}\n"),
    ] {
        let opened = read(&root, path);
        let saved = save(&root, path, content, &opened.version, recovery(RecoveryUse::Clear)).expect("an owner's save");
        assert_eq!(saved.content, content);
    }
}

const SHARED: &str = "{\"permissions\":{\"allow\":[\"Read\"]}}\n";
const CANARY: &str = "{\"pwned\":true}\n";

fn target(root: &Path, relative: &str) -> WorkspaceFileWriteTarget {
    let canonical = fs::canonicalize(root.join(relative)).expect("the target");
    let info = fs::metadata(&canonical).expect("the target");
    let is_allowed: TargetPredicate = Arc::new(|candidates: &[&str]| {
        !candidates.iter().any(|path| has_workspace_git_segment(path) || is_protected_agent_config_path(path))
    });
    WorkspaceFileWriteTarget {
        canonical_root_path: root.to_string_lossy().into_owned(),
        canonical_path: canonical.to_string_lossy().into_owned(),
        exclusive_identity: FileIdentity { device: info.dev().to_string(), inode: info.ino().to_string() },
        is_target_allowed: Some(is_allowed),
    }
}

fn save_bound(
    root: &Path,
    path: &str,
    content: &str,
    version: &str,
    hooks: &WorkspaceFileWriteHooks,
    target: WorkspaceFileWriteTarget,
) -> Result<WorkspaceFileDocument, WorkspaceFileError> {
    let options = WorkspaceFileWriteOptions { authorized_target: Some(target), is_cancelled: None };
    write_workspace_file_installing(root, path, content, version, Some(hooks), Some(&options))
        .map(|(document, _)| document)
}

/// ts: identity-bound writes fail closed across target, ancestor, hardlink, and symlink swaps
#[test]
fn identity_bound_writes_fail_closed_across_target_ancestor_hardlink_and_symlink_swaps() {
    let (_root, root) = workspace();
    write(&root, ".claude/settings.json", SHARED);
    let protected = root.join(".claude/settings.json");
    let protected_inode = fs::metadata(&protected).expect("the file").ino();
    let clear = || recovery(RecoveryUse::Clear);
    let untouched = || {
        assert_eq!(text(&protected), SHARED);
        assert_eq!(fs::metadata(&protected).expect("the file").ino(), protected_inode);
        assert_eq!(names(&root.join(".claude")), ["settings.json"]);
    };
    let swap_to_protected = |link: PathBuf| -> Option<Arc<dyn Fn() + Send + Sync>> {
        let protected = protected.clone();
        Some(Arc::new(move || {
            fs::remove_file(&link).expect("a removal");
            symlink(&protected, &link).expect("a link");
        }))
    };

    // 1. The target becomes a link between authorization and the save.
    write(&root, "notes.json", SHARED);
    let opened = read(&root, "notes.json");
    let bound = target(&root, "notes.json");
    let hooks = WorkspaceFileWriteHooks { before_resolve: swap_to_protected(root.join("notes.json")), ..clear() };
    let error = save_bound(&root, "notes.json", CANARY, &opened.version, &hooks, bound).expect_err("a swapped target");
    assert_eq!(error.code, WorkspaceFileErrorCode::TargetDenied);
    untouched();

    // 2. An ancestor folder is swapped before staging, displacement or installation.
    for phase in ["stage", "displace", "install"] {
        let (work, aside) = (root.join(format!("work-{phase}")), root.join(format!("aside-{phase}")));
        let path = format!("work-{phase}/settings.json");
        write(&root, &path, SHARED);
        let opened = read(&root, &path);
        let bound = target(&root, &path);
        let folder = root.join(".claude");
        let swap: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            fs::rename(&work, &aside).expect("a move");
            symlink(&folder, &work).expect("a link");
        });
        let mut hooks = clear();
        match phase {
            "stage" => hooks.before_stage = Some(swap),
            "displace" => hooks.before_displace = Some(swap),
            _ => hooks.before_install = Some(swap),
        }
        let error = save_bound(&root, &path, CANARY, &opened.version, &hooks, bound).expect_err("a swapped ancestor");
        assert_eq!(error.code, WorkspaceFileErrorCode::TargetDenied, "{phase}");
        untouched();
    }

    // 3. The authorized file gains a second hard link before displacement.
    write(&root, "single.txt", SHARED);
    let opened = read(&root, "single.txt");
    let bound = target(&root, "single.txt");
    let (linked, extra) = (root.join("single.txt"), root.join("extra-hardlink.txt"));
    let (from, to) = (linked.clone(), extra.clone());
    let hooks = WorkspaceFileWriteHooks {
        before_displace: Some(Arc::new(move || fs::hard_link(&from, &to).expect("a hard link"))),
        ..clear()
    };
    let error = save_bound(&root, "single.txt", CANARY, &opened.version, &hooks, bound).expect_err("a linked file");
    assert_eq!(error.code, WorkspaceFileErrorCode::IdentityChanged);
    assert_eq!(text(&linked), SHARED);
    assert_eq!(text(&extra), SHARED);

    // 4. A stable link inside the workspace saves, then fails closed once it points elsewhere.
    write(&root, "target.json", SHARED);
    symlink(root.join("target.json"), root.join("alias.json")).expect("a link");
    let opened = read(&root, "alias.json");
    let saved = save_bound(&root, "alias.json", "{\"ok\":2}\n", &opened.version, &clear(), target(&root, "alias.json"))
        .expect("a save through a stable link");
    assert_eq!(saved.content, "{\"ok\":2}\n");
    assert_eq!(text(&root.join("target.json")), "{\"ok\":2}\n");
    let bound = target(&root, "alias.json");
    let hooks = WorkspaceFileWriteHooks { before_displace: swap_to_protected(root.join("alias.json")), ..clear() };
    let error = save_bound(&root, "alias.json", CANARY, &saved.version, &hooks, bound).expect_err("a re-pointed link");
    assert_eq!(error.code, WorkspaceFileErrorCode::TargetDenied);
    untouched();
    assert_eq!(text(&root.join("target.json")), "{\"ok\":2}\n");
}

/// ts: resolveWorkspaceFileForReveal confines paths to regular files inside the workspace root
#[test]
fn a_file_to_show_in_its_folder_is_a_regular_file_inside_the_workspace() {
    let (_dir, root) = workspace();
    let (_other, outside) = workspace();
    write(&root, "src/index.ts", "export {};\n");
    write(&outside, "secret.txt", "secret\n");
    let secret = outside.join("secret.txt");
    symlink(&secret, root.join("escape.txt")).expect("a link");

    let shown = resolve_workspace_file_for_reveal(&root, "src/index.ts").expect("a file inside");
    assert_eq!(shown, fs::canonicalize(root.join("src/index.ts")).expect("its real path"));
    let refused = |path: &str| resolve_workspace_file_for_reveal(&root, path).expect_err(path).to_string();
    assert!(refused("../secret.txt").contains("outside the workspace"));
    assert!(refused(&secret.to_string_lossy()).contains("inside the workspace"));
    assert!(refused("escape.txt").contains("outside the workspace"));
    assert!(refused("src").contains("is not a file"));
    refused("missing.ts");
}
