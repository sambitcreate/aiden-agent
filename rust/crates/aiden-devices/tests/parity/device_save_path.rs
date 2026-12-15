//! port-of: main/services/devices/device-save-path.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use aiden_devices::device_save_path::{
    DeviceSaveHooks, DeviceSaveRoots, resolve_device_save_path, write_device_save_file,
    write_device_save_file_with_hooks,
};
use tempfile::{TempDir, tempdir};

const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47];

struct Roots {
    _dir: TempDir,
    workspace: PathBuf,
    downloads: PathBuf,
    outside: PathBuf,
}

impl Roots {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let workspace = base.join("workspace");
        let downloads = base.join("Downloads");
        let outside = base.join("outside");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        fs::create_dir_all(&outside).unwrap();
        Self { _dir: dir, workspace, downloads, outside }
    }

    fn allowed(&self) -> DeviceSaveRoots {
        DeviceSaveRoots { workspace: Some(self.workspace.clone()), downloads: Some(self.downloads.clone()) }
    }
}

/// ts: relative paths land in the workspace; absolute paths may name the workspace or Downloads
#[test]
fn relative_paths_in_workspace_absolute_in_workspace_or_downloads() {
    let dirs = Roots::new();
    let allowed = dirs.allowed();
    assert_eq!(
        resolve_device_save_path(Some("shots/home.png"), &allowed, "default.png").unwrap(),
        dirs.workspace.join("shots/home.png")
    );
    assert_eq!(
        resolve_device_save_path(Some(dirs.downloads.join("a.PNG").to_str().unwrap()), &allowed, "default.png")
            .unwrap(),
        dirs.downloads.join("a.PNG")
    );
    assert_eq!(
        resolve_device_save_path(Some("shots/"), &allowed, "iPhone-1.png").unwrap(),
        dirs.workspace.join("shots/iPhone-1.png")
    );
    assert_eq!(
        resolve_device_save_path(Some(dirs.downloads.to_str().unwrap()), &allowed, "iPhone-1.png").unwrap(),
        dirs.downloads.join("iPhone-1.png")
    );
}

/// ts: traversal, other folders, other file types, and control characters are refused
#[test]
fn traversal_other_folders_and_control_chars_refused() {
    let dirs = Roots::new();
    let allowed = dirs.allowed();
    let outside_x = dirs.outside.join("x.png").to_string_lossy().to_string();
    let dl_escape = dirs.downloads.join("../outside/x.png").to_string_lossy().to_string();
    let bad_inputs: Vec<Option<&str>> = vec![
        Some("../outside/x.png"),
        Some("shots/../../outside/x.png"),
        Some(&outside_x),
        Some(&dl_escape),
        Some("/etc/x.png"),
        Some("notes.txt"),
        Some("evil\n.png"),
        Some(""),
        None,
    ];
    for bad in bad_inputs {
        let err = resolve_device_save_path(bad, &allowed, "d.png").unwrap_err();
        assert!(
            err.contains("save path") || err.contains("PNG") || err.contains("Use an absolute"),
            "{bad:?} -> {err}"
        );
    }
    let dl_only = DeviceSaveRoots { workspace: None, downloads: Some(dirs.downloads.clone()) };
    assert!(resolve_device_save_path(Some("x.png"), &dl_only, "d.png").unwrap_err().contains("absolute path"));
    assert!(
        resolve_device_save_path(Some("/x.png"), &DeviceSaveRoots::default(), "d.png")
            .unwrap_err()
            .contains("cannot be saved")
    );
    let sibling = format!("{}.png", dirs.workspace.display());
    assert!(resolve_device_save_path(Some(&sibling), &allowed, "d.png").unwrap_err().contains("outside"));
}

/// ts: writing creates folders inside the root and refuses symlinks that lead out
#[test]
fn writing_creates_folders_and_refuses_escaping_symlinks() {
    let dirs = Roots::new();
    let allowed = dirs.allowed();
    let file = resolve_device_save_path(Some("deep/er/shot.png"), &allowed, "d.png").unwrap();
    let written = write_device_save_file(&file, &allowed, PNG).unwrap();
    assert_eq!(fs::read(&written).unwrap(), PNG);

    symlink(&dirs.outside, dirs.workspace.join("escape")).unwrap();
    let escaping = resolve_device_save_path(Some("escape/new/shot.png"), &allowed, "d.png").unwrap();
    let err = write_device_save_file(&escaping, &allowed, PNG).unwrap_err();
    assert!(err.contains("leads outside"), "{err}");
    assert!(!dirs.outside.join("new/shot.png").exists());

    fs::write(dirs.outside.join("target.png"), "keep").unwrap();
    symlink(dirs.outside.join("target.png"), dirs.workspace.join("link.png")).unwrap();
    let link_path = resolve_device_save_path(Some("link.png"), &allowed, "d.png").unwrap();
    let err = write_device_save_file(&link_path, &allowed, PNG).unwrap_err();
    assert!(err.contains("is a link"), "{err}");
    assert_eq!(fs::read_to_string(dirs.outside.join("target.png")).unwrap(), "keep");
}

