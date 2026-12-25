//! A Bot's memory files: validated reads and serialized, atomic writes:
//! `main/services/bot-memory/store.ts`.
//!
//! - Reads validate every time. An unreadable file (bad UTF-8, I/O error) makes the whole
//!   memory unreadable.
//! - Writes are serialized per store and published with `write_file_atomic`. A batch applies to
//!   an in-memory copy, checks the budget on the final result and entry count only, and writes
//!   once; any failing operation aborts the whole batch.
//! - Writes rewrite the file from its validated entries.
//! - The `memory/` directory is created on the first write, but never its parent.
//! - A Bot's batches carry their writer's fence (`assert_current`): checked once the batch holds
//!   the write lock and again right before publication.

use std::collections::HashSet;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_fs::{StoreError, WriteAtomic, write_file_atomic};

use super::files::EntryProblem;
use super::files::{
    RawMemoryFile, bot_memory_directory, bot_memory_file, clean_entry_text, entry_problem, format_count,
    memory_entry_id, memory_limit, memory_revision, normalize_for_match, read_memory_file_with, serialize_entries,
    split_entries, to_entries, used_chars, validate_entries,
};
use super::scan::BOT_MEMORY_BLOCKED_MESSAGE;
use super::types::{
    BOT_MEMORY_LIMITS, BotMemoryEdit, BotMemoryEditErrorCode, BotMemoryError, BotMemoryStoreView, BotMemoryTarget,
    BotMemoryView,
};

/// `LoadedMemoryStore`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedMemoryStore {
    /// Validated entries, in file order.
    pub texts: Vec<String>,
    /// Entries the read scan dropped.
    pub blocked_count: usize,
}

/// `LoadedBotMemory.stores`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedStores {
    /// `MEMORY.md`.
    pub memory: LoadedMemoryStore,
    /// `USER.md`.
    pub user: LoadedMemoryStore,
}

/// `LoadedBotMemory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedBotMemory {
    /// The Bot id.
    pub bot_id: String,
    /// Both files could be read and decoded.
    pub readable: bool,
    /// First 16 hex of sha256 over both files.
    pub revision: String,
    /// Epoch ms of the newest file write, or `None` when neither file exists.
    pub updated_at: Option<i64>,
    /// Per-store entries.
    pub stores: LoadedStores,
}

impl LoadedBotMemory {
    /// The store for `target`.
    pub fn store(&self, target: BotMemoryTarget) -> &LoadedMemoryStore {
        match target {
            BotMemoryTarget::Memory => &self.stores.memory,
            BotMemoryTarget::User => &self.stores.user,
        }
    }
}

/// `BotMemoryOperation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotMemoryOperation {
    /// Add one entry (duplicates are no-ops).
    Add {
        /// Entry text.
        content: String,
    },
    /// Replace the entry `match_text` locates.
    Replace {
        /// Exact text or a unique substring.
        match_text: String,
        /// The WHOLE new entry.
        content: String,
    },
    /// Remove the entry `match_text` locates.
    Remove {
        /// Exact text or a unique substring.
        match_text: String,
    },
}

impl BotMemoryOperation {
    /// The TS action string.
    pub fn action(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::Replace { .. } => "replace",
            Self::Remove { .. } => "remove",
        }
    }
}

/// `BotMemoryApplyErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotMemoryApplyErrorCode {
    /// Would exceed the character budget.
    OverBudget,
    /// No entry matched.
    NoMatch,
    /// More than one entry matched.
    AmbiguousMatch,
    /// Entry matched the threat scan.
    Blocked,
    /// Entry too long.
    TooLong,
    /// Entry empty.
    Empty,
    /// Invalid operation or state.
    Invalid,
    /// A file could not be read.
    Unreadable,
    /// The store changed since the writer last saw it.
    Changed,
}

impl BotMemoryApplyErrorCode {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OverBudget => "over_budget",
            Self::NoMatch => "no_match",
            Self::AmbiguousMatch => "ambiguous_match",
            Self::Blocked => "blocked",
            Self::TooLong => "too_long",
            Self::Empty => "empty",
            Self::Invalid => "invalid",
            Self::Unreadable => "unreadable",
            Self::Changed => "changed",
        }
    }
}

