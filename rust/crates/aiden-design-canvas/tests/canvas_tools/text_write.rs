//! port-of: main/services/design-canvas/text-write.test.ts

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use aiden_design_canvas::canvas_tools::text_write::{ReplaceTextOutcome, replace_workspace_text};
use aiden_fs::durable::DurableIo;
use tempfile::TempDir;

const ORIGINAL: &str = "<h1>Ship faster</h1>";

fn page(mode: u32) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("hero.html");
    fs::write(&file, ORIGINAL).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    (dir, file)
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

struct FailSyncDirIo;
impl DurableIo for FailSyncDirIo {
    fn sync_directory(&self, _directory: &Path) -> io::Result<()> {
        Err(io::Error::other("EIO"))
    }
}

struct FailRenameIo;
impl DurableIo for FailRenameIo {
    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(io::Error::other("EXDEV"))
    }
}

struct MutateDuringSyncFileIo {
    target: PathBuf,
}
impl DurableIo for MutateDuringSyncFileIo {
    fn sync_file(&self, _target: &Path) -> io::Result<()> {
        fs::write(&self.target, "<h1>Ship today</h1>")
    }
}

/// ts: a word edit keeps the page's own permissions
#[test]
fn word_edit_keeps_page_permissions() {
    let (_dir, file) = page(0o640);
    assert_eq!(replace_workspace_text(&file, "<h1>Ship sooner</h1>", ORIGINAL, None), ReplaceTextOutcome::Written);
    assert_eq!(fs::read_to_string(&file).unwrap(), "<h1>Ship sooner</h1>");
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
}

/// ts: an edit already in place counts as written when the flush after it fails
#[test]
fn edit_in_place_counts_as_written_when_dir_flush_fails() {
    let (_dir, file) = page(0o644);
    let io = FailSyncDirIo;
    assert_eq!(replace_workspace_text(&file, "<h1>Ship sooner</h1>", ORIGINAL, Some(&io)), ReplaceTextOutcome::Written);
    assert_eq!(fs::read_to_string(&file).unwrap(), "<h1>Ship sooner</h1>");
}

/// ts: an edit that never reached the file is reported as failed and leaves it as it was
#[test]
fn edit_that_never_reached_file_fails_and_leaves_it_as_was() {
    let (dir, file) = page(0o644);
    let io = FailRenameIo;
    assert_eq!(replace_workspace_text(&file, "<h1>Ship sooner</h1>", ORIGINAL, Some(&io)), ReplaceTextOutcome::Failed);
    assert_eq!(fs::read_to_string(&file).unwrap(), ORIGINAL);
    assert_eq!(dir_names(dir.path()), vec!["hero.html"], "no staged file is left behind");
}

/// ts: a change another writer makes while the edit is being saved is kept, and the edit says so
#[test]
fn concurrent_writer_change_is_kept_and_reported_changed() {
    let (dir, file) = page(0o644);
    let io = MutateDuringSyncFileIo { target: file.clone() };
    assert_eq!(replace_workspace_text(&file, "<h1>Ship sooner</h1>", ORIGINAL, Some(&io)), ReplaceTextOutcome::Changed);
    assert_eq!(fs::read_to_string(&file).unwrap(), "<h1>Ship today</h1>");
    assert_eq!(dir_names(dir.path()), vec!["hero.html"]);
}

/// C23: non-UTF-8 bytes written by another writer compare unequal (lossy decode) and report `Changed`.
#[test]
fn non_utf8_concurrent_write_reports_changed() {
    let (_dir, file) = page(0o644);
    fs::write(&file, [0xffu8, 0xfe, 0x00, 0x61]).unwrap();
    assert_eq!(replace_workspace_text(&file, "<h1>Ship sooner</h1>", ORIGINAL, None), ReplaceTextOutcome::Changed);
}