/// ts: a link swapped in for a missing folder while writing creates nothing outside the root
#[test]
fn link_swapped_for_missing_folder_creates_nothing_outside() {
    let dirs = Roots::new();
    let allowed = dirs.allowed();
    let file = resolve_device_save_path(Some("a/b/c/shot.png"), &allowed, "d.png").unwrap();
    let swapped = dirs.workspace.join("a");
    let outside = dirs.outside.clone();

    let mut before_mkdir = |folder: &std::path::Path| {
        if folder.starts_with(&swapped) {
            let _res = symlink(&outside, &swapped);
        }
    };
    let err = write_device_save_file_with_hooks(
        &file,
        &allowed,
        PNG,
        &mut DeviceSaveHooks { before_mkdir: Some(&mut before_mkdir), before_confined_open: None },
    )
    .unwrap_err();
    assert!(err.contains("leads outside"), "{err}");
    assert_eq!(fs::read_dir(&dirs.outside).unwrap().count(), 0);

    fs::remove_file(&swapped).unwrap();
    fs::create_dir(dirs.workspace.join("real")).unwrap();
    symlink(dirs.workspace.join("real"), &swapped).unwrap();
    let err = write_device_save_file(&file, &allowed, PNG).unwrap_err();
    assert!(err.contains("through a link"), "{err}");
    assert_eq!(fs::read_dir(dirs.workspace.join("real")).unwrap().count(), 0);
}

/// ts: a checked folder swapped for an outside link just before the write changes nothing outside the root
#[test]
fn checked_folder_swapped_for_outside_link_before_write_changes_nothing() {
    let dirs = Roots::new();
    let allowed = dirs.allowed();
    let shots = dirs.workspace.join("shots");
    fs::create_dir(&shots).unwrap();
    fs::write(shots.join("shot.png"), "inside").unwrap();
    fs::write(dirs.outside.join("shot.png"), "outside").unwrap();
    let file = resolve_device_save_path(Some("shots/shot.png"), &allowed, "d.png").unwrap();

    let mut swaps = 0usize;
    let moved = dirs.workspace.join("shots-moved");
    let outside = dirs.outside.clone();
    let mut before_open = |_target: &std::path::Path| {
        if swaps == 0 {
            swaps += 1;
            fs::rename(&shots, &moved).unwrap();
            symlink(&outside, &shots).unwrap();
        }
    };
    let result = write_device_save_file_with_hooks(
        &file,
        &allowed,
        PNG,
        &mut DeviceSaveHooks { before_mkdir: None, before_confined_open: Some(&mut before_open) },
    );
    assert!(result.is_err());
    assert_eq!(swaps, 1);
    assert_eq!(fs::read_to_string(dirs.outside.join("shot.png")).unwrap(), "outside");
    let outside_entries: Vec<_> =
        fs::read_dir(&dirs.outside).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(outside_entries, vec!["shot.png"]);
    assert_eq!(fs::read_to_string(moved.join("shot.png")).unwrap(), "inside");
    let moved_entries: Vec<_> =
        fs::read_dir(&moved).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(moved_entries, vec!["shot.png"]);
}

/// ts: saving over an existing file replaces it without writing through a hard link to a file elsewhere
#[test]
fn saving_over_existing_replaces_without_writing_through_hard_link() {
    let dirs = Roots::new();
    let allowed = dirs.allowed();
    fs::write(dirs.outside.join("target.png"), "keep").unwrap();
    fs::hard_link(dirs.outside.join("target.png"), dirs.workspace.join("hard.png")).unwrap();
    let file = resolve_device_save_path(Some("hard.png"), &allowed, "d.png").unwrap();
    let written = write_device_save_file(&file, &allowed, PNG).unwrap();
    assert_eq!(fs::read(&written).unwrap(), PNG);
    assert_eq!(fs::read_to_string(dirs.outside.join("target.png")).unwrap(), "keep");
    let ws_entries: Vec<_> =
        fs::read_dir(&dirs.workspace).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(ws_entries, vec!["hard.png"]);
}
