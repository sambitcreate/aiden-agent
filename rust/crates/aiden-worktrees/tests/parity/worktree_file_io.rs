//! port-of: scripts/worktree-file-io.test.mjs
//!
//! The native helper is `aiden_worktrees::file_io` in process. The helper's checkpoint pipe
//! (`AIDEN_WORKTREE_FILE_IO_HANDSHAKE`, markers on fd 3/4) is `file_io::testing::with_checkpoints`:
//! the hook runs at the same marker, so each race swaps a component exactly where the helper
//! paused. Helper stdout lines are asserted through the structured results they encode
//! (`<size> <mode> <sourceMode> <digest>` → `ProvisionedFile`, `p <index> <bytes>` → the
//! `on_provisioned` calls, `f|d <dev> <ino> <hex-name>` + `c|t` → `ConfinedEntry` + `truncated`,
//! `r ...`/`w ...`/`c ...` headers → `ConfinedRead`/`ConfinedEdit`/the identity pair). A non-zero
//! exit with empty stdout is an `Err` (the functions return nothing on failure).
//!
//! Not ported: "removed restore operation is rejected with invalid_input" (`naCategory:
//! removed-feature`). It guards the C helper's argv dispatcher against the removed `restore`
//! operation; the Rust file I/O is typed functions with no operation selector string (transfers
//! are `transfer_copy` only), so a `restore` request cannot be expressed at all.

use std::cell::RefCell;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use aiden_worktrees::file_io::testing::with_checkpoints;
use aiden_worktrees::file_io::{
    ConfinedEntry, ManagedWorktreeFileIoCode, ManagedWorktreeRootIdentity, capture_managed_worktree_root_identity,
    create_private_confined_file, edit_confined_file, list_confined_directory_bound, provision_files,
    read_confined_file, save_confined_file, transfer_copy,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn directory() -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new().prefix("aiden-worktree-file-io-").tempdir().unwrap();
    let path = std::fs::canonicalize(dir.path()).unwrap();
    (dir, path)
}

fn identity(path: &Path) -> ManagedWorktreeRootIdentity {
    capture_managed_worktree_root_identity(path).unwrap()
}

fn file_identity(path: &Path) -> (String, String) {
    let metadata = std::fs::metadata(std::fs::canonicalize(path).unwrap()).unwrap();
    (metadata.dev().to_string(), metadata.ino().to_string())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn swap_for_symlink(directory: &Path, moved: &Path, outside: &Path) {
    std::fs::rename(directory, moved).unwrap();
    symlink(outside, directory).unwrap();
}

/// ts: source read stays on an opened directory when its pathname becomes an outside symlink
#[test]
fn source_read_stays_on_an_opened_directory_when_its_pathname_becomes_an_outside_symlink() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    let (_o, outside) = directory();
    std::fs::create_dir(source.join("inside")).unwrap();
    std::fs::write(source.join("inside/secret.txt"), "inside\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "outside\n").unwrap();
    let (source_id, destination_id) = (identity(&source), identity(&destination));
    let hook_source = source.clone();
    let result = with_checkpoints(
        move |marker| {
            if marker == 'S' {
                swap_for_symlink(&hook_source.join("inside"), &hook_source.join("moved"), &outside);
            }
        },
        || transfer_copy(&source_id, "inside/secret.txt", &destination_id, "copied.txt", 4096, None),
    )
    .unwrap();
    assert_eq!(result.size, 7);
    assert!(is_digest(&result.digest));
    assert_eq!(read(&destination.join("copied.txt")), "inside\n");
}

/// ts: copy writes through its opened destination parent when the pathname becomes an outside symlink
#[test]
fn copy_writes_through_its_opened_destination_parent_when_the_pathname_becomes_an_outside_symlink() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    let (_o, outside) = directory();
    std::fs::create_dir(destination.join("inside")).unwrap();
    std::fs::write(source.join("blob"), "captured\n").unwrap();
    std::fs::write(outside.join("file.txt"), "outside\n").unwrap();
    let (source_id, destination_id) = (identity(&source), identity(&destination));
    let (hook_destination, hook_outside) = (destination.clone(), outside.clone());
    let result = with_checkpoints(
        move |marker| {
            if marker == 'D' {
                swap_for_symlink(&hook_destination.join("inside"), &hook_destination.join("moved"), &hook_outside);
            }
        },
        || transfer_copy(&source_id, "blob", &destination_id, "inside/file.txt", 4096, Some(384)),
    )
    .unwrap();
    assert_eq!((result.size, result.mode), (9, 384));
    assert!(is_digest(&result.digest));
    assert_eq!(read(&destination.join("moved/file.txt")), "captured\n");
    assert_eq!(read(&outside.join("file.txt")), "outside\n");
}

