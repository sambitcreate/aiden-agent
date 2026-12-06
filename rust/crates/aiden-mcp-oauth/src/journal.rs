//! `main/services/mcp-credential-cleanup.ts`'s durable journal: `pending-mcp-credential-cleanup.json`
//! in userData. A save or removal writes the pending cleanup before the portable config is
//! published, so a crash between the publication and the credential deletion leaves a file the
//! next launch reconciles. [`McpPendingJournalState`] is the process's one writer's memory of
//! whether anything can be pending: once it has read, written or cleared the file it does not
//! re-read to answer [`McpCredentialCleanupJournal::known_empty`].

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use aiden_fs::durable::{WriteAtomic, write_json_atomic};
use aiden_fs::read::read_regular_utf8_file;

use crate::cleanup::{PendingMcpCredentialCleanup, parse_pending_mcp_credential_cleanup};

/// The journal's file name (`FILE`).
pub const PENDING_MCP_CREDENTIAL_CLEANUP_FILE: &str = "pending-mcp-credential-cleanup.json";

/// The file's mode: owner read/write only (`mode: 0o600`).
const JOURNAL_MODE: u32 = 0o600;

/// `McpPendingJournalState`: what this process knows about the journal file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum JournalState {
    /// Nothing has been read or written yet, or a read/write failed.
    #[default]
    Unknown,
    /// The file is absent.
    Empty,
    /// A cleanup is (or may be) pending.
    Pending,
}

/// The process's memory of the journal (`McpPendingJournalState`).
#[derive(Debug, Default)]
pub struct McpPendingJournalState {
    state: Mutex<JournalState>,
}

impl McpPendingJournalState {
    /// `knownEmpty`: the file is known to be absent, so reconciliation can skip the read.
    pub fn known_empty(&self) -> bool {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) == JournalState::Empty
    }

    /// `observed(pending)`.
    pub fn observed(&self, pending: bool) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) =
            if pending { JournalState::Pending } else { JournalState::Empty };
    }

    /// `written`: pending from before the first byte, so a failed write still reads next time.
    pub fn written(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = JournalState::Pending;
    }

    /// `cleared`.
    pub fn cleared(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = JournalState::Empty;
    }

    /// `uncertain`: a failed read or write leaves the file's content unknown.
    pub fn uncertain(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = JournalState::Unknown;
    }
}

/// The durable credential-cleanup journal (`mcp-credential-cleanup.ts`'s file functions).
#[derive(Debug)]
pub struct McpCredentialCleanupJournal {
    path: PathBuf,
    state: McpPendingJournalState,
}

impl McpCredentialCleanupJournal {
    /// The journal in `user_data` (`journalPath()`).
    pub fn new(user_data: &Path) -> Self {
        Self::at(user_data.join(PENDING_MCP_CREDENTIAL_CLEANUP_FILE))
    }

    /// The journal at an explicit path (tests and explicit profiles).
    pub fn at(path: PathBuf) -> Self {
        Self { path, state: McpPendingJournalState::default() }
    }

    /// The file the journal lives in.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// This process's memory of the file.
    pub fn state(&self) -> &McpPendingJournalState {
        &self.state
    }

    /// `knownEmpty()`.
    pub fn known_empty(&self) -> bool {
        self.state.known_empty()
    }

    /// `readPending`: the pending cleanup, or `None` when the file is absent. A missing file is
    /// observed as empty; anything else that fails leaves the state uncertain and is returned.
    pub fn read(&self) -> Result<Option<PendingMcpCredentialCleanup>, String> {
        let text = match read_regular_utf8_file(&self.path) {
            Ok(text) => text,
            Err(error) if error.is_not_found() => {
                self.state.observed(false);
                return Ok(None);
            }
            Err(error) => {
                self.state.uncertain();
                return Err(error.to_string());
            }
        };
        let value = aiden_json::parse(&text).map_err(|error| {
            self.state.uncertain();
            error.to_string()
        })?;
        let pending = parse_pending_mcp_credential_cleanup(&value).inspect_err(|_| {
            self.state.uncertain();
        })?;
        self.state.observed(true);
        Ok(Some(pending))
    }

