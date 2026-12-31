//! `main/services/pi-compaction-session-store.ts`: the per-chat Pi journal store: create/open
//! the newest valid journal, quarantine corrupt duplicates and fall back, keep the index of
//! private paths, quarantine indeterminate writes, inspect history without opening a session,
//! delete with the chat and reconcile orphans.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_runtime::journal::{
    AIDEN_METADATA_KEY, AIDEN_METADATA_NAMESPACE, JournalSession, parse_old_pi_v4_header, upgrade_old_pi_v4_file,
};
use aiden_agent_runtime::session::{EntryKind, SessionEntry, SessionPort, recover_uncommitted_transaction};
use aiden_core::{Clock, IdSource, RandomIds};
use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::inspected::InspectedJournals;
use crate::openings::Openings;
use crate::session_migration::{
    MIGRATION_RECEIPT_SUFFIX, PI084_BACKUP_SUFFIX, V3_BACKUP_SUFFIX, current_journal_header_owns_chat,
    is_completed_empty_migration, is_disposable_pi084_backup, journal_header_owns_chat, migrate_pi_session_journal,
};

/// The index file.
pub const JOURNAL_INDEX_FILE: &str = "aiden-journal-index.json";
const SESSION_METADATA_KIND: &str = "aiden-chat-compaction-v1";