/// ts: directory listing stays on its held descriptor through a swap and swap-back
#[test]
fn directory_listing_stays_on_its_held_descriptor_through_a_swap_and_swap_back() {
    let (_s, source) = directory();
    let (_o, outside) = directory();
    let inside = source.join("inside");
    std::fs::create_dir(&inside).unwrap();
    std::fs::write(inside.join("allowed.txt"), "allowed").unwrap();
    std::fs::write(outside.join("secret-one.txt"), "outside").unwrap();
    std::fs::write(outside.join("secret-two.txt"), "outside").unwrap();
    let inside_identity = file_identity(&inside);
    let root = identity(&source);
    let (hook_source, hook_inside) = (source.clone(), inside.clone());
    let result = with_checkpoints(
        move |marker| {
            if marker == 'L' {
                swap_for_symlink(&hook_inside, &hook_source.join("moved"), &outside);
            } else {
                assert_eq!(marker, 'E');
                std::fs::remove_file(&hook_inside).unwrap();
                std::fs::rename(hook_source.join("moved"), &hook_inside).unwrap();
            }
        },
        || list_confined_directory_bound(&root, "inside", Some((&inside_identity.0, &inside_identity.1))),
    )
    .unwrap();
    let allowed = file_identity(&inside.join("allowed.txt"));
    assert_eq!(
        result,
        (
            vec![ConfinedEntry {
                name: "allowed.txt".to_owned(),
                directory: false,
                device: allowed.0,
                inode: allowed.1
            }],
            false
        )
    );
}

/// ts: directory listing never follows a directory symlink
#[test]
fn directory_listing_never_follows_a_directory_symlink() {
    let (_s, source) = directory();
    let (_o, outside) = directory();
    symlink(&outside, source.join("linked")).unwrap();
    let outside_identity = file_identity(&outside);
    let result =
        list_confined_directory_bound(&identity(&source), "linked", Some((&outside_identity.0, &outside_identity.1)));
    assert!(result.is_err());
}

/// ts: editor read binds file identity and opened parent through a symlink swap
#[test]
fn editor_read_binds_file_identity_and_opened_parent_through_a_symlink_swap() {
    let (_s, source) = directory();
    let (_o, outside) = directory();
    std::fs::create_dir(source.join("inside")).unwrap();
    let file = source.join("inside/file.txt");
    std::fs::write(&file, "inside\n").unwrap();
    std::fs::write(outside.join("file.txt"), "outside\n").unwrap();
    let root = identity(&source);
    let (device, inode) = file_identity(&file);
    let (hook_source, hook_outside) = (source.clone(), outside.clone());
    let result = with_checkpoints(
        move |marker| {
            if marker == 'B' {
                return;
            }
            assert_eq!(marker, 'R');
            swap_for_symlink(&hook_source.join("inside"), &hook_source.join("moved"), &hook_outside);
        },
        || read_confined_file(&root, "inside/file.txt", Some(&device), Some(&inode)),
    )
    .unwrap();
    assert_eq!(result.content.len(), 7);
    assert!(is_digest(&result.digest));
    assert_eq!(result.content, b"inside\n");
    assert_eq!(read(&outside.join("file.txt")), "outside\n");
    let wrong = read_confined_file(&identity(&source), "moved/file.txt", Some("0"), Some("0"));
    assert!(wrong.is_err());
}

