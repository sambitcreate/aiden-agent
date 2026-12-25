//! The folder an earlier version of this server gave a Bot, `bots/<id>/workspace`. What the Bot made
//! there is copied to the managed home every app uses. The old folder is only read.

use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;

use super::super::*;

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
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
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