    /// `writePending`: stage the record durably (a uniquely named sibling, flushed, renamed over
    /// the journal, then the directory flushed) so a reader sees the previous whole file or the new
    /// one, never a mix.
    pub fn write(&self, pending: &PendingMcpCredentialCleanup) -> Result<(), String> {
        self.state.written();
        write_json_atomic(
            &self.path,
            &pending.to_value(),
            aiden_fs::durable::WriteJson {
                space: Some(2),
                trailing_newline: true,
                write: WriteAtomic { mode: Some(JOURNAL_MODE), ..WriteAtomic::default() },
            },
        )
        .map_err(|error| {
            self.state.uncertain();
            error.to_string()
        })
    }

    /// `clearPending`: remove the journal and flush its directory so the removal survives a crash.
    pub fn clear(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                self.state.uncertain();
                return Err(error.to_string());
            }
        }
        if let Some(directory) = self.path.parent()
            && let Err(error) = aiden_fs::durable::sync_directory(directory)
        {
            self.state.uncertain();
            return Err(error.to_string());
        }
        self.state.cleared();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{PendingCleanupKind, mcp_credential_cleanup_snapshot};
    use aiden_mcp::server::{McpServer, McpTransport};

    fn server() -> McpServer {
        McpServer {
            id: "s1".to_owned(),
            name: "One".to_owned(),
            transport: McpTransport::Http,
            url: Some("https://example.test/mcp".to_owned()),
            enabled: true,
            ..McpServer::default()
        }
    }

    /// A journal whose file name, pretty two-space JSON and trailing newline match TS, and whose
    /// mode keeps the record private.
    #[test]
    fn the_journal_file_is_ts_shaped_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let journal = McpCredentialCleanupJournal::new(dir.path());
        assert!(!journal.known_empty(), "nothing was read or written yet");
        let server = server();
        let pending = crate::cleanup::pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap();
        journal.write(&pending).unwrap();

        let path = dir.path().join(PENDING_MCP_CREDENTIAL_CLEANUP_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("}\n"), "a trailing newline: {text:?}");
        let expected = aiden_json::to_string_pretty(&pending.to_value());
        assert_eq!(text, format!("{expected}\n"));
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600, "the journal is owner-only");
        assert!(!journal.known_empty(), "a write leaves the journal possibly pending");

        let read = journal.read().unwrap().unwrap();
        assert_eq!(read, pending);
        assert!(journal.read().unwrap().is_some(), "the file stays until it is cleared");

        journal.clear().unwrap();
        assert!(journal.known_empty());
        assert!(!path.exists());
        assert_eq!(journal.read().unwrap(), None, "a cleared journal reads as absent");
        assert!(journal.known_empty());
    }

    /// A malformed journal is an error (not "nothing pending") so reconciliation retries instead of
    /// silently keeping credentials the config no longer authorizes.
    #[test]
    fn a_malformed_journal_is_uncertain_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PENDING_MCP_CREDENTIAL_CLEANUP_FILE);
        std::fs::write(&path, "{\"version\":2}").unwrap();
        let journal = McpCredentialCleanupJournal::new(dir.path());
        assert!(journal.read().is_err());
        assert!(!journal.known_empty());
    }

    /// Retired journals drop their hashes and client name, exactly as `parseSnapshot` does, so a
    /// cleanup queued by an older app version still resolves.
    #[test]
    fn an_old_journal_still_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PENDING_MCP_CREDENTIAL_CLEANUP_FILE);
        let server = server();
        let snapshot = mcp_credential_cleanup_snapshot(&server).to_value();
        let pending = crate::cleanup::PendingMcpCredentialCleanup {
            version: 1,
            kind: PendingCleanupKind::Replace,
            server_id: server.id.clone(),
            previous: Some(crate::cleanup::McpCredentialConnectionSnapshot::from_value(&snapshot).unwrap().unwrap()),
            target: None,
        };
        let text = aiden_json::to_string_pretty(&pending.to_value());
        std::fs::write(&path, text).unwrap();
        let read = McpCredentialCleanupJournal::new(dir.path()).read().unwrap().unwrap();
        assert_eq!(read.server_id, server.id);
    }
}