/// ts: editor save stays in held parent and retains the original as recovery
#[test]
fn editor_save_stays_in_held_parent_and_retains_the_original_as_recovery() {
    let (_s, source) = directory();
    let (_o, outside) = directory();
    std::fs::create_dir(source.join("inside")).unwrap();
    let file = source.join("inside/file.txt");
    std::fs::write(&file, "before\n").unwrap();
    std::fs::write(outside.join("file.txt"), "outside\n").unwrap();
    let expected = sha256(b"before\n");
    let root = identity(&source);
    let (device, inode) = file_identity(&file);
    let (hook_source, hook_outside) = (source.clone(), outside.clone());
    let result = with_checkpoints(
        move |marker| {
            if marker == 'E' || marker == 'B' {
                return;
            }
            assert_eq!(marker, 'D');
            swap_for_symlink(&hook_source.join("inside"), &hook_source.join("moved"), &hook_outside);
        },
        || edit_confined_file(&root, "inside/file.txt", b"after\n", &expected, Some(&device), Some(&inode)),
    )
    .unwrap();
    assert!(!result.device.is_empty() && !result.inode.is_empty());
    assert!(result.recovery_name.starts_with(".aiden-recovery-"));
    assert_eq!(read(&source.join("moved/file.txt")), "after\n");
    assert_eq!(read(&source.join("moved").join(&result.recovery_name)), "before\n");
    assert_eq!(read(&outside.join("file.txt")), "outside\n");
}

/// ts: editor operations reject a symlinked ancestor even when the root inode matches
#[test]
fn editor_operations_reject_a_symlinked_ancestor_even_when_the_root_inode_matches() {
    let (_b, base) = directory();
    let ancestor = base.join("ancestor");
    let source = ancestor.join("root");
    std::fs::create_dir_all(&source).unwrap();
    let file = source.join("file.txt");
    std::fs::write(&file, "secret\n").unwrap();
    let root_identity = identity(&source);
    let file_identity = file_identity(&file);
    let moved = base.join("moved");
    std::fs::rename(&ancestor, &moved).unwrap();
    symlink(&moved, &ancestor).unwrap();
    let read_result = read_confined_file(&root_identity, "file.txt", Some(&file_identity.0), Some(&file_identity.1));
    assert!(read_result.is_err());
    let list_result =
        list_confined_directory_bound(&root_identity, "", Some((&root_identity.device, &root_identity.inode)));
    assert!(list_result.is_err());
}

/// ts: editor save rejects stale identity and version without creating recovery
#[test]
fn editor_save_rejects_stale_identity_and_version_without_creating_recovery() {
    let (_s, source) = directory();
    let file = source.join("file.txt");
    std::fs::write(&file, "current\n").unwrap();
    let current = file_identity(&file);
    let hash = sha256(b"current\n");
    let root = identity(&source);
    for (device, inode, expected) in
        [("0".to_owned(), "0".to_owned(), hash.clone()), (current.0.clone(), current.1.clone(), "0".repeat(64))]
    {
        let result = edit_confined_file(&root, "file.txt", b"replacement\n", &expected, Some(&device), Some(&inode));
        assert!(result.is_err());
        assert_eq!(read(&file), "current\n");
    }
    assert_eq!(names(&source), vec!["file.txt".to_owned()]);
}

/// ts: editor refuses a seventeenth retained recovery before changing the source
#[test]
fn editor_refuses_a_seventeenth_retained_recovery_before_changing_the_source() {
    let (_s, source) = directory();
    let file = source.join("file.txt");
    std::fs::write(&file, "current\n").unwrap();
    for index in 0..16 {
        std::fs::write(source.join(format!(".aiden-recovery-{index}")), format!("prior-{index}\n")).unwrap();
    }
    let before = names(&source);
    let expected = sha256(b"current\n");
    let (device, inode) = file_identity(&file);
    let error =
        edit_confined_file(&identity(&source), "file.txt", b"replacement\n", &expected, Some(&device), Some(&inode))
            .unwrap_err();
    assert_eq!(error.code.as_str(), "recovery_limit");
    assert_eq!(read(&file), "current\n");
    assert_eq!(names(&source), before);
}

