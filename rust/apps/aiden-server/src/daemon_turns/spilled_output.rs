//! The whole output of a long command, in a private file while the turn runs
//! (`spillShellOutputToTempFile`, `main/services/bounded-shell-command.ts`; its limits per turn are
//! `packages/cli/src/daemon-chats.ts`'s). The result the model sees is cut and says where the file is.
//!
//! Main forgets the files of a server that was killed. Here the turn keeps each file locked, and
//! whoever starts next removes the ones nobody holds ([`remove_leftovers`]). The names differ from
//! main's, whose live files carry no lock.
//!
//! port-of: main/services/bounded-shell-command.test.ts

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_shared::command_output::CommandOutputRedactor;
use aiden_tools::coding::CommandOutputSpill;
use rustix::fs::{Mode, OFlags, open};

use super::lock;

/// `MAX_SPILLED_SHELL_FILES_PER_TURN`.
const MAX_FILES: usize = 8;
/// `DEFAULT_MAX_SPILL_BYTES`.
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Text past the cap that is masked with the rest, so that no secret is cut in two by the cap.
const CUT_MARGIN: usize = 64 * 1024;
/// `SPILL_OPEN_MAX_ATTEMPTS`.
const OPEN_ATTEMPTS: usize = 3;
const PREFIX: &str = "aiden-cmd-output-serve-";
const SUFFIX: &str = ".log";

/// The temporary folder of the server's environment.
pub(super) fn temporary_folder(env: &EnvSnapshot) -> PathBuf {
    let named = env.get("TMPDIR").map(PathBuf::from).filter(|dir| dir.is_absolute());
    named.unwrap_or_else(std::env::temp_dir)
}

/// The files of one turn, oldest first. Dropping it removes them, however the turn ended.
pub(super) struct TurnSpills(Arc<Files>);

struct Files {
    folder: PathBuf,
    /// Each file with the lock that says the turn still runs. `None` once the turn is over.
    kept: Mutex<Option<VecDeque<(PathBuf, File)>>>,
}

impl TurnSpills {
    pub(super) fn new(env: &EnvSnapshot) -> Self {
        Self(Arc::new(Files { folder: temporary_folder(env), kept: Mutex::new(Some(VecDeque::new())) }))
    }

    /// What `run_command` hands its long results to.
    pub(super) fn spill(&self) -> CommandOutputSpill {
        let files = Arc::clone(&self.0);
        Arc::new(move |text| files.save(text))
    }
}

impl Drop for TurnSpills {
    fn drop(&mut self) {
        let kept = lock(&self.0.kept).take();
        kept.into_iter().flatten().for_each(remove);
    }
}

impl Files {
    /// A file that cannot be written leaves the result without one.
    fn save(&self, text: &str) -> Option<PathBuf> {
        let saved = create(&self.folder, &private_copy(text, MAX_BYTES)).ok()?;
        let path = saved.0.clone();
        let mut kept = lock(&self.kept);
        let Some(files) = kept.as_mut() else {
            // The command outlived its turn.
            remove(saved);
            return None;
        };
        files.push_back(saved);
        while files.len() > MAX_FILES {
            files.pop_front().into_iter().for_each(remove);
        }
        Some(path)
    }
}

fn remove((path, _held): (PathBuf, File)) {
    fs::remove_file(path).ok();
}

/// What the file holds: `text` without credentials, cut after `max_bytes`.
fn private_copy(text: &str, max_bytes: usize) -> String {
    let mut raw = &text[..text.floor_char_boundary(max_bytes.saturating_add(CUT_MARGIN))];
    if raw.len() < text.len() {
        let margin = raw.floor_char_boundary(max_bytes);
        let end = raw[margin..].rfind('\n').or_else(|| raw[margin..].rfind(char::is_whitespace));
        raw = &raw[..end.map_or(raw.len(), |at| margin + at)];
    }
    let mut redactor = CommandOutputRedactor::new();
    let mut shown = redactor.push(raw);
    shown.push_str(redactor.open_line());
    if raw.len() < text.len() || shown.len() > max_bytes {
        shown.truncate(shown.floor_char_boundary(max_bytes));
        shown.push_str(&format!("\n[Spilled output truncated at {max_bytes} bytes]"));
    }
    shown
}