/// A journal store failure.
#[derive(Debug)]
pub enum StoreError {
    /// Filesystem error (its kind is observable, as the TS error codes are).
    Io(io::Error),
    /// A closed app-owned message.
    Message(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Message(message) => write!(f, "{message}"),
        }
    }
}
impl std::error::Error for StoreError {}
impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<String> for StoreError {
    fn from(error: String) -> Self {
        Self::Message(error)
    }
}
impl From<aiden_agent_runtime::session::SessionError> for StoreError {
    fn from(error: aiden_agent_runtime::session::SessionError) -> Self {
        Self::Message(error.0)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn message(text: impl Into<String>) -> StoreError {
    StoreError::Message(text.into())
}

/// The root the store opens against (`root: async () => root`; the throwing closure only in
/// inspection tests).
#[derive(Clone)]
pub enum JournalRoot {
    /// A directory (created on first open).
    Fixed(PathBuf),
    /// A root that refuses to initialize (inspection must not initialize the repository).
    Failing(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct JournalIndex {
    version: f64,
    chats: BTreeMap<String, Vec<String>>,
}

struct Quarantine {
    settled: Mutex<bool>,
    notify: tokio::sync::Notify,
}

/// `PiCompactionSessionStore`.
pub struct PiCompactionSessionStore {
    root: JournalRoot,
    read_only_root: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    sessions: Mutex<BTreeMap<String, Arc<JournalSession>>>,
    opening: Openings,
    quarantined: Arc<Mutex<BTreeMap<String, Arc<Quarantine>>>>,
    index_mutation: tokio::sync::Mutex<()>,
    inspected: InspectedJournals,
}

fn safe_session_id(chat_id: &str) -> bool {
    !chat_id.is_empty()
        && chat_id.len() <= 200
        && chat_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && chat_id != "."
        && chat_id != ".."
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn index_path(root: &Path) -> PathBuf {
    root.join(JOURNAL_INDEX_FILE)
}

/// A journal's ownership and whether it holds private conversation body.
#[derive(Debug, Clone)]
pub struct JournalInspection {
    /// Owning chat id.
    pub chat_id: String,
    /// Any body record beyond the empty-session scaffolding.
    pub has_body: bool,
}

/// The ownership record every Aiden chat journal starts with.
fn ownership_metadata(chat_id: &str) -> Object {
    let mut metadata = Object::new();
    metadata.insert("kind", Value::from(SESSION_METADATA_KIND));
    metadata.insert("chatId", Value::from(chat_id));
    metadata
}

fn parse_metadata_owner(metadata: &Value) -> Option<&str> {
    let record = metadata.as_object()?;
    if record.get("kind").and_then(Value::as_str) != Some(SESSION_METADATA_KIND) {
        return None;
    }
    record.get("chatId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

/// `inspectJournalHistory`: header ownership plus whether any substantive body exists.
pub fn inspect_journal_history(path: &Path) -> Result<JournalInspection, StoreError> {
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut open_journal(path)?, &mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split('\n');
    let header_line = lines.next().unwrap_or("");
    let header = aiden_json::parse(header_line)
        .map_err(|_| message("Pi journal history contains an unreadable session header."))?;
    let record =
        header.as_object().ok_or_else(|| message("Pi journal history contains an unreadable session header."))?;
    let header_id = record.get("id").and_then(Value::as_str).filter(|id| !id.is_empty());
    let Some(header_id) = header_id else {
        return Err(message("Pi journal history contains an unreadable session header."));
    };
    let legacy = record.get("type").and_then(Value::as_str) == Some("session");
    let current = record.get("kind").and_then(Value::as_str) == Some("header")
        && record.get("v").and_then(Value::as_f64) == Some(4.0)
        && record.get("storageVersion").and_then(Value::as_f64) == Some(1.0);
    let old = record.get("kind").and_then(Value::as_str) == Some("header")
        && record.get("version").and_then(Value::as_f64) == Some(4.0);
    if !legacy && !current && !old {
        return Err(message("Pi journal history contains an unreadable session header."));
    }
    let mut chat_id = header_id.to_owned();
    if let Some(owner) = record.get("metadata").and_then(parse_metadata_owner) {
        chat_id = owner.to_owned();
    }
    let mut has_body = false;
    for line in lines {
        if current {
            if line.bytes().all(|b| matches!(b, b'\t' | b'\n' | b'\r' | b' ')) {
                continue;
            }
            let Ok(value) = aiden_json::parse(line) else {
                has_body = true;
                break;
            };
            let substantive = match value.as_object() {
                None => true,
                Some(record) => {
                    if record.get("kind").and_then(Value::as_str) != Some("value")
                        || record.get("op").and_then(Value::as_str) != Some("set")
                    {
                        true
                    } else if record.get("namespace").and_then(Value::as_str) == Some("pi.branch.tip")
                        && record.get("key").and_then(Value::as_str) == Some("main")
                        && record.get("value").is_some_and(|value| value.is_null())
                    {
                        false
                    } else if record.get("namespace").and_then(Value::as_str) == Some(AIDEN_METADATA_NAMESPACE)
                        && record.get("key").and_then(Value::as_str) == Some(AIDEN_METADATA_KEY)
                    {
                        parse_metadata_owner(&record.get("value").cloned().unwrap_or(Value::Null))
                            != Some(chat_id.as_str())
                    } else {
                        true
                    }
                }
            };
            if substantive {
                has_body = true;
                break;
            }
        } else if line.bytes().any(|b| !matches!(b, b'\t' | b'\n' | b'\r' | b' ')) {
            has_body = true;
            break;
        }
    }
    Ok(JournalInspection { chat_id, has_body })
}

/// What a walk of the journals does with an entry that cannot be one: a link, a pipe, or a folder
/// that cannot be read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strays {
    /// `tolerateInvalidEntries`: leave it where it is and go on.
    Skip,
    /// The walk answers a question about every journal, so it fails.
    Refuse,
}

/// `scanPiJournalTree`: every file under `root` whose name holds `.jsonl`.
fn journal_files(root: &Path, strays: Strays) -> Result<Vec<PathBuf>, StoreError> {
    let mut out = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) if strays == Strays::Skip && directory != root => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            let refused = if file_type.is_symlink() {
                "Pi journal history contains an uninspectable symbolic link."
            } else if file_type.is_dir() {
                directories.push(path);
                continue;
            } else if !entry.file_name().to_string_lossy().contains(".jsonl") {
                continue;
            } else if file_type.is_file() {
                out.push(path);
                continue;
            } else {
                "Pi journal discovery found a non-regular file."
            };
            if strays == Strays::Refuse {
                return Err(message(refused));
            }
        }
    }
    Ok(out)
}

/// Opens a journal for reading. A link is not followed and a pipe neither blocks nor counts.
fn open_journal(path: &Path) -> Result<fs::File, StoreError> {
    let file = aiden_fs::open_no_follow(path)?;
    if !file.metadata()?.is_file() {
        return Err(message("Pi journal discovery found a non-regular file."));
    }
    Ok(file)
}

fn is_backup(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    name.ends_with(".v3-backup") || name.ends_with(".pi084-backup") || name.ends_with(".migration-v1.json")
}

/// The first physical line, read at most [`crate::session_migration::JOURNAL_HEADER_SCAN_BYTES`].
fn read_header_line(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = open_journal(path).ok()?;
    let mut buffer = vec![0u8; crate::session_migration::JOURNAL_HEADER_SCAN_BYTES as usize];
    let read = file.read(&mut buffer).ok()?;
    let text = String::from_utf8_lossy(&buffer[..read]).to_string();
    Some(text.split('\n').next().unwrap_or("").to_owned())
}

fn artifact_path(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

impl PiCompactionSessionStore {
    /// A store over `root`.
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self {
            root: JournalRoot::Fixed(root.into()),
            read_only_root: None,
            clock,
            ids,
            sessions: Mutex::new(BTreeMap::new()),
            opening: Openings::default(),
            quarantined: Arc::new(Mutex::new(BTreeMap::new())),
            index_mutation: tokio::sync::Mutex::new(()),
            inspected: InspectedJournals::default(),
        }
    }
    /// A store whose inspection reads `read_only_root` and whose open path is `root`.
    pub fn with_roots(
        root: JournalRoot,
        read_only_root: PathBuf,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        Self {
            root,
            read_only_root: Some(read_only_root),
            clock,
            ids,
            sessions: Mutex::new(BTreeMap::new()),
            opening: Openings::default(),
            quarantined: Arc::new(Mutex::new(BTreeMap::new())),
            index_mutation: tokio::sync::Mutex::new(()),
            inspected: InspectedJournals::default(),
        }
    }

    /// The open journal's path for `chat_id`, when the store has it open.
    pub fn path_of(&self, chat_id: &str) -> Option<PathBuf> {
        lock(&self.sessions).get(chat_id).map(|session| session.path().to_path_buf())
    }

    fn resolve_root(&self) -> Result<PathBuf, StoreError> {
        match &self.root {
            JournalRoot::Fixed(path) => Ok(path.clone()),
            JournalRoot::Failing(reason) => Err(message(reason.clone())),
        }
    }

    /// `quarantineChatUntilRecovered`: block reuse until the recovery future settles.
    pub fn quarantine_chat_until_recovered<F>(&self, chat_id: &str, recovery: F)
    where
        F: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        let quarantine = Arc::new(Quarantine { settled: Mutex::new(false), notify: tokio::sync::Notify::new() });
        lock(&self.quarantined).insert(chat_id.to_owned(), quarantine.clone());
        let quarantined = self.quarantined.clone();
        let id = chat_id.to_owned();
        tokio::spawn(async move {
            let result = recovery.await;
            if result.is_ok() {
                let mut map = lock(&quarantined);
                if map.get(&id).is_some_and(|current| Arc::ptr_eq(current, &quarantine)) {
                    map.remove(&id);
                }
            }
            *lock(&quarantine.settled) = true;
            quarantine.notify.notify_waiters();
        });
    }

    fn assert_not_quarantined(&self, chat_id: &str) -> Result<(), StoreError> {
        if lock(&self.quarantined).contains_key(chat_id) {
            return Err(message("The Pi journal is waiting for an indeterminate write to recover."));
        }
        Ok(())
    }

    /// Opening passes over a stray link, pipe or unreadable file, but not when it stands where this
    /// chat's own journal was: a new, empty one beside it would lose the conversation so far.
    fn assert_own_journals_readable(&self, root: &Path, chat_id: &str) -> Result<(), StoreError> {
        for path in self.read_index(root)?.chats.get(chat_id).into_iter().flatten().map(PathBuf::from) {
            if !path.starts_with(root) || !path.to_string_lossy().ends_with(".jsonl") {
                continue;
            }
            if fs::symlink_metadata(&path).is_ok_and(|entry| entry.is_symlink()) {
                return Err(message("Pi journal storage contains an uninspectable symbolic link."));
            }
            match open_journal(&path) {
                Ok(_) => {}
                Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    async fn wait_quarantine(&self, chat_id: &str) {
        let Some(quarantine) = lock(&self.quarantined).get(chat_id).cloned() else { return };
        loop {
            let notified = quarantine.notify.notified();
            if *lock(&quarantine.settled) {
                return;
            }
            notified.await;
            if *lock(&quarantine.settled) {
                return;
            }
        }
    }

    fn read_index(&self, root: &Path) -> Result<JournalIndex, StoreError> {
        let target = index_path(root);
        let bytes = match fs::read(&target) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(JournalIndex { version: 1.0, chats: BTreeMap::new() });
            }
            Err(error) => return Err(error.into()),
        };
        if let Ok(value) = aiden_json::parse(&String::from_utf8_lossy(&bytes))
            && let Some(record) = value.as_object()
            && record.get("version").and_then(Value::as_f64) == Some(1.0)
            && let Some(chats) = record.get("chats").and_then(Value::as_object)
            && chats.values().all(|paths| {
                paths.as_array().is_some_and(|paths| paths.iter().all(|p| p.as_str().is_some_and(|s| !s.is_empty())))
            })
        {
            let mut index = JournalIndex { version: 1.0, chats: BTreeMap::new() };
            for (chat, paths) in chats {
                index.chats.insert(
                    chat.clone(),
                    paths
                        .as_array()
                        .map(|paths| paths.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect())
                        .unwrap_or_default(),
                );
            }
            return Ok(index);
        }
        self.preserve_unreadable_index(root, &bytes)?;
        Ok(JournalIndex { version: 1.0, chats: BTreeMap::new() })
    }

    fn preserve_unreadable_index(&self, root: &Path, bytes: &[u8]) -> Result<(), StoreError> {
        let digest = {
            let mut hasher = Sha256::new();
            hasher.update(bytes);
            let digest: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
            digest[..16].to_owned()
        };
        let preserved = root.join(format!(".{JOURNAL_INDEX_FILE}.{digest}.corrupt"));
        if !preserved.exists() {
            fs::write(&preserved, bytes)?;
            set_mode(&preserved, 0o600).ok();
        }
        Ok(())
    }

    async fn mutate_index(&self, root: &Path, mutate: impl FnOnce(&mut JournalIndex)) -> Result<(), StoreError> {
        let _guard = self.index_mutation.lock().await;
        let mut index = self.read_index(root)?;
        mutate(&mut index);
        let value = aiden_json::to_value(&index).map_err(|e| message(e.to_string()))?;
        let mut text = aiden_json::to_string(&value);
        text.push('\n');
        let temp = root.join(format!(".{JOURNAL_INDEX_FILE}.{}.tmp", RandomIds.uuid()));
        fs::write(&temp, text)?;
        set_mode(&temp, 0o600).ok();
        fs::rename(&temp, index_path(root))?;
        Ok(())
    }

    async fn remember_path(&self, root: &Path, chat_id: &str, path: &Path) -> Result<(), StoreError> {
        let root_prefix = format!("{}/", root.display());
        if !path.display().to_string().starts_with(&root_prefix) {
            return Err(message("Pi journal metadata escaped its private storage root."));
        }
        let path = path.display().to_string();
        self.mutate_index(root, |index| {
            let paths = index.chats.entry(chat_id.to_owned()).or_default();
            if !paths.contains(&path) {
                paths.push(path.clone());
            }
        })
        .await
    }

    /// `openChat`: the newest valid journal, quarantining corrupt duplicates; create when none.
    pub async fn open_chat(&self, chat_id: &str) -> Result<Arc<JournalSession>, StoreError> {
        if !safe_session_id(chat_id) {
            return Err(message("Invalid chat identity for the Pi compaction journal."));
        }
        self.assert_not_quarantined(chat_id)?;
        if let Some(existing) = lock(&self.sessions).get(chat_id).cloned() {
            return Ok(existing);
        }
        let _opening = self.opening.enter(chat_id).await;
        // Someone else opened it meanwhile.
        if let Some(existing) = lock(&self.sessions).get(chat_id).cloned() {
            return Ok(existing);
        }
        self.open_chat_inner(chat_id).await
    }

    async fn open_chat_inner(&self, chat_id: &str) -> Result<Arc<JournalSession>, StoreError> {
        let root = self.resolve_root()?;
        if !root.exists() {
            fs::create_dir_all(&root)?;
        }
        set_mode(&root, 0o700)?;
        self.assert_own_journals_readable(&root, chat_id)?;
        // `scanMigrationJournalIds`: an owned v3 journal, or a current journal with a pending
        // backup/receipt, is promoted before the current repository is listed.
        let mut migration_paths = Vec::new();
        let mut legacy_v3 = false;
        for path in journal_files(&root, Strays::Skip)? {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if is_backup(&path) {
                continue;
            }
            let Some(header) = read_header_line(&path) else { continue };
            let legacy_owned = journal_header_owns_chat(&header, chat_id);
            if name.ends_with(".jsonl")
                && let Ok(value) = aiden_json::parse(&header)
                && value.get("type").and_then(Value::as_str) == Some("session")
                && (value.get("id").and_then(Value::as_str) == Some(chat_id)
                    || value
                        .get("metadata")
                        .and_then(Value::as_object)
                        .and_then(|metadata| metadata.get("chatId"))
                        .and_then(Value::as_str)
                        == Some(chat_id))
            {
                legacy_v3 = true;
            }
            let pending_backup = artifact_path(&path, V3_BACKUP_SUFFIX).is_file()
                || artifact_path(&path, MIGRATION_RECEIPT_SUFFIX).is_file();
            if name.ends_with(".jsonl")
                && (legacy_owned || (current_journal_header_owns_chat(&header, chat_id) && pending_backup))
            {
                migration_paths.push(path);
            }
        }
        let mut migration_failures: Vec<(PathBuf, StoreError)> = Vec::new();
        for path in &migration_paths {
            match migrate_pi_session_journal(path, chat_id, self.clock.as_ref(), self.ids.as_ref()).await {
                Ok(result) => {
                    if let Some(backup) = result.receipt.get("backupPath").and_then(Value::as_str) {
                        self.remember_path(&root, chat_id, Path::new(backup)).await?;
                    }
                    self.remember_path(&root, chat_id, &result.receipt_path).await?;
                }
                Err(error) => migration_failures.push((path.clone(), StoreError::Message(error))),
            }
        }
        let failed_paths: BTreeSet<PathBuf> = migration_failures.iter().map(|(path, _)| path.clone()).collect();
        let mut candidates = Vec::new();
        for path in journal_files(&root, Strays::Skip)? {
            if is_backup(&path) || failed_paths.contains(&path) {
                continue;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            // TS `repo.list()` lists `*.jsonl` journals only: a staged `<journal>.<uuid>.v4.tmp`
            // left by a crash, a `.v4-rollback` copy or a `.corrupt-*` quarantine is never opened
            // (or re-quarantined) as the chat's journal.
            if !name.ends_with(".jsonl") {
                continue;
            }
            let Ok(inspection) = self.inspected.inspect(&path) else { continue };
            if inspection.chat_id == chat_id
                && let Ok(metadata) = fs::metadata(&path)
            {
                let header = read_header_line(&path).and_then(|line| aiden_json::parse(&line).ok());
                // A Pi v3 journal is migrated (`migratePiSessionJournal`), never opened as
                // current storage or quarantined: its bytes stay unchanged until then.
                if header.as_ref().and_then(|h| h.get("type")).and_then(Value::as_str) == Some("session") {
                    legacy_v3 = true;
                    continue;
                }
                let created = header.and_then(|value| value.get("createdAt").and_then(Value::as_f64)).unwrap_or(0.0);
                candidates.push((created, path, metadata.len()));
            }
        }
        candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut chosen = None;
        let mut taken = false;
        for (_, path, _) in candidates {
            // An old 0.84.4 journal names its owner in its header; one that names none is not this
            // chat's, whatever its id.
            let old_header = read_header_line(&path).and_then(|line| parse_old_pi_v4_header(&line));
            if old_header.is_some_and(|old| old.metadata.as_ref().and_then(parse_metadata_owner) != Some(chat_id)) {
                continue;
            }
            // It is promoted before it is opened.
            if upgrade_old_pi_v4_file(&path)? {
                // promoted in place
            }
            match JournalSession::open(&path, self.clock.clone(), self.ids.clone()) {
                Ok(session) => {
                    if session.metadata().as_ref().and_then(parse_metadata_owner) != Some(chat_id) {
                        // `#reclaimUnownedCreate`: an earlier create stopped before Aiden recorded
                        // ownership. Only an empty journal is taken over; one that holds data is
                        // someone else's and stays as it is.
                        if fs::read_to_string(&path)?.split('\n').skip(1).any(|line| !line.trim().is_empty()) {
                            taken = true;
                            continue;
                        }
                        session.set_value(
                            AIDEN_METADATA_NAMESPACE,
                            AIDEN_METADATA_KEY,
                            Value::Object(ownership_metadata(chat_id)),
                        )?;
                    }
                    chosen = Some(session);
                    break;
                }
                Err(_) => {
                    self.quarantine(&root, chat_id, &path).await?;
                }
            }
        }
        if chosen.is_some() {
            for (path, _) in &migration_failures {
                self.quarantine(&root, chat_id, path).await?;
            }
        } else if let Some((_, error)) = migration_failures.into_iter().next() {
            return Err(error);
        }
        let session = match chosen {
            Some(session) => session,
            None if taken => return Err(message(format!("Session already exists: {chat_id}"))),
            None if legacy_v3 => {
                return Err(message(
                    "This legacy Pi journal is outside the active device rollout stage; its v3 bytes remain unchanged.",
                ));
            }
            None => {
                let directory =
                    root.join(aiden_agent_runtime::journal::session_directory_name(&root.display().to_string()));
                fs::create_dir_all(&directory)?;
                set_mode(&directory, 0o700)?;
                let created_at = self.clock.now_ms() as f64;
                let path = directory.join(aiden_agent_runtime::journal::session_file_name(created_at, chat_id));
                JournalSession::create(
                    &path,
                    chat_id,
                    root.display().to_string(),
                    created_at,
                    Some(Value::Object(ownership_metadata(chat_id))),
                    self.clock.clone(),
                    self.ids.clone(),
                )?
            }
        };
        recover_uncommitted_transaction(&session).await?;
        let path = session.path().to_path_buf();
        if let Some(parent) = path.parent() {
            set_mode(parent, 0o700)?;
        }
        set_mode(&path, 0o600)?;
        self.remember_path(&root, chat_id, &path).await?;
        let session = Arc::new(session);
        lock(&self.sessions).insert(chat_id.to_owned(), session.clone());
        Ok(session)
    }

    async fn quarantine(&self, root: &Path, chat_id: &str, path: &Path) -> Result<(), StoreError> {
        let target = PathBuf::from(format!("{}.corrupt-{}-{}", path.display(), self.clock.now_ms(), RandomIds.uuid()));
        fs::rename(path, &target)?;
        self.remember_path(root, chat_id, &target).await
    }

    /// `forkChat(input)`: give a forked chat its own journal holding the source's model context
    /// (tool results, compaction checkpoints, a frozen chat head) up to the cut, never anything
    /// after it. Each copied message's `aiden.chat-message.v1` marker is renamed in place to its
    /// new id, so later synchronization does not replay it. Returns false, creating nothing, when
    /// the source has no reusable journal boundary; the fork then rebuilds its context from
    /// visible history on first use.
    pub async fn fork_chat(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        target_created_at: f64,
        messages: &[(String, String)],
    ) -> Result<bool, StoreError> {
        if !safe_session_id(source_chat_id) || !safe_session_id(target_chat_id) {
            return Err(message("Invalid chat identity for the Pi compaction journal."));
        }
        self.assert_not_quarantined(source_chat_id)?;
        self.assert_not_quarantined(target_chat_id)?;
        if lock(&self.sessions).contains_key(target_chat_id) || self.opening.contains(target_chat_id) {
            return Err(message("The fork already has a Pi journal."));
        }
        if !self.has_chat_history(source_chat_id).await? {
            return Ok(false);
        }
        let source = self.open_chat(source_chat_id).await?;
        let branch = source.branch().await?;
        let Some(last_source_id) = messages.last().map(|(source_id, _)| source_id.as_str()) else {
            return Ok(false);
        };
        let Some(prefix_len) = crate::fork_summary_journal::pi_journal_fork_prefix(&branch, last_source_id) else {
            return Ok(false);
        };
        // Rename each copied marker where it stands, so every inherited reply keeps the
        // transaction boundary a later fork of the fork cuts at.
        let copied: BTreeMap<&str, &str> =
            messages.iter().map(|(source_id, id)| (source_id.as_str(), id.as_str())).collect();
        let prefix: Vec<SessionEntry> = branch[..prefix_len]
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::Custom { custom_type, data }
                    if custom_type == crate::chat_sync::AIDEN_CHAT_MESSAGE_MARKER =>
                {
                    let Some(id) = data
                        .get("chatMessageId")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .and_then(|id| copied.get(id))
                    else {
                        return entry.clone();
                    };
                    let mut renamed = entry.clone();
                    let mut marker = Object::new();
                    marker.insert("chatMessageId", Value::from(*id));
                    renamed.kind = EntryKind::Custom { custom_type: custom_type.clone(), data: Value::Object(marker) };
                    renamed
                }
                _ => entry.clone(),
            })
            .collect();
        let root = self.resolve_root()?;
        if !root.exists() {
            fs::create_dir_all(&root)?;
        }
        set_mode(&root, 0o700)?;
        let directory = root.join(aiden_agent_runtime::journal::session_directory_name(&root.display().to_string()));
        fs::create_dir_all(&directory)?;
        set_mode(&directory, 0o700)?;
        let path = directory.join(aiden_agent_runtime::journal::session_file_name(target_created_at, target_chat_id));
        let session = JournalSession::create(
            &path,
            target_chat_id,
            root.display().to_string(),
            target_created_at,
            Some(Value::Object(ownership_metadata(target_chat_id))),
            self.clock.clone(),
            self.ids.clone(),
        )?;
        // TS order inside one cleanup scope: owner-only mode, `rememberPath` (chat deletion finds
        // the journal even without its header), then `importBranch`; any failure deletes the
        // partly prepared journal so no private copy of the source leaks.
        let imported = async {
            set_mode(&path, 0o600)?;
            self.remember_path(&root, target_chat_id, &path).await?;
            session.import_branch(&prefix)?;
            Ok::<(), StoreError>(())
        }
        .await;
        if let Err(error) = imported {
            drop(self.delete_chat(target_chat_id).await);
            return Err(error);
        }
        lock(&self.sessions).insert(target_chat_id.to_owned(), Arc::new(session));
        Ok(true)
    }

    /// `deleteChat`: waits for an in-flight quarantine, then removes every owned path.
    pub async fn delete_chat(&self, chat_id: &str) -> Result<(), StoreError> {
        if !safe_session_id(chat_id) {
            return Err(message("Invalid chat identity for the Pi compaction journal."));
        }
        self.wait_quarantine(chat_id).await;
        let root = self.resolve_root()?;
        let mut paths: BTreeSet<PathBuf> = BTreeSet::new();
        // Known paths from the index and every owned journal on disk (never by body text).
        if root.exists() {
            let index = self.read_index(&root)?;
            for path in index.chats.get(chat_id).cloned().unwrap_or_default() {
                paths.insert(PathBuf::from(path));
            }
            let files = journal_files(&root, Strays::Skip)?;
            self.inspected.keep_only(&files);
            for path in files {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let base = name
                    .strip_suffix(".v3-backup")
                    .or_else(|| name.strip_suffix(".pi084-backup"))
                    .or_else(|| name.strip_suffix(".migration-v1.json"));
                let owned = if let Some(base) = base {
                    let base = path.with_file_name(base);
                    self.inspected.owner(&base).as_deref() == Some(chat_id)
                } else {
                    self.inspected.owner(&path).as_deref() == Some(chat_id)
                };
                if owned {
                    paths.insert(path);
                }
            }
        }
        for path in paths {
            if !path.starts_with(&root) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if root.exists() {
            self.mutate_index(&root, |index| {
                index.chats.remove(chat_id);
            })
            .await?;
        }
        lock(&self.sessions).remove(chat_id);
        // A completed deletion releases a failed recovery's quarantine.
        lock(&self.quarantined).remove(chat_id);
        Ok(())
    }

    /// `hasChatHistory`: conservative inspection; never creates, repairs or migrates.
    pub async fn has_chat_history(&self, chat_id: &str) -> Result<bool, StoreError> {
        if !safe_session_id(chat_id) {
            return Err(message("Invalid chat identity for the Pi compaction journal."));
        }
        if lock(&self.sessions).contains_key(chat_id)
            || self.opening.contains(chat_id)
            || lock(&self.quarantined).contains_key(chat_id)
        {
            return Ok(true);
        }
        let root = match &self.read_only_root {
            Some(path) => path.clone(),
            None => self.resolve_root()?,
        };
        match fs::metadata(&root) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(message("Pi journal history root is not a directory.")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        if let Ok(bytes) = fs::read(index_path(&root)) {
            let value = aiden_json::parse(&String::from_utf8_lossy(&bytes))
                .map_err(|_| message("Pi journal history index could not be read safely."))?;
            let record = value
                .as_object()
                .filter(|record| record.get("version").and_then(Value::as_f64) == Some(1.0))
                .ok_or_else(|| message("Pi journal history index could not be read safely."))?;
            let chats = record
                .get("chats")
                .and_then(Value::as_object)
                .filter(|chats| {
                    chats.values().all(|paths| {
                        paths
                            .as_array()
                            .is_some_and(|paths| paths.iter().all(|p| p.as_str().is_some_and(|s| !s.is_empty())))
                    })
                })
                .ok_or_else(|| message("Pi journal history index could not be read safely."))?;
            if let Some(paths) = chats.get(chat_id).and_then(Value::as_array) {
                for indexed in paths {
                    let Some(indexed) = indexed.as_str() else { continue };
                    let candidate = PathBuf::from(indexed);
                    if !candidate.starts_with(&root) {
                        return Err(message("Pi journal history index escaped its private storage root."));
                    }
                    if let Some(base) =
                        indexed.strip_suffix(".v3-backup").or_else(|| indexed.strip_suffix(".migration-v1.json"))
                    {
                        let promoted = PathBuf::from(base);
                        if !is_completed_empty_migration(&promoted, chat_id, &root)? {
                            return Ok(true);
                        }
                        continue;
                    }
                    if indexed.ends_with(PI084_BACKUP_SUFFIX) {
                        match is_disposable_pi084_backup(&candidate, chat_id, &root) {
                            Ok(true) => continue,
                            Ok(false) => return Ok(true),
                            Err(error) if error.contains("No such file") => continue,
                            Err(error) => return Err(message(error)),
                        }
                    }
                    if !indexed.ends_with(".jsonl") {
                        return Ok(true);
                    }
                    match self.inspected.inspect(&candidate) {
                        Ok(history) => {
                            if history.chat_id != chat_id
                                || (history.has_body && !is_completed_empty_migration(&candidate, chat_id, &root)?)
                            {
                                return Ok(true);
                            }
                        }
                        Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        for path in journal_files(&root, Strays::Refuse)? {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if name.ends_with(MIGRATION_RECEIPT_SUFFIX) {
                let bytes = fs::read(&path)?;
                let value =
                    aiden_json::parse(&String::from_utf8_lossy(&bytes)).map_err(|error| message(error.to_string()))?;
                let receipt =
                    crate::migration::parse_pi_session_migration_receipt(&value).map_err(StoreError::Message)?;
                if receipt.get("chatId").and_then(Value::as_str) == Some(chat_id) {
                    let promoted = path.with_file_name(name.trim_end_matches(MIGRATION_RECEIPT_SUFFIX));
                    if !is_completed_empty_migration(&promoted, chat_id, &root)? {
                        return Ok(true);
                    }
                }
                continue;
            }
            let inspection = match self.inspected.inspect(&path) {
                Ok(inspection) => inspection,
                Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if inspection.chat_id != chat_id {
                continue;
            }
            if name.ends_with(V3_BACKUP_SUFFIX) {
                let promoted = path.with_file_name(name.trim_end_matches(V3_BACKUP_SUFFIX));
                if !is_completed_empty_migration(&promoted, chat_id, &root)? {
                    return Ok(true);
                }
                continue;
            }
            if name.ends_with(PI084_BACKUP_SUFFIX) {
                if !is_disposable_pi084_backup(&path, chat_id, &root)? {
                    return Ok(true);
                }
                continue;
            }
            if !name.ends_with(".jsonl") {
                return Ok(true);
            }
            if inspection.has_body && !is_completed_empty_migration(&path, chat_id, &root)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `reconcileChats`: remove journals and backups of chats the chat index no longer holds.
    pub async fn reconcile_chats(&self, valid_chat_ids: &BTreeSet<String>) -> Result<(), StoreError> {
        let root = self.resolve_root()?;
        if !root.exists() {
            return Ok(());
        }
        let mut owned: BTreeSet<String> = BTreeSet::new();
        let files = journal_files(&root, Strays::Skip)?;
        self.inspected.keep_only(&files);
        for path in files {
            if let Some(chat) = self.inspected.owner(&path) {
                owned.insert(chat);
            }
        }
        for chat in owned {
            if !valid_chat_ids.contains(&chat) {
                self.delete_chat(&chat).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_agent_runtime::session::SessionPort;

    fn store(root: &Path, now: i64) -> PiCompactionSessionStore {
        PiCompactionSessionStore::new(
            root,
            Arc::new(aiden_core::FakeClock::new(now)),
            Arc::new(aiden_core::SequentialIds::new(now as u32, 1)),
        )
    }

    fn texts(messages: &[aiden_agent_core::AgentMessage]) -> Vec<String> {
        messages
            .iter()
            .filter_map(|message| match message {
                aiden_agent_core::AgentMessage::User(user) => Some(aiden_agent_core::message::user_text(user)),
                _ => None,
            })
            .collect()
    }

    /// Only `*.jsonl` journals are opened (TS `repo.list()`): a staged `<journal>.<uuid>.v4.tmp`
    /// a crash left behind is never chosen, even when its header is newer.
    #[tokio::test]
    async fn a_stray_staged_v4_tmp_is_never_opened_as_the_chat_journal() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let chat = "stray-tmp";
        let journal = store(root.path(), 1_000).open_chat(chat).await.unwrap();
        journal.append_message(&aiden_agent_core::AgentMessage::user_text("real", 1.0)).await.unwrap();
        let real_path = journal.path().to_path_buf();
        drop(journal);
        let newer = store(other.path(), 2_000).open_chat(chat).await.unwrap();
        newer.append_message(&aiden_agent_core::AgentMessage::user_text("staged", 2.0)).await.unwrap();
        let staged = PathBuf::from(format!("{}.00000000-0000-4000-8000-000000000000.v4.tmp", real_path.display()));
        fs::copy(newer.path(), &staged).unwrap();

        let reopened = store(root.path(), 3_000).open_chat(chat).await.unwrap();
        assert_eq!(reopened.path(), real_path.as_path());
        assert_eq!(texts(&reopened.build_context().await.unwrap().messages), ["real"]);
        assert!(staged.is_file(), "the stray staged file is neither opened nor quarantined");
    }
}