/// ts: copy rejects source and destination root or ancestor substitutions after path canonicalization
#[test]
fn copy_rejects_source_and_destination_root_or_ancestor_substitutions_after_path_canonicalization() {
    for side in ["source", "destination"] {
        for replacement in ["root", "ancestor"] {
            let (_b, base) = directory();
            let parent = base.join("parent");
            let target = parent.join("root");
            let (_o, other) = directory();
            std::fs::create_dir_all(&target).unwrap();
            std::fs::write(target.join("file"), "original").unwrap();
            std::fs::write(other.join("file"), "original").unwrap();
            // Identity paths are canonicalized before the local actor swaps them.
            let target_identity = identity(&target);
            let other_identity = identity(&other);
            if replacement == "root" {
                std::fs::rename(&target, parent.join("held")).unwrap();
                std::fs::create_dir(&target).unwrap();
                std::fs::write(target.join("file"), "outside").unwrap();
            } else {
                std::fs::rename(&parent, base.join("held")).unwrap();
                symlink(base.join("held"), &parent).unwrap();
            }
            let error = if side == "source" {
                transfer_copy(&target_identity, "file", &other_identity, "result", 4096, Some(384))
            } else {
                transfer_copy(&other_identity, "file", &target_identity, "result", 4096, Some(384))
            }
            .unwrap_err();
            let expected = if side == "source" { "unsafe_source" } else { "unsafe_destination" };
            assert_eq!(error.code.as_str(), expected, "{side} {replacement}");
            assert!(!names(&target).contains(&"result".to_owned()));
            assert!(!names(&other).contains(&"result".to_owned()));
        }
    }
}

/// ts: lazy operations reject hard links and link-count changes during reads and saves
#[test]
fn lazy_operations_reject_hard_links_and_link_count_changes_during_reads_and_saves() {
    let (_r, root) = directory();
    let (_o, outside) = directory();
    std::fs::write(outside.join("secret"), "secret").unwrap();
    std::fs::hard_link(outside.join("secret"), root.join("linked")).unwrap();
    let root_id = identity(&root);
    let linked_id = file_identity(&root.join("linked"));
    let listing = with_checkpoints(
        |_| {},
        || list_confined_directory_bound(&root_id, "", Some((&root_id.device, &root_id.inode))),
    )
    .unwrap();
    assert_eq!(listing, (vec![], false));
    for operation in ["read", "edit"] {
        let result = if operation == "edit" {
            edit_confined_file(&root_id, "linked", b"new", &sha256(b"secret"), Some(&linked_id.0), Some(&linked_id.1))
                .map(|_| ())
        } else {
            read_confined_file(&root_id, "linked", Some(&linked_id.0), Some(&linked_id.1)).map(|_| ())
        };
        assert!(result.is_err(), "{operation}");
    }
    // Capture an exclusive file identity, then add another link at each boundary.
    for (operation, marker) in [("read", 'R'), ("read", 'B'), ("edit", 'E'), ("edit", 'B'), ("edit", 'D')] {
        let name = format!("{operation}-{marker}");
        std::fs::write(root.join(&name), "original").unwrap();
        let file_id = file_identity(&root.join(&name));
        let (hook_root, hook_outside, hook_name) = (root.clone(), outside.clone(), name.clone());
        let result = with_checkpoints(
            move |checkpoint| {
                if checkpoint == marker {
                    std::fs::hard_link(hook_root.join(&hook_name), hook_outside.join(&hook_name)).unwrap();
                }
            },
            || {
                if operation == "edit" {
                    edit_confined_file(
                        &root_id,
                        &name,
                        b"new",
                        &sha256(b"original"),
                        Some(&file_id.0),
                        Some(&file_id.1),
                    )
                    .map(|_| ())
                } else {
                    read_confined_file(&root_id, &name, Some(&file_id.0), Some(&file_id.1)).map(|_| ())
                }
            },
        );
        assert!(result.is_err(), "{name}");
        assert_eq!(read(&root.join(&name)), "original");
        assert_eq!(read(&outside.join(&name)), "original");
    }
    assert_eq!(read(&outside.join("secret")), "secret");
}

/// ts: save replaces through its held parent when the pathname becomes an outside symlink
#[test]
fn save_replaces_through_its_held_parent_when_the_pathname_becomes_an_outside_symlink() {
    let (_r, root) = directory();
    let (_o, outside) = directory();
    std::fs::write(outside.join("shot.png"), "outside").unwrap();
    let root_id = identity(&root);
    // Swap after the parent is opened, then (second round) after the temporary is written, just
    // before it is renamed over the leaf.
    for (moved, marker) in [("moved-p", 'P'), ("moved-w", 'W')] {
        std::fs::create_dir(root.join("shots")).unwrap();
        std::fs::write(root.join("shots/shot.png"), "before").unwrap();
        let (hook_root, hook_outside) = (root.clone(), outside.clone());
        let result = with_checkpoints(
            move |checkpoint| {
                if checkpoint != marker {
                    return;
                }
                swap_for_symlink(&hook_root.join("shots"), &hook_root.join(moved), &hook_outside);
            },
            || save_confined_file(&root_id, "shots/shot.png", b"after"),
        )
        .unwrap();
        assert!(!result.0.is_empty() && !result.1.is_empty());
        assert_eq!(read(&root.join(moved).join("shot.png")), "after");
        assert_eq!(names(&root.join(moved)), vec!["shot.png".to_owned()]);
        assert_eq!(read(&outside.join("shot.png")), "outside");
        assert_eq!(names(&outside), vec!["shot.png".to_owned()]);
        std::fs::remove_file(root.join("shots")).unwrap();
    }
}

