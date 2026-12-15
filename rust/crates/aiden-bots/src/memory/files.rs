//! On-disk layout and pure parsing of a Bot's memory:
//! `main/services/bot-memory/files.ts`.
//!
//! `<profile>/bots/<botDirectoryName(id)>/memory/MEMORY.md` holds the Bot's own notes and
//! `USER.md` what it knows about the person. Each file is UTF-8 with no header: entries separated
//! by a line holding only `§`. Reads validate every entry (`validate_entries`), so a blocked,
//! oversize or duplicate entry the shell planted is dropped rather than trusted.

use std::path::{Path, PathBuf};

use aiden_core::utf16_len;
use icu_normalizer::ComposingNormalizerBorrowed;
use sha2::{Digest, Sha256};

use crate::browser::bot_directory_name;

use super::scan::{MemoryScanResult, scan_memory_text};
use super::types::{BOT_MEMORY_ENTRY_DELIMITER, BOT_MEMORY_LIMITS, BotMemoryEntry, BotMemoryError, BotMemoryTarget};

/// `BOT_MEMORY_DIRECTORY`.
pub const BOT_MEMORY_DIRECTORY: &str = "memory";
/// `BOT_MEMORY_TARGETS`.
pub const BOT_MEMORY_TARGETS: [BotMemoryTarget; 2] = BotMemoryTarget::ALL;

/// `BOT_MEMORY_FILE_NAMES`.
pub fn bot_memory_file_name(target: BotMemoryTarget) -> &'static str {
    match target {
        BotMemoryTarget::Memory => "MEMORY.md",
        BotMemoryTarget::User => "USER.md",
    }
}

/// `botMemoryDirectory`.
pub fn bot_memory_directory(profile_dir: &Path, bot_id: &str) -> Result<PathBuf, BotMemoryError> {
    let directory = bot_directory_name(bot_id).map_err(BotMemoryError::InvalidBot)?;
    Ok(profile_dir.join("bots").join(directory).join(BOT_MEMORY_DIRECTORY))
}

/// `botMemoryFile`.
pub fn bot_memory_file(profile_dir: &Path, bot_id: &str, target: BotMemoryTarget) -> Result<PathBuf, BotMemoryError> {
    Ok(bot_memory_directory(profile_dir, bot_id)?.join(bot_memory_file_name(target)))
}

/// `memoryLimit`.
pub fn memory_limit(target: BotMemoryTarget) -> usize {
    match target {
        BotMemoryTarget::Memory => BOT_MEMORY_LIMITS.memory_chars,
        BotMemoryTarget::User => BOT_MEMORY_LIMITS.user_chars,
    }
}

fn hex(digest: impl AsRef<[u8]>) -> String {
    digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Content-addressed: the first 16 hex characters of sha256(target + "\0" + text).
pub fn memory_entry_id(target: BotMemoryTarget, text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(target.as_str().as_bytes());
    hasher.update([0]);
    hasher.update(text.as_bytes());
    hex(hasher.finalize()).chars().take(16).collect()
}

/// Whitespace- and case-insensitive form used for duplicates and substring matches.
pub fn normalize_for_match(text: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(text).into_owned();
    normalized.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Trimmed, `\r\n` → `\n`.
pub fn clean_entry_text(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            cleaned.push('\n');
        } else {
            cleaned.push(character);
        }
    }
    cleaned.trim().to_owned()
}

/// Why an entry cannot be stored (`EntryProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryProblem {
    /// Empty entry.
    Empty,
    /// Longer than `entryChars`.
    TooLong,
    /// Contains a line holding only `§`.
    Invalid,
    /// Matched the threat scan.
    Blocked,
}

impl EntryProblem {
    /// The TS problem string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::TooLong => "too_long",
            Self::Invalid => "invalid",
            Self::Blocked => "blocked",
        }
    }
}

/// Why `text` (already cleaned) cannot be stored, or `None`.
pub fn entry_problem(text: &str) -> Option<EntryProblem> {
    if text.is_empty() {
        return Some(EntryProblem::Empty);
    }
    if utf16_len(text) > BOT_MEMORY_LIMITS.entry_chars {
        return Some(EntryProblem::TooLong);
    }
    if text.split('\n').any(|line| line.trim() == "§") {
        return Some(EntryProblem::Invalid);
    }
    if scan_memory_text(text) != MemoryScanResult::Ok {
        return Some(EntryProblem::Blocked);
    }
    None
}

/// `serializeEntries`.
pub fn serialize_entries(texts: &[String]) -> String {
    texts.join(BOT_MEMORY_ENTRY_DELIMITER)
}

/// Characters the entries use once serialized, which is what the budget counts.
pub fn used_chars(texts: &[String]) -> usize {
    utf16_len(&serialize_entries(texts))
}