/// Writes `text` to a new file that only this user can read, and holds its lock.
fn create(folder: &Path, text: &str) -> io::Result<(PathBuf, File)> {
    for _ in 0..OPEN_ATTEMPTS {
        let path = folder.join(format!("{PREFIX}{}{SUFFIX}", uuid::Uuid::new_v4()));
        let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        // A server that starts right now may have taken the new file for a leftover.
        if file.try_lock().is_err() || file.metadata()?.nlink() == 0 {
            fs::remove_file(&path).ok();
            continue;
        }
        if let Err(error) = file.write_all(text.as_bytes()) {
            fs::remove_file(&path).ok();
            return Err(error);
        }
        return Ok((path, file));
    }
    Err(io::Error::other("no unique file for the command's output"))
}

/// Removes the files of turns that never ended: their server was killed. A file whose turn still runs,
/// in this process or another, is locked and stays.
pub(super) fn remove_leftovers(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else { return };
    let ours = |name: &str| name.starts_with(PREFIX) && name.ends_with(SUFFIX);
    for path in entries.flatten().filter(|entry| entry.file_name().to_str().is_some_and(ours)).map(|entry| entry.path())
    {
        remove_leftover(&path).ok();
    }
}

fn remove_leftover(path: &Path) -> io::Result<()> {
    let named = fs::symlink_metadata(path)?;
    if !named.is_file() || named.uid() != rustix::process::getuid().as_raw() {
        return Ok(());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty())?);
    let opened = file.metadata()?;
    if (opened.dev(), opened.ino()) == (named.dev(), named.ino()) && file.try_lock().is_ok() {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn turn(folder: &Path) -> TurnSpills {
        TurnSpills::new(&EnvSnapshot::from_pairs([("TMPDIR", folder.to_str().unwrap())]))
    }

    /// ts: spillShellOutputToTempFile creates a 0o600 temp file, enforces maxSpillBytes, and cleans up cleanly
    #[test]
    fn a_file_is_private_whole_and_gone_with_its_turn() {
        let folder = tempfile::tempdir().unwrap();
        let turn = turn(folder.path());
        let text = "line 1\nline 2\n".repeat(100);
        let path = turn.spill()(&text).unwrap();
        assert_eq!(path.parent(), Some(folder.path()));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        let late = turn.spill();
        drop(turn);
        assert!(!path.exists());
        assert_eq!(late(&text), None, "a command that outlived its turn");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

        let cut = private_copy(&"é".repeat(500), 101);
        assert_eq!(cut, format!("{}\n[Spilled output truncated at 101 bytes]", "é".repeat(50)));
    }

    #[test]
    fn a_credential_is_masked_also_where_the_cap_cuts() {
        let key = "sk-proj-abcdefghijklmnopqrstuvwxyz0123456789ABCD";
        let text = format!("first\nOPENAI_API_KEY={key}\nlast");
        let shown = private_copy(&text, MAX_BYTES);
        assert!(shown.starts_with("first\n") && shown.ends_with("\nlast") && !shown.contains("sk-proj-"), "{shown}");
        // The cap falls inside the key, and the output goes on for longer than the margin.
        let long = format!("{}{text}\n{}", "x".repeat(40), "tail\n".repeat(CUT_MARGIN));
        let at = long.find(key).unwrap() + 20;
        assert!(!private_copy(&long, at).contains("sk-proj-"));
    }

    #[test]
    fn a_start_removes_what_a_killed_server_left_and_nothing_else() {
        let folder = tempfile::tempdir().unwrap();
        let running = turn(folder.path());
        let live = running.spill()("live").unwrap();
        // A killed process leaves its file and no lock.
        let left = folder.path().join(format!("{PREFIX}{}{SUFFIX}", uuid::Uuid::new_v4()));
        fs::write(&left, "left").unwrap();
        let mains = folder.path().join(format!("aiden-cmd-output-{}.log", uuid::Uuid::new_v4()));
        fs::write(&mains, "a desktop turn's").unwrap();
        let target = folder.path().join("target.txt");
        fs::write(&target, "elsewhere").unwrap();
        std::os::unix::fs::symlink(&target, folder.path().join(format!("{PREFIX}link{SUFFIX}"))).unwrap();
        remove_leftovers(folder.path());
        assert!(!left.exists());
        assert!(live.exists() && mains.exists() && target.exists());
        // The turn's own end still removes its file.
        drop(running);
        assert!(!live.exists());
    }
}