/// ts: save refuses a symlinked ancestor or leaf and never writes through a hard link
#[test]
fn save_refuses_a_symlinked_ancestor_or_leaf_and_never_writes_through_a_hard_link() {
    let (_r, root) = directory();
    let (_o, outside) = directory();
    std::fs::write(outside.join("shot.png"), "outside").unwrap();
    symlink(&outside, root.join("linked")).unwrap();
    symlink(outside.join("shot.png"), root.join("leaf.png")).unwrap();
    let root_id = identity(&root);
    for relative in ["linked/shot.png", "leaf.png"] {
        let error = save_confined_file(&root_id, relative, b"new").unwrap_err();
        assert_eq!(error.code.as_str(), "unsafe_destination", "{relative}");
    }
    std::fs::hard_link(outside.join("shot.png"), root.join("hard.png")).unwrap();
    save_confined_file(&root_id, "hard.png", b"new").unwrap();
    assert_eq!(read(&root.join("hard.png")), "new");
    assert_eq!(read(&outside.join("shot.png")), "outside");
    assert_eq!(names(&outside), vec!["shot.png".to_owned()]);
}

/// ts: private file creation uses mode 0600 and refuses an existing environment file
#[test]
fn private_file_creation_uses_mode_0600_and_refuses_an_existing_environment_file() {
    let (_f, folder) = directory();
    let root_id = identity(&folder);
    create_private_confined_file(&root_id, ".env", b"KEY=synthetic").unwrap();
    assert_eq!(std::fs::metadata(folder.join(".env")).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(create_private_confined_file(&root_id, ".env", b"new").is_err());
    assert_eq!(read(&folder.join(".env")), "KEY=synthetic");
}

type Provisioned = Rc<RefCell<Vec<(String, u64)>>>;

fn provision(
    source: &ManagedWorktreeRootIdentity,
    destination: &ManagedWorktreeRootIdentity,
    paths: &[&str],
    limit: u64,
) -> (Result<(), ManagedWorktreeFileIoCode>, Vec<(String, u64)>) {
    let installed: Provisioned = Rc::default();
    let sink = installed.clone();
    let paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
    let result = provision_files(source, destination, &paths, limit, |name, bytes| {
        sink.borrow_mut().push((name.to_owned(), bytes));
    })
    .map(|_| ())
    .map_err(|error| error.code);
    let installed = installed.borrow().clone();
    (result, installed)
}

/// ts: provision batch copies nested files, preserves rwx modes, strips setuid/sticky and BSD uchg flags
#[test]
fn provision_batch_copies_nested_files_preserves_rwx_modes_strips_setuid_sticky_and_bsd_uchg_flags() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    std::fs::create_dir_all(source.join("config/nested")).unwrap();
    std::fs::write(source.join(".env"), "SECRET=1\n").unwrap();
    std::fs::set_permissions(source.join(".env"), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(source.join("config/nested/run.sh"), "#!/bin/sh\necho ok\n").unwrap();
    std::fs::set_permissions(source.join("config/nested/run.sh"), std::fs::Permissions::from_mode(0o4755)).unwrap();
    std::fs::write(source.join("locked.txt"), "immutable-source\n").unwrap();
    let chflags = |flag: &str| {
        if cfg!(target_os = "macos") {
            let status =
                std::process::Command::new("/usr/bin/chflags").arg(flag).arg(source.join("locked.txt")).status();
            assert!(status.unwrap().success() || flag == "nouchg");
        }
    };
    chflags("uchg");
    let (result, installed) = provision(
        &identity(&source),
        &identity(&destination),
        &[".env", "config/nested/run.sh", "locked.txt"],
        1024 * 1024,
    );
    chflags("nouchg");
    assert_eq!(result, Ok(()));
    assert_eq!(
        installed,
        vec![(".env".to_owned(), 9), ("config/nested/run.sh".to_owned(), 18), ("locked.txt".to_owned(), 17)]
    );
    assert_eq!(read(&destination.join(".env")), "SECRET=1\n");
    assert_eq!(std::fs::metadata(destination.join(".env")).unwrap().permissions().mode() & 0o7777, 0o600);
    let script = std::fs::metadata(destination.join("config/nested/run.sh")).unwrap();
    assert_eq!(script.permissions().mode() & 0o7777, 0o755, "setuid bit must be stripped");
    assert_eq!(read(&destination.join("locked.txt")), "immutable-source\n");
    // Destination copy must NOT inherit UF_IMMUTABLE — verify it can be removed cleanly.
    std::fs::remove_file(destination.join("locked.txt")).unwrap();
}

/// ts: provision enforces cumulative byte limits and emits progress for files installed before failure
#[test]
fn provision_enforces_cumulative_byte_limits_and_emits_progress_for_files_installed_before_failure() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(source.join(name), "12345").unwrap();
    }
    let (result, installed) = provision(&identity(&source), &identity(&destination), &["a.txt", "b.txt", "c.txt"], 10);
    assert_eq!(result.unwrap_err().as_str(), "too_many_bytes");
    assert_eq!(installed, vec![("a.txt".to_owned(), 5), ("b.txt".to_owned(), 5)]);
    assert_eq!(read(&destination.join("a.txt")), "12345");
    assert_eq!(read(&destination.join("b.txt")), "12345");
    assert!(std::fs::metadata(destination.join("c.txt")).is_err());
}

