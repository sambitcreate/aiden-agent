//! The folder an earlier version of this server gave a Bot, `bots/<id>/workspace`. What the Bot made
//! there is copied to the managed home every app uses. The old folder is only read, and goes when the
//! person deletes the Bot.

use std::collections::BTreeSet;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;

use aiden_bot_runtime::harness_host::bot_id_from_directory_name;

use super::super::*;

/// The folder in `bots` named after the id itself. None when that name can't be this Bot's own.
pub(super) fn old_folder(bots: &Path, bot_id: &str) -> Option<PathBuf> {
    let anothers = bot_id_from_directory_name(bot_id).is_some_and(|other| other != bot_id);
    (!bot_id.contains('/') && !bot_id.starts_with('.') && !anothers).then(|| bots.join(bot_id))
}

/// Removes what an earlier version of this server kept for a deleted Bot. Whatever else is in the folder
/// stays, and the folder with it. No link is followed.
pub(super) fn remove_old_folder(bots: &Path, bot_id: &str) -> Result<(), String> {
    let Some(folder) = old_folder(bots, bot_id) else { return Ok(()) };
    // By its exact name: a disk may take one name for another.
    let entries = fs::read_dir(bots).map_err(|error| format!("{} could not be read: {error}", bots.display()))?;
    let own = entries.flatten().find(|entry| entry.file_name() == bot_id);
    if !own.is_some_and(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())) {
        return Ok(());
    }
    let workspace = folder.join("workspace");
    if fs::symlink_metadata(&workspace).is_ok_and(|info| info.is_dir()) {
        remove_tree(&workspace)?;
    } else {
        remove_file(&workspace)?;
    }
    remove_file(&folder.join("memory.md"))?;
    match fs::remove_dir(&folder) {
        Err(error) if !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty) => {
            Err(format!("{} could not be removed: {error}", folder.display()))
        }
        _ => Ok(()),
    }
}

/// Beside the Bot's conversation: the names that were dealt with, so that a file the Bot removes later
/// does not come back.
const BROUGHT_OVER: &str = "serve-folder-imported.json";
const STAGING: &str = "serve-folder-staging";

/// Copies what is new in `old` to `home`. `bot_dir` holds the record. Gives back what it left out.
pub(super) fn bring_over_folder(old: &Path, home: &Path, bot_dir: &Path) -> Result<Vec<String>, String> {
    if !fs::symlink_metadata(old).is_ok_and(|info| info.is_dir()) {
        return Ok(Vec::new());
    }
    let record = bot_dir.join(BROUGHT_OVER);
    let mut names: BTreeSet<String> = read_json::<BTreeSet<String>>(&record)?.unwrap_or_default();
    let (known, mut left) = (names.len(), Vec::new());
    let staging = bot_dir.join(STAGING);
    for entry in fs::read_dir(old).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if names.contains(&name) {
            continue;
        }
        let to = home.join(entry.file_name());
        if fs::symlink_metadata(&to).is_ok() {
            left.push(format!("{name}: the name is taken"));
            names.insert(name);
            continue;
        }
        remove_tree(&staging)?;
        ensure_private_dir_0700(&staging)?;
        let staged = staging.join(entry.file_name());
        let copied = copy_tree(&entry.path(), &staged)
            .and_then(|()| same_tree(&entry.path(), &staged))
            .and_then(|()| fs::rename(&staged, &to));
        match copied {
            Ok(()) => drop(names.insert(name)),
            // It is tried again the next time.
            Err(error) => left.push(format!("{name}: {error}")),
        }
    }
    if names.len() > known {
        atomic_json(&record, &json!(names))?;
    }
    remove_tree(&staging)?;
    Ok(left)
}

fn remove_tree(dir: &Path) -> Result<(), String> {
    removed(dir, fs::remove_dir_all(dir))
}

pub(super) fn remove_file(file: &Path) -> Result<(), String> {
    removed(file, fs::remove_file(file))
}

fn removed(what: &Path, done: std::io::Result<()>) -> Result<(), String> {
    match done {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(format!("{} could not be removed: {error}", what.display()))
        }
        _ => Ok(()),
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let info = fs::symlink_metadata(from)?;
    if info.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if info.is_file() {
        return fs::copy(from, to).map(drop);
    }
    if !info.is_dir() {
        return Err(std::io::Error::other("not a file or a folder"));
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let name = entry?.file_name();
        copy_tree(&from.join(&name), &to.join(&name))?;
    }
    // Its owner can always move and remove it.
    fs::set_permissions(to, fs::Permissions::from_mode(info.permissions().mode() | 0o700))
}

/// Fails unless `copy` holds everything `from` does, byte for byte.
fn same_tree(from: &Path, copy: &Path) -> std::io::Result<()> {
    let info = fs::symlink_metadata(from)?;
    let same = if info.is_symlink() {
        fs::read_link(from)? == fs::read_link(copy)?
    } else if info.is_dir() {
        for entry in fs::read_dir(from)? {
            let name = entry?.file_name();
            same_tree(&from.join(&name), &copy.join(&name))?;
        }
        true
    } else {
        same_bytes(from, copy)?
    };
    if same { Ok(()) } else { Err(std::io::Error::other("the copy differs")) }
}

fn same_bytes(from: &Path, copy: &Path) -> std::io::Result<bool> {
    let (from, copy) = (fs::File::open(from)?, fs::File::open(copy)?);
    if from.metadata()?.len() != copy.metadata()?.len() {
        return Ok(false);
    }
    let (mut from, mut copy) = (std::io::BufReader::new(from).bytes(), std::io::BufReader::new(copy).bytes());
    loop {
        match (from.next().transpose()?, copy.next().transpose()?) {
            (None, None) => return Ok(true),
            (one, other) if one != other => return Ok(false),
            _ => {}
        }
    }
}