/// A writer's authority fence.
pub type MemoryFence = Arc<dyn Fn() -> Result<(), BotMemoryError> + Send + Sync>;

/// `BotMemoryApplyOptions`.
#[derive(Clone, Default)]
pub struct BotMemoryApplyOptions {
    /// Background review and compaction flush: only `add` is allowed.
    pub add_only: bool,
    /// The writer's authority fence.
    pub assert_current: Option<MemoryFence>,
    /// The entries the writer last saw.
    pub expect_texts: Option<Vec<String>>,
}

impl BotMemoryApplyOptions {
    /// Default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow only `add`.
    pub fn add_only(mut self) -> Self {
        self.add_only = true;
        self
    }

    /// Set the authority fence.
    pub fn with_assert_current(mut self, fence: MemoryFence) -> Self {
        self.assert_current = Some(fence);
        self
    }

    /// Set the expected current entries.
    pub fn with_expect_texts(mut self, texts: Vec<String>) -> Self {
        self.expect_texts = Some(texts);
        self
    }
}

/// `BotMemoryApplyResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryApplyResult {
    /// Whether the batch applied.
    pub ok: bool,
    /// Failure code when `!ok`.
    pub code: Option<BotMemoryApplyErrorCode>,
    /// Store targeted.
    pub target: BotMemoryTarget,
    /// Number of entries changed.
    pub changed: usize,
    /// The store's current entries (after success, or unchanged after failure).
    pub texts: Vec<String>,
    /// Failure message.
    pub error: Option<String>,
    /// For a match error: the candidates (ambiguous) or closest entries (no match).
    pub candidates: Option<Vec<String>>,
    /// The loaded store when the batch started.
    pub loaded: LoadedBotMemory,
}

/// `BotMemoryEditOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotMemoryEditOutcome {
    /// Whether the edit succeeded.
    pub ok: bool,
    /// Failure code when `!ok`.
    pub code: Option<BotMemoryEditErrorCode>,
    /// Failure message.
    pub message: Option<String>,
    /// Whether anything changed on disk.
    pub changed: bool,
    /// The loaded store after the edit.
    pub loaded: LoadedBotMemory,
    /// The memory the edit started from, when it changed anything.
    pub previous: Option<LoadedBotMemory>,
}

/// `BotMemoryStore`.
pub trait BotMemoryStore: Send + Sync {
    /// Read and validate both stores.
    fn load(&self, bot_id: &str) -> Result<LoadedBotMemory, BotMemoryError>;
    /// The Bot's own batch (tool, review, flush).
    fn apply(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError>;
    /// A person's edit from the Profile.
    fn edit(&self, bot_id: &str, edit: &BotMemoryEdit) -> Result<BotMemoryEditOutcome, BotMemoryError>;
    /// Refuse every later write for this Bot (it is being deleted).
    fn forget_bot(&self, bot_id: &str);
}

fn lock<Guard>(mutex: &Mutex<Guard>) -> MutexGuard<'_, Guard> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `storeView`.
pub fn store_view(loaded: &LoadedBotMemory, target: BotMemoryTarget) -> BotMemoryStoreView {
    let texts = &loaded.store(target).texts;
    let limit_chars = memory_limit(target);
    let used = used_chars(texts);
    BotMemoryStoreView {
        entries: to_entries(target, texts),
        used_chars: used,
        limit_chars,
        over_budget: used > limit_chars,
    }
}

/// `memoryView`.
pub fn memory_view(loaded: &LoadedBotMemory) -> BotMemoryView {
    BotMemoryView {
        bot_id: loaded.bot_id.clone(),
        revision: loaded.revision.clone(),
        readable: loaded.readable,
        memory: store_view(loaded, BotMemoryTarget::Memory),
        user: store_view(loaded, BotMemoryTarget::User),
        updated_at: loaded.updated_at,
    }
}

fn store_label(target: BotMemoryTarget) -> &'static str {
    match target {
        BotMemoryTarget::Memory => "MEMORY.md",
        BotMemoryTarget::User => "USER.md",
    }
}

