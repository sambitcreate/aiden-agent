//! The conversation files Electron v0.75.0 gives a Bot's routines: `routines/<dir>/session.sqlite` in
//! the Bot's folder (`openRoutine` in `main/services/bot-runtime/harness-host.ts`).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use aiden_bots::open_work::host_origin::bot_routine_task_id_of;

use super::{BOT_SESSION_FILE, BotHarnessHostError, bot_id_from_directory_name, directory_name, is_safe_id};
use crate::pi_session::{SavedRequest, saved_request};

/// `BOT_ROUTINES_DIR`
pub const BOT_ROUTINES_DIR: &str = "routines";

/// Validate a routine id the way a Bot's is.
pub fn assert_routine_id(routine_id: &str) -> Result<(), BotHarnessHostError> {
    if is_safe_id(routine_id) { Ok(()) } else { Err(BotHarnessHostError::InvalidRoutineId(routine_id.to_owned())) }
}

/// The folder of a routine under `routines/`, named the way a Bot's is.
pub fn routine_directory_name(routine_id: &str) -> Result<String, BotHarnessHostError> {
    assert_routine_id(routine_id)?;
    Ok(directory_name(routine_id))
}

/// Inverse of [`routine_directory_name`], or `None` for any name it would never produce.
pub fn routine_id_from_directory_name(name: &str) -> Option<String> {
    bot_id_from_directory_name(name)
}

/// The routines with a folder in `routines`. None when there is no such folder.
pub(super) fn routine_ids(routines: &Path) -> std::io::Result<Vec<String>> {
    let folders = match std::fs::read_dir(routines) {
        Ok(folders) => folders,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let named = folders.flatten().filter(|folder| folder.file_type().is_ok_and(|kind| kind.is_dir()));
    Ok(named.filter_map(|folder| routine_id_from_directory_name(folder.file_name().to_str()?)).collect())
}

/// What the routine files under `bot_dir` say about `request_id`. None when no routine was sent it.
/// The files are only read. `Err` when one that may have it can't be, unless another one has it: a
/// request that names its routine was only ever sent in that routine's own file (`routineId` in
/// `main/services/scheduled-bot-routines.ts`).
pub(super) fn request_in_routine_files(bot_dir: &Path, request_id: &str) -> Result<Option<SavedRequest>, String> {
    let routines = match std::fs::read_dir(bot_dir.join(BOT_ROUTINES_DIR)) {
        Ok(routines) => routines,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let own = bot_routine_task_id_of(request_id).and_then(|routine| routine_directory_name(routine).ok());
    let mut unreadable = None;
    for routine in routines {
        let elsewhere = match (&own, &routine) {
            (Some(own), Ok(routine)) => routine.file_name() != own.as_str(),
            _ => false,
        };
        let found = routine.map_err(|error| error.to_string()).and_then(|routine| {
            let session = routine.path().join(BOT_SESSION_FILE);
            match std::fs::metadata(&session) {
                Ok(_) => saved_request(&session, request_id).map_err(|error| error.to_string()),
                Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
                Err(error) => Err(error.to_string()),
            }
        });
        match found {
            Ok(Some(request)) => return Ok(Some(request)),
            Ok(None) => {}
            Err(_) if elsewhere => {}
            Err(error) => unreadable = Some(error),
        }
    }
    unreadable.map_or(Ok(None), Err)
}

/// Removes the folder of a Bot nobody knows any more, with its routines' folders. `false`, and nothing
/// is removed, when anything but the sessions' own files is in it.
pub(super) fn remove_session_folder(dir: &Path) -> std::io::Result<bool> {
    let Some(mut found) = session_files(dir)? else { return Ok(false) };
    if let Some(routines) = found.routines.take() {
        for routine in std::fs::read_dir(&routines)? {
            let routine = routine?;
            // Routines get their folder's name the way Bots do.
            let named = routine.file_name().to_str().and_then(routine_id_from_directory_name).is_some();
            if !named || !routine.file_type()?.is_dir() {
                return Ok(false);
            }
            match session_files(&routine.path())? {
                Some(own) if own.routines.is_none() => found.files.extend(own.files),
                _ => return Ok(false),
            }
            found.folders.push(routine.path());
        }
        found.folders.push(routines);
    }
    for file in found.files {
        std::fs::remove_file(file)?;
    }
    // Fails when something was put there meanwhile, which then stays.
    found.folders.iter().map(PathBuf::as_path).chain([dir]).try_for_each(std::fs::remove_dir)?;
    Ok(true)
}

#[derive(Default)]
struct SessionFiles {
    files: Vec<PathBuf>,
    routines: Option<PathBuf>,
    folders: Vec<PathBuf>,
}

/// What `dir` holds when that is nothing but a session's own (the database, its side files, and the
/// copies and records named after it) and the folder of the routines. None when anything else is in it.
fn session_files(dir: &Path) -> std::io::Result<Option<SessionFiles>> {
    let mut found = SessionFiles::default();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let (name, kind) = (entry.file_name(), entry.file_type()?);
        let side = name.to_str().and_then(|name| name.strip_prefix(BOT_SESSION_FILE));
        if side.is_some_and(|side| side.is_empty() || side.starts_with(['-', '.'])) && kind.is_file() {
            found.files.push(entry.path());
        } else if name == BOT_ROUTINES_DIR && kind.is_dir() {
            found.routines = Some(entry.path());
        } else {
            return Ok(None);
        }
    }
    Ok(Some(found))
}