/// ts: provision stays on held descriptors through source and destination symlink swaps
#[test]
fn provision_stays_on_held_descriptors_through_source_and_destination_symlink_swaps() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    let (_o, outside) = directory();
    std::fs::create_dir(source.join("sub")).unwrap();
    std::fs::create_dir(destination.join("sub")).unwrap();
    std::fs::write(source.join("sub/a.txt"), "inside-source").unwrap();
    std::fs::write(outside.join("a.txt"), "outside-secret").unwrap();
    let (source_id, destination_id) = (identity(&source), identity(&destination));
    let (hook_source, hook_destination, hook_outside) = (source.clone(), destination.clone(), outside.clone());
    let (result, _) = with_checkpoints(
        move |marker| {
            if marker == 'S' {
                swap_for_symlink(&hook_source.join("sub"), &hook_source.join("moved-src"), &hook_outside);
            } else if marker == 'D' {
                swap_for_symlink(&hook_destination.join("sub"), &hook_destination.join("moved-dst"), &hook_outside);
            }
        },
        || provision(&source_id, &destination_id, &["sub/a.txt"], 4096),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(read(&destination.join("moved-dst/a.txt")), "inside-source");
    assert_eq!(read(&outside.join("a.txt")), "outside-secret");
}

/// ts: provision refuses existing destination, symlinks, self-copy, and malformed stdin
///
/// The unterminated-payload case (`"a.txt"` with no trailing NUL) has no Rust equivalent: paths are
/// a `&[String]`, not a NUL-framed stdin stream. The empty-entry and escape cases keep their codes.
#[test]
fn provision_refuses_existing_destination_symlinks_self_copy_and_malformed_stdin() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    std::fs::write(source.join("a.txt"), "aaa").unwrap();
    std::fs::write(destination.join("a.txt"), "existing").unwrap();
    symlink(source.join("a.txt"), source.join("link.txt")).unwrap();
    let (source_id, destination_id) = (identity(&source), identity(&destination));

    let (exists, _) = provision(&source_id, &destination_id, &["a.txt"], 4096);
    assert_eq!(exists.unwrap_err().as_str(), "destination_exists");
    assert_eq!(read(&destination.join("a.txt")), "existing");

    let (symlinked, _) = provision(&source_id, &destination_id, &["link.txt"], 4096);
    assert_eq!(symlinked.unwrap_err().as_str(), "unsafe_source");

    let (itself, _) = provision(&source_id, &identity(&source), &["a.txt"], 4096);
    assert_eq!(itself.unwrap_err().as_str(), "unsafe_source");

    let (escape, _) = provision(&source_id, &destination_id, &["../a.txt"], 4096);
    assert_eq!(escape.unwrap_err().as_str(), "invalid_input");

    let (empty_entry, _) = provision(&source_id, &destination_id, &["a.txt", "", "a.txt"], 4096);
    assert_eq!(empty_entry.unwrap_err().as_str(), "invalid_input");
}