/// Words shared with `match`, for "closest entries" on a miss.
fn closeness(text: &str, raw_match: &str) -> f64 {
    let words: HashSet<String> = normalize_for_match(raw_match)
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.chars().count() > 2)
        .map(ToOwned::to_owned)
        .collect();
    if words.is_empty() {
        return 0.0;
    }
    let mut shared = 0usize;
    let mut seen: HashSet<String> = HashSet::new();
    for word in normalize_for_match(text).split(|character: char| !character.is_alphanumeric()) {
        if words.contains(word) && seen.insert(word.to_owned()) {
            shared += 1;
        }
    }
    shared as f64 / words.len() as f64
}

/// `Located`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    /// Found one entry at this index.
    Found {
        /// Entry index.
        index: usize,
    },
    /// No unique match.
    Missing {
        /// `no_match` or `ambiguous_match`.
        code: BotMemoryApplyErrorCode,
        /// Candidates.
        candidates: Vec<String>,
    },
}

/// Exactly one entry: an exact whole-entry match wins, otherwise a unique normalized substring.
pub fn locate_entry(texts: &[String], raw_match: &str) -> Located {
    let matched = clean_entry_text(raw_match);
    if let Some(index) = texts.iter().position(|text| *text == matched) {
        return Located::Found { index };
    }
    let needle = normalize_for_match(&matched);
    let hits: Vec<usize> = if needle.is_empty() {
        Vec::new()
    } else {
        texts
            .iter()
            .enumerate()
            .filter(|(_, text)| normalize_for_match(text).contains(&needle))
            .map(|(index, _)| index)
            .collect()
    };
    if hits.len() == 1 {
        return Located::Found { index: hits[0] };
    }
    if hits.len() > 1 {
        return Located::Missing {
            code: BotMemoryApplyErrorCode::AmbiguousMatch,
            candidates: hits.into_iter().filter_map(|index| texts.get(index).cloned()).collect(),
        };
    }
    let mut scored: Vec<(usize, f64)> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| (index, closeness(text, &matched)))
        .filter(|(_, score)| *score > 0.0)
        .collect();
    scored.sort_by(|left, right| right.1.total_cmp(&left.1));
    let closest = scored.into_iter().take(3).filter_map(|(index, _)| texts.get(index).cloned()).collect();
    Located::Missing { code: BotMemoryApplyErrorCode::NoMatch, candidates: closest }
}

fn problem_text(problem: EntryProblem) -> &'static str {
    match problem {
        EntryProblem::Empty => "The entry is empty.",
        EntryProblem::TooLong => "Each entry can be at most 500 characters.",
        EntryProblem::Invalid => "An entry cannot contain a line holding only §.",
        EntryProblem::Blocked => BOT_MEMORY_BLOCKED_MESSAGE,
    }
}

fn apply_code_for(problem: EntryProblem) -> BotMemoryApplyErrorCode {
    match problem {
        EntryProblem::Empty => BotMemoryApplyErrorCode::Empty,
        EntryProblem::TooLong => BotMemoryApplyErrorCode::TooLong,
        EntryProblem::Invalid => BotMemoryApplyErrorCode::Invalid,
        EntryProblem::Blocked => BotMemoryApplyErrorCode::Blocked,
    }
}

/// A read seam run just before every memory file read.
pub type MemoryReadHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// The profile directory and its serialized write queue (`createBotMemoryStore`).
pub struct FileBotMemoryStore {
    profile_dir: PathBuf,
    forgotten: Mutex<HashSet<String>>,
    queue: Mutex<()>,
    read_hook: Option<MemoryReadHook>,
}

impl std::fmt::Debug for FileBotMemoryStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FileBotMemoryStore").field("profile_dir", &self.profile_dir).finish_non_exhaustive()
    }
}

impl FileBotMemoryStore {
    /// A store rooted at `profile_dir`.
    pub fn new(profile_dir: impl Into<PathBuf>) -> Self {
        Self {
            profile_dir: profile_dir.into(),
            forgotten: Mutex::new(HashSet::new()),
            queue: Mutex::new(()),
            read_hook: None,
        }
    }

    /// Run `hook` before every memory file read (fault-injection seam).
    pub fn with_read_hook(mut self, hook: MemoryReadHook) -> Self {
        self.read_hook = Some(hook);
        self
    }

    /// The profile directory.
    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    fn guard(&self, bot_id: &str) -> Result<(), BotMemoryError> {
        if lock(&self.forgotten).contains(bot_id) {
            return Err(BotMemoryError::Deleted { bot_id: bot_id.to_owned() });
        }
        Ok(())
    }