/// Split file content into trimmed, non-empty raw entries (unvalidated).
pub fn split_entries(content: &str) -> Vec<String> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut parts: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in normalized.split('\n') {
        if line.trim() == "§" {
            parts.push(current.join("\n"));
            current = Vec::new();
        } else {
            current.push(line);
        }
    }
    parts.push(current.join("\n"));
    parts.into_iter().map(|part| part.trim().to_owned()).filter(|part| !part.is_empty()).collect()
}

/// Read validation results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedStore {
    /// Every entry that passed validation, in file order.
    pub texts: Vec<String>,
    /// Entries dropped by the threat scan.
    pub blocked_count: usize,
    /// Entries dropped for being empty, too long, holding a delimiter line or past the cap.
    pub dropped_count: usize,
}

/// Read validation: drop blocked, oversize and duplicate entries, and keep at most `maxEntries`.
pub fn validate_entries(raw_entries: &[String]) -> ValidatedStore {
    let mut texts: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut blocked_count = 0;
    let mut dropped_count = 0;
    for raw in raw_entries {
        let text = clean_entry_text(raw);
        match entry_problem(&text) {
            Some(EntryProblem::Blocked) => {
                blocked_count += 1;
                continue;
            }
            Some(_) => {
                dropped_count += 1;
                continue;
            }
            None => {}
        }
        let key = normalize_for_match(&text);
        if seen.contains(&key) {
            continue;
        }
        if texts.len() >= BOT_MEMORY_LIMITS.max_entries {
            dropped_count += 1;
            continue;
        }
        seen.insert(key);
        texts.push(text);
    }
    ValidatedStore { texts, blocked_count, dropped_count }
}

/// The longest prefix of `texts` whose serialized size fits `limit`.
pub fn prefix_within(texts: &[String], limit: usize) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for text in texts {
        let mut candidate = kept.clone();
        candidate.push(text.clone());
        if used_chars(&candidate) > limit {
            break;
        }
        kept.push(text.clone());
    }
    kept
}

/// `toEntries`.
pub fn to_entries(target: BotMemoryTarget, texts: &[String]) -> Vec<BotMemoryEntry> {
    texts.iter().map(|text| BotMemoryEntry { id: memory_entry_id(target, text), text: text.clone() }).collect()
}

/// One raw memory file (`RawMemoryFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawMemoryFile {
    /// The file does not exist.
    Missing,
    /// A decoded file.
    Ok {
        /// Decoded UTF-8 content.
        content: String,
        /// The file's bytes.
        bytes: Vec<u8>,
        /// File modification time in epoch milliseconds.
        mtime_ms: i64,
    },
    /// An I/O error or invalid UTF-8.
    Unreadable {
        /// Why the file could not be read.
        reason: String,
    },
}

impl RawMemoryFile {
    /// The TS `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Ok { .. } => "ok",
            Self::Unreadable { .. } => "unreadable",
        }
    }
}

/// Both stores' files, keyed by target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFiles {
    /// `MEMORY.md`.
    pub memory: RawMemoryFile,
    /// `USER.md`.
    pub user: RawMemoryFile,
}

impl MemoryFiles {
    /// The file for `target`.
    pub fn get(&self, target: BotMemoryTarget) -> &RawMemoryFile {
        match target {
            BotMemoryTarget::Memory => &self.memory,
            BotMemoryTarget::User => &self.user,
        }
    }
}

/// Read one memory file, optionally running a test seam just before the read.
pub fn read_memory_file_with(path: &Path, hook: Option<&(dyn Fn(&Path) + Send + Sync)>) -> RawMemoryFile {
    if let Some(hook) = hook {
        hook(path);
    }
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return RawMemoryFile::Missing,
        Err(error) => return RawMemoryFile::Unreadable { reason: error.to_string() },
    };
    if !metadata.is_file() {
        return RawMemoryFile::Unreadable { reason: "not a file".to_owned() };
    }
    let mtime_ms = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    match std::fs::read(path) {
        Err(error) => RawMemoryFile::Unreadable { reason: error.to_string() },
        Ok(bytes) => match String::from_utf8(bytes.clone()) {
            Ok(content) => RawMemoryFile::Ok { content, bytes, mtime_ms },
            Err(_) => RawMemoryFile::Unreadable { reason: "invalid UTF-8".to_owned() },
        },
    }
}

/// `readMemoryFile` without a seam.
pub fn read_memory_file(path: &Path) -> RawMemoryFile {
    read_memory_file_with(path, None)
}

/// First 16 hex characters of sha256 over both files' bytes (missing = empty).
pub fn memory_revision(files: &MemoryFiles) -> String {
    let mut hasher = Sha256::new();
    for target in BOT_MEMORY_TARGETS {
        let file = files.get(target);
        hasher.update(format!("{}:{}:", target.as_str(), file.kind()).as_bytes());
        if let RawMemoryFile::Ok { bytes, .. } = file {
            hasher.update(bytes);
        }
        hasher.update([0]);
    }
    hex(hasher.finalize()).chars().take(16).collect()
}

/// `value.toLocaleString("en-US")` for a non-negative count.
pub fn format_count(value: usize) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(character);
    }
    grouped
}
