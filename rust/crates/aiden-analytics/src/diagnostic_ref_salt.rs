//! A per-install salt for diagnostic references (`main/services/diagnostic-ref-salt.ts`): hashes
//! that let lines about one configured thing be matched without naming it. It lives beside the
//! diagnostic journal and is deleted with the rest of the diagnostic data, so references in old
//! exports cannot be linked to new ones.
//!
//! Without a bound journal (tests, early startup) the salt is random per process and never
//! written. The desktop binds its journal path once at launch; `aiden-mcp`'s server references
//! read [`diagnostic_ref_salt`] so they survive a restart and are forgotten on delete.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use aiden_core::{IdSource, RandomIds};

/// `DIAGNOSTIC_REF_SALT_FILE`.
pub const DIAGNOSTIC_REF_SALT_FILE: &str = "diagnostic-ref-salt";

#[derive(Default)]
struct State {
    /// `diagnosticJournalPath()`: the live journal's file, once one is open.
    journal: Option<PathBuf>,
    /// `cached`: the salt and the journal it was read for.
    cached: Option<(Option<PathBuf>, String)>,
}

static STATE: Mutex<State> = Mutex::new(State { journal: None, cached: None });

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn new_salt() -> String {
    let ids = RandomIds;
    let first = ids.uuid().replace('-', "");
    let second = ids.uuid().replace('-', "");
    format!("{first}{second}")
}

fn valid_salt(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn read_salt(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let text = text.trim();
    valid_salt(text).then(|| text.to_owned())
}

fn write_salt(file: &Path, salt: &str) {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let Ok(mut handle) = options.open(file) else { return };
    drop(handle.set_len(0));
    drop(handle.write_all(format!("{salt}\n").as_bytes()));
}

/// Bind the salt to the live journal's file (or `None` when no journal is open). A different
/// journal invalidates the cached salt.
pub fn bind_diagnostic_ref_salt_journal(journal: Option<&Path>) {
    let mut state = lock();
    let journal = journal.map(Path::to_path_buf);
    if state.journal != journal {
        state.journal = journal;
        state.cached = None;
    }
}

/// The salt for this install, cached per journal path.
pub fn diagnostic_ref_salt() -> String {
    let mut state = lock();
    if let Some((journal, salt)) = &state.cached
        && *journal == state.journal
    {
        return salt.clone();
    }
    let journal = state.journal.clone();
    let mut salt = None;
    if let Some(journal) = &journal {
        let file = journal.with_file_name(DIAGNOSTIC_REF_SALT_FILE);
        salt = read_salt(&file);
        if salt.is_none() {
            let fresh = new_salt();
            write_salt(&file, &fresh);
            salt = Some(fresh);
        }
    }
    let salt = salt.unwrap_or_else(new_salt);
    state.cached = Some((journal, salt.clone()));
    salt
}

/// `forgetDiagnosticRefSalt`: the file was deleted with the diagnostic data.
pub fn forget_diagnostic_ref_salt() {
    lock().cached = None;
}