    fn read_file(&self, path: &Path) -> RawMemoryFile {
        match self.read_hook.as_deref() {
            Some(hook) => read_memory_file_with(path, Some(hook)),
            None => read_memory_file_with(path, None),
        }
    }

    fn load_inner(&self, bot_id: &str) -> Result<LoadedBotMemory, BotMemoryError> {
        let memory_path = bot_memory_file(&self.profile_dir, bot_id, BotMemoryTarget::Memory)?;
        let user_path = bot_memory_file(&self.profile_dir, bot_id, BotMemoryTarget::User)?;
        let files =
            super::files::MemoryFiles { memory: self.read_file(&memory_path), user: self.read_file(&user_path) };
        let readable = files.memory.kind() != "unreadable" && files.user.kind() != "unreadable";
        let mut updated_at: Option<i64> = None;
        let mut stores = LoadedStores { memory: LoadedMemoryStore::default(), user: LoadedMemoryStore::default() };
        for target in super::files::BOT_MEMORY_TARGETS {
            let file = files.get(target);
            if let RawMemoryFile::Ok { mtime_ms, .. } = file {
                updated_at = Some(updated_at.unwrap_or(0).max(*mtime_ms));
            }
            let loaded = if !readable {
                LoadedMemoryStore::default()
            } else if let RawMemoryFile::Ok { content, .. } = file {
                let validated = validate_entries(&split_entries(content));
                LoadedMemoryStore { texts: validated.texts, blocked_count: validated.blocked_count }
            } else {
                LoadedMemoryStore::default()
            };
            match target {
                BotMemoryTarget::Memory => stores.memory = loaded,
                BotMemoryTarget::User => stores.user = loaded,
            }
        }
        Ok(LoadedBotMemory {
            bot_id: bot_id.to_owned(),
            readable,
            revision: memory_revision(&files),
            updated_at,
            stores,
        })
    }

    /// Runs `work` with no other write to this profile's memories in between.
    pub(super) fn exclusively<T>(&self, work: impl FnOnce() -> T) -> T {
        let _queued = lock(&self.queue);
        work()
    }