/// ts: provision handles >64 unique parent directories without leaking FDs
#[test]
fn provision_handles_more_than_64_unique_parent_directories_without_leaking_fds() {
    let (_s, source) = directory();
    let (_d, destination) = directory();
    let mut paths = Vec::new();
    for index in 0..70 {
        let dir = format!("d{index:02}");
        std::fs::create_dir(source.join(&dir)).unwrap();
        std::fs::write(source.join(&dir).join("f.txt"), format!("v{index}")).unwrap();
        paths.push(format!("{dir}/f.txt"));
    }
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let (result, installed) = provision(&identity(&source), &identity(&destination), &paths, 1024 * 1024);
    assert_eq!(result, Ok(()));
    assert_eq!(installed.len(), 70);
    assert_eq!(read(&destination.join("d00/f.txt")), "v0");
    assert_eq!(read(&destination.join("d69/f.txt")), "v69");
}

/// ts: list omits .git entries of any type case-insensitively and editor rejects .git segments while keeping .gitignore editable
#[test]
fn list_omits_git_entries_of_any_type_case_insensitively_and_editor_rejects_git_segments_while_keeping_gitignore_editable()
 {
    let (_s, source) = directory();
    let sub = source.join("sub");
    let links = source.join("links");
    std::fs::create_dir(&sub).unwrap();
    std::fs::create_dir(&links).unwrap();
    std::fs::write(source.join(".git"), "gitdir: /private/host/worktree\n").unwrap();
    std::fs::write(sub.join(".GIT"), "gitdir: /private/host/sub\n").unwrap();
    symlink(source.join(".gitignore"), links.join(".Git")).unwrap();
    std::fs::write(source.join(".gitignore"), "dist/\n").unwrap();
    std::fs::write(source.join(".gitattributes"), "* text=auto\n").unwrap();

    let root_id = identity(&source);
    let (root_listing, _) =
        list_confined_directory_bound(&root_id, "", Some((&root_id.device, &root_id.inode))).unwrap();
    let root_names: Vec<&str> = root_listing.iter().map(|entry| entry.name.as_str()).collect();
    assert!(root_names.contains(&".gitignore"));
    assert!(root_names.contains(&".gitattributes"));
    assert!(!root_names.contains(&".git"));

    let sub_id = file_identity(&sub);
    assert_eq!(list_confined_directory_bound(&root_id, "sub", Some((&sub_id.0, &sub_id.1))).unwrap(), (vec![], false));

    let links_id = file_identity(&links);
    assert_eq!(
        list_confined_directory_bound(&root_id, "links", Some((&links_id.0, &links_id.1))).unwrap(),
        (vec![], false)
    );

    let git_file_id = file_identity(&source.join(".git"));
    let expected_git_hash = sha256(b"gitdir: /private/host/worktree\n");
    for relative in [".git", "sub/.GIT", "links/.Git", ".git/config"] {
        assert!(
            read_confined_file(&root_id, relative, Some(&git_file_id.0), Some(&git_file_id.1)).is_err(),
            "{relative}"
        );
        let edit = edit_confined_file(
            &root_id,
            relative,
            b"bad\n",
            &expected_git_hash,
            Some(&git_file_id.0),
            Some(&git_file_id.1),
        );
        assert!(edit.is_err(), "{relative}");
    }
    assert_eq!(read(&source.join(".git")), "gitdir: /private/host/worktree\n");

    let gitignore_id = file_identity(&source.join(".gitignore"));
    read_confined_file(&root_id, ".gitignore", Some(&gitignore_id.0), Some(&gitignore_id.1)).unwrap();
    edit_confined_file(
        &root_id,
        ".gitignore",
        b"dist/\ntmp/\n",
        &sha256(b"dist/\n"),
        Some(&gitignore_id.0),
        Some(&gitignore_id.1),
    )
    .unwrap();
    assert_eq!(read(&source.join(".gitignore")), "dist/\ntmp/\n");
}