    /// Makes the Bot's `memory` folder. Its parent must exist.
    pub(super) fn create_directory(&self, bot_id: &str) -> Result<PathBuf, BotMemoryError> {
        self.guard(bot_id)?;
        let directory = bot_memory_directory(&self.profile_dir, bot_id)?;
        match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => Ok(directory),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(BotMemoryError::Deleted { bot_id: bot_id.to_owned() })
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(directory),
            Err(error) => Err(BotMemoryError::Store(error.to_string())),
        }
    }

    fn write_store(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        texts: &[String],
        assert_current: Option<&MemoryFence>,
    ) -> Result<(), BotMemoryError> {
        self.write_content(bot_id, target, &serialize_entries(texts), assert_current)
    }

    /// Replaces a memory file with `data`.
    pub(super) fn write_content(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        data: &str,
        assert_current: Option<&MemoryFence>,
    ) -> Result<(), BotMemoryError> {
        let directory = self.create_directory(bot_id)?;
        let file = directory.join(super::files::bot_memory_file_name(target));
        let captured: Mutex<Option<BotMemoryError>> = Mutex::new(None);
        let before_publish = || -> Result<(), StoreError> {
            if let Err(error) = self.guard(bot_id) {
                *lock(&captured) = Some(error.clone());
                return Err(StoreError::other(error.to_string()));
            }
            if let Some(fence) = assert_current
                && let Err(error) = fence()
            {
                *lock(&captured) = Some(error.clone());
                return Err(StoreError::other(error.to_string()));
            }
            Ok(())
        };
        let result = write_file_atomic(
            &file,
            data.as_bytes(),
            WriteAtomic { mode: Some(0o600), before_publish: Some(&before_publish), ..WriteAtomic::default() },
        );
        if let Err(error) = result {
            if let Some(captured) = lock(&captured).take() {
                return Err(captured);
            }
            return Err(BotMemoryError::Store(error.to_string()));
        }
        Ok(())
    }

    fn apply_inner(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError> {
        self.guard(bot_id)?;
        if let Some(fence) = &options.assert_current {
            fence()?;
        }
        let loaded = self.load_inner(bot_id)?;
        let current = loaded.store(target).texts.clone();
        let fail = |code: BotMemoryApplyErrorCode,
                    error: String,
                    candidates: Option<Vec<String>>,
                    texts: Vec<String>,
                    loaded: LoadedBotMemory| {
            BotMemoryApplyResult {
                ok: false,
                code: Some(code),
                target,
                changed: 0,
                texts,
                error: Some(error),
                candidates,
                loaded,
            }
        };
        if !loaded.readable {
            return Ok(fail(
                BotMemoryApplyErrorCode::Unreadable,
                "Memory couldn't be read. The person can erase it from the Bot's Profile.".to_owned(),
                None,
                current,
                loaded,
            ));
        }
        if let Some(expected) = &options.expect_texts
            && expected != &current
        {
            return Ok(fail(
                BotMemoryApplyErrorCode::Changed,
                "Memory changed since it was read.".to_owned(),
                None,
                current,
                loaded,
            ));
        }
        if operations.is_empty() {
            return Ok(fail(
                BotMemoryApplyErrorCode::Invalid,
                "Give at least one operation.".to_owned(),
                None,
                current,
                loaded,
            ));
        }

        let mut texts = current.clone();
        let mut changed = 0usize;
        let mut added = 0usize;
        for (position, operation) in operations.iter().enumerate() {
            let label = format!("Operation {} ({})", position + 1, operation.action());
            if options.add_only && operation.action() != "add" {
                return Ok(fail(
                    BotMemoryApplyErrorCode::Invalid,
                    "Only adding is allowed here.".to_owned(),
                    None,
                    current.clone(),
                    loaded,
                ));
            }
            if let BotMemoryOperation::Add { content } | BotMemoryOperation::Replace { content, .. } = operation {
                let cleaned = clean_entry_text(content);
                if let Some(problem) = entry_problem(&cleaned) {
                    return Ok(fail(
                        apply_code_for(problem),
                        format!("{label}: {}", problem_text(problem)),
                        None,
                        current.clone(),
                        loaded,
                    ));
                }
            }
            match operation {
                BotMemoryOperation::Add { content } => {
                    let cleaned = clean_entry_text(content);
                    let key = normalize_for_match(&cleaned);
                    if texts.iter().any(|text| normalize_for_match(text) == key) {
                        continue;
                    }
                    texts.push(cleaned);
                    changed += 1;
                    added += 1;
                }
                BotMemoryOperation::Replace { match_text, content } => {
                    let located = locate_entry(&texts, match_text);
                    let index = match located {
                        Located::Found { index } => index,
                        Located::Missing { code, candidates } => {
                            let message = if code == BotMemoryApplyErrorCode::AmbiguousMatch {
                                format!(
                                    "{label}: \"{match_text}\" matches {} entries. Quote more of the one you mean.",
                                    candidates.len()
                                )
                            } else {
                                format!("{label}: no entry matches \"{match_text}\".")
                            };
                            return Ok(fail(code, message, Some(candidates), current.clone(), loaded));
                        }
                    };
                    let cleaned = clean_entry_text(content);
                    if texts.get(index).map(String::as_str) == Some(cleaned.as_str()) {
                        continue;
                    }
                    let key = normalize_for_match(&cleaned);
                    let duplicate = texts
                        .iter()
                        .enumerate()
                        .find(|(position, text)| *position != index && normalize_for_match(text) == key);
                    if duplicate.is_some() {
                        texts.remove(index);
                    } else if let Some(slot) = texts.get_mut(index) {
                        *slot = cleaned;
                    }
                    changed += 1;
                }
                BotMemoryOperation::Remove { match_text } => {
                    let located = locate_entry(&texts, match_text);
                    let index = match located {
                        Located::Found { index } => index,
                        Located::Missing { code, candidates } => {
                            let message = if code == BotMemoryApplyErrorCode::AmbiguousMatch {
                                format!(
                                    "{label}: \"{match_text}\" matches {} entries. Quote more of the one you mean.",
                                    candidates.len()
                                )
                            } else {
                                format!("{label}: no entry matches \"{match_text}\".")
                            };
                            return Ok(fail(code, message, Some(candidates), current.clone(), loaded));
                        }
                    };
                    if index < texts.len() {
                        texts.remove(index);
                    }
                    changed += 1;
                }
            }
        }
        if changed == 0 {
            return Ok(BotMemoryApplyResult {
                ok: true,
                code: None,
                target,
                changed: 0,
                texts,
                error: None,
                candidates: None,
                loaded,
            });
        }

        let limit = memory_limit(target);
        let before = used_chars(&current);
        let after = used_chars(&texts);
        if after > limit && (added > 0 || after > before) {
            let message = format!(
                "{} would be {} characters over its {} limit. Retry as ONE call that removes or shortens stale entries and adds this one.",
                store_label(target),
                format_count(after - limit),
                format_count(limit)
            );
            return Ok(fail(BotMemoryApplyErrorCode::OverBudget, message, None, current.clone(), loaded));
        }
        if texts.len() > BOT_MEMORY_LIMITS.max_entries && texts.len() > current.len() {
            let message = format!(
                "{} would hold {} entries; it can hold at most {}. Retry as ONE call that removes or merges stale entries and adds this one.",
                store_label(target),
                texts.len(),
                BOT_MEMORY_LIMITS.max_entries
            );
            return Ok(fail(BotMemoryApplyErrorCode::OverBudget, message, None, current.clone(), loaded));
        }
        self.write_store(bot_id, target, &texts, options.assert_current.as_ref())?;
        let loaded_after = self.load_inner(bot_id)?;
        Ok(BotMemoryApplyResult {
            ok: true,
            code: None,
            target,
            changed,
            texts,
            error: None,
            candidates: None,
            loaded: loaded_after,
        })
    }

    fn edit_inner(&self, bot_id: &str, edit: &BotMemoryEdit) -> Result<BotMemoryEditOutcome, BotMemoryError> {
        self.guard(bot_id)?;
        let loaded = self.load_inner(bot_id)?;
        let fail = |code: BotMemoryEditErrorCode, message: String, loaded: LoadedBotMemory| BotMemoryEditOutcome {
            ok: false,
            code: Some(code),
            message: Some(message),
            changed: false,
            loaded,
            previous: None,
        };

        if matches!(edit, BotMemoryEdit::Clear) {
            let memory_path = bot_memory_file(&self.profile_dir, bot_id, BotMemoryTarget::Memory)?;
            let user_path = bot_memory_file(&self.profile_dir, bot_id, BotMemoryTarget::User)?;
            let files = [self.read_file(&memory_path), self.read_file(&user_path)];
            let mut to_clear = Vec::new();
            for (index, file) in files.iter().enumerate() {
                let target = super::files::BOT_MEMORY_TARGETS[index];
                let should_clear = match file {
                    RawMemoryFile::Unreadable { .. } => true,
                    RawMemoryFile::Ok { content, .. } => !content.is_empty(),
                    RawMemoryFile::Missing => false,
                };
                if should_clear {
                    to_clear.push(target);
                }
            }
            for target in &to_clear {
                self.write_store(bot_id, *target, &[], None)?;
            }
            if to_clear.is_empty() {
                return Ok(BotMemoryEditOutcome {
                    ok: true,
                    code: None,
                    message: None,
                    changed: false,
                    loaded,
                    previous: None,
                });
            }
            return Ok(BotMemoryEditOutcome {
                ok: true,
                code: None,
                message: None,
                changed: true,
                loaded: self.load_inner(bot_id)?,
                previous: Some(loaded),
            });
        }

        if !loaded.readable {
            return Ok(fail(
                BotMemoryEditErrorCode::Invalid,
                "Memory couldn't be read. Erase it to start over.".to_owned(),
                loaded,
            ));
        }
        let (target, entry_id, replacement) = match edit {
            BotMemoryEdit::Replace { target, entry_id, text } => (*target, entry_id.as_str(), Some(text.as_str())),
            BotMemoryEdit::Remove { target, entry_id } => (*target, entry_id.as_str(), None),
            BotMemoryEdit::Clear => {
                return Ok(fail(
                    BotMemoryEditErrorCode::Invalid,
                    "Memory couldn't be read. Erase it to start over.".to_owned(),
                    loaded,
                ));
            }
        };
        let current = loaded.store(target).texts.clone();
        let index = current.iter().position(|text| memory_entry_id(target, text) == entry_id);

        if replacement.is_none() {
            let Some(index) = index else {
                return Ok(fail(
                    BotMemoryEditErrorCode::EntryNotFound,
                    "That memory changed or was already removed.".to_owned(),
                    loaded,
                ));
            };
            let texts: Vec<String> = current
                .iter()
                .enumerate()
                .filter(|(position, _)| *position != index)
                .map(|(_, text)| text.clone())
                .collect();
            self.write_store(bot_id, target, &texts, None)?;
            return Ok(BotMemoryEditOutcome {
                ok: true,
                code: None,
                message: None,
                changed: true,
                loaded: self.load_inner(bot_id)?,
                previous: Some(loaded),
            });
        }

        let text = clean_entry_text(replacement.unwrap_or_default());
        match entry_problem(&text) {
            Some(EntryProblem::Blocked) => {
                return Ok(fail(BotMemoryEditErrorCode::Blocked, BOT_MEMORY_BLOCKED_MESSAGE.to_owned(), loaded));
            }
            Some(problem) => {
                return Ok(fail(BotMemoryEditErrorCode::Invalid, problem_text(problem).to_owned(), loaded));
            }
            None => {}
        }
        let texts: Vec<String> = if let Some(index) = index {
            if current.get(index).map(String::as_str) == Some(text.as_str()) {
                return Ok(BotMemoryEditOutcome {
                    ok: true,
                    code: None,
                    message: None,
                    changed: false,
                    loaded,
                    previous: None,
                });
            }
            let key = normalize_for_match(&text);
            let duplicate = current
                .iter()
                .enumerate()
                .find(|(position, other)| *position != index && normalize_for_match(other) == key);
            if duplicate.is_some() {
                current
                    .iter()
                    .enumerate()
                    .filter(|(position, _)| *position != index)
                    .map(|(_, other)| other.clone())
                    .collect()
            } else {
                current
                    .iter()
                    .enumerate()
                    .map(|(position, other)| if position == index { text.clone() } else { other.clone() })
                    .collect()
            }
        } else if memory_entry_id(target, &text) == entry_id {
            let key = normalize_for_match(&text);
            if current.iter().any(|other| normalize_for_match(other) == key) {
                return Ok(BotMemoryEditOutcome {
                    ok: true,
                    code: None,
                    message: None,
                    changed: false,
                    loaded,
                    previous: None,
                });
            }
            let mut next = current.clone();
            next.push(text);
            next
        } else {
            return Ok(fail(
                BotMemoryEditErrorCode::EntryNotFound,
                "That memory changed or was already removed.".to_owned(),
                loaded,
            ));
        };
        let limit = memory_limit(target);
        let after = used_chars(&texts);
        let too_many = texts.len() > BOT_MEMORY_LIMITS.max_entries && texts.len() > current.len();
        if (after > limit && after > used_chars(&current)) || too_many {
            return Ok(fail(
                BotMemoryEditErrorCode::OverBudget,
                "That's more than this memory can hold. Shorten it or delete something first.".to_owned(),
                loaded,
            ));
        }
        self.write_store(bot_id, target, &texts, None)?;
        Ok(BotMemoryEditOutcome {
            ok: true,
            code: None,
            message: None,
            changed: true,
            loaded: self.load_inner(bot_id)?,
            previous: Some(loaded),
        })
    }
}

impl BotMemoryStore for FileBotMemoryStore {
    fn load(&self, bot_id: &str) -> Result<LoadedBotMemory, BotMemoryError> {
        // Reads are not queued: they observe either the previous or the new whole file.
        self.load_inner(bot_id)
    }

    fn apply(
        &self,
        bot_id: &str,
        target: BotMemoryTarget,
        operations: &[BotMemoryOperation],
        options: &BotMemoryApplyOptions,
    ) -> Result<BotMemoryApplyResult, BotMemoryError> {
        let _queue = lock(&self.queue);
        self.apply_inner(bot_id, target, operations, options)
    }

    fn edit(&self, bot_id: &str, edit: &BotMemoryEdit) -> Result<BotMemoryEditOutcome, BotMemoryError> {
        let _queue = lock(&self.queue);
        self.edit_inner(bot_id, edit)
    }

    fn forget_bot(&self, bot_id: &str) {
        lock(&self.forgotten).insert(bot_id.to_owned());
    }
}
