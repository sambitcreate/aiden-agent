//! Brings the one `memory.md` earlier versions of `aiden serve` kept for a Bot into the memory both
//! apps read (`MEMORY.md`, `main/services/bot-memory/files.ts:39`).
//!
//! It runs once per Bot. `memory.md` stays where it is, and what `MEMORY.md` already holds comes
//! first, byte for byte: also an entry no Bot could save, which only the person may shorten. A run
//! that was cut short adds only what is still missing.

use std::io::Read;
use std::path::{Component, Path};

use aiden_core::utf16_len;
use aiden_fs::{WriteAtomic, write_file_atomic};
use serde_json::json;

use super::files::{
    RawMemoryFile, bot_memory_directory, bot_memory_file, read_memory_file, serialize_entries, split_entries,
    validate_entries,
};
use super::store::FileBotMemoryStore;
use super::types::{BOT_MEMORY_ENTRY_DELIMITER, BOT_MEMORY_LIMITS, BotMemoryError, BotMemoryTarget};

/// The file earlier versions wrote, in the Bot's folder.
const SERVE_MEMORY_FILE: &str = "memory.md";
/// Says the import is done. It stands beside `MEMORY.md`.
const IMPORTED_FILE: &str = "serve-memory-imported.json";
/// Far above what a Bot could save.
const MAX_BYTES: u64 = 1024 * 1024;

/// What an import did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServeMemoryImport {
    /// Entries `MEMORY.md` gained.
    pub added: usize,
    /// Entries left behind in `memory.md`: unsafe text, or more than a memory can hold.
    pub left_out: usize,
}

fn store_error(error: impl std::fmt::Display) -> BotMemoryError {
    BotMemoryError::Store(error.to_string())
}

/// A long note, in pieces an entry can hold, cut between words.
fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_inclusive(char::is_whitespace) {
        let mut rest = word;
        loop {
            let fits =
                out.last().is_some_and(|piece| utf16_len(piece) + utf16_len(rest) <= BOT_MEMORY_LIMITS.entry_chars);
            if fits {
                if let Some(piece) = out.last_mut() {
                    piece.push_str(rest);
                }
                break;
            }
            if utf16_len(rest) <= BOT_MEMORY_LIMITS.entry_chars {
                out.push(rest.to_owned());
                break;
            }
            // A character is at most two UTF-16 units.
            let cut = rest.char_indices().nth(BOT_MEMORY_LIMITS.entry_chars / 2).map_or(rest.len(), |(at, _)| at);
            let (head, tail) = rest.split_at(cut);
            out.push(head.to_owned());
            rest = tail;
        }
    }
    out.into_iter().map(|piece| piece.trim().to_owned()).filter(|piece| !piece.is_empty()).collect()
}

/// The notes in a free-form `memory.md`: one for each list item and paragraph.
fn serve_memory_entries(content: &str) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    for part in split_entries(content) {
        let mut open = false;
        for line in part.lines() {
            if line.trim().is_empty() {
                open = false;
                continue;
            }
            let item = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
            match (item, open.then(|| notes.last_mut()).flatten()) {
                (None, Some(note)) => {
                    note.push('\n');
                    note.push_str(line);
                }
                _ => notes.push(item.unwrap_or(line).to_owned()),
            }
            open = true;
        }
    }
    notes.iter().flat_map(|note| pieces(note)).collect()
}

/// `memory.md`, unless it is missing or no plain file. A Bot's shell can put a link there.
fn read_serve_memory(path: &Path) -> Result<Option<String>, BotMemoryError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(store_error(error)),
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(store_error)?;
    let _read = file.take(MAX_BYTES).read_to_end(&mut bytes).map_err(store_error)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

impl FileBotMemoryStore {
    /// Adds what `bot_id`'s `memory.md` holds to its `MEMORY.md`, once. `None` when there is nothing to
    /// bring over, or it was done before.
    pub fn import_serve_memory(&self, bot_id: &str) -> Result<Option<ServeMemoryImport>, BotMemoryError> {
        self.exclusively(|| {
            let directory = bot_memory_directory(self.profile_dir(), bot_id)?;
            let done = directory.join(IMPORTED_FILE);
            // Earlier versions named the folder after the id itself.
            let one_name = matches!(Path::new(bot_id).components().collect::<Vec<_>>()[..], [Component::Normal(_)]);
            if done.exists() || !one_name {
                return Ok(None);
            }
            let old = self.profile_dir().join("bots").join(bot_id).join(SERVE_MEMORY_FILE);
            let Some(content) = read_serve_memory(&old)? else { return Ok(None) };
            let held = match read_memory_file(&bot_memory_file(self.profile_dir(), bot_id, BotMemoryTarget::Memory)?) {
                RawMemoryFile::Missing => String::new(),
                RawMemoryFile::Ok { content, .. } => content,
                // The person erases it first (`edit`, `clear`).
                RawMemoryFile::Unreadable { .. } => return Err(BotMemoryError::Unreadable),
            };
            let mut entries = split_entries(&held);
            let before = validate_entries(&entries);
            let is_empty = entries.is_empty();
            entries.extend(serve_memory_entries(&content));
            let all = validate_entries(&entries);
            let new = all.texts.get(before.texts.len()..).unwrap_or_default();
            let imported = ServeMemoryImport {
                added: new.len(),
                left_out: (all.blocked_count + all.dropped_count) - (before.blocked_count + before.dropped_count),
            };
            if imported.added > 0 {
                let mut memory = if is_empty { String::new() } else { held + BOT_MEMORY_ENTRY_DELIMITER };
                memory.push_str(&serialize_entries(new));
                self.write_content(bot_id, BotMemoryTarget::Memory, &memory, None)?;
            } else {
                self.create_directory(bot_id)?;
            }
            let record = json!({ "version": 1, "added": imported.added, "leftOut": imported.left_out });
            write_file_atomic(
                &done,
                record.to_string().as_bytes(),
                WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() },
            )
            .map_err(store_error)?;
            Ok(Some(imported))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_a_list_item_or_a_paragraph() {
        let notes = serve_memory_entries("# Food\n- Likes tea.\n  Green, no sugar.\n* Eats late.\n\nLives in Oslo.\n");
        assert_eq!(notes, ["# Food", "Likes tea.\n  Green, no sugar.", "Eats late.", "Lives in Oslo."]);
        assert_eq!(serve_memory_entries("One\n§\nTwo"), ["One", "Two"]);
        assert!(serve_memory_entries(" \n\n").is_empty());
    }

    #[test]
    fn a_long_note_loses_no_word() {
        let long: String = (0..300).map(|word| format!("word{word} ")).collect();
        let notes = serve_memory_entries(&format!("{long}{}", "x".repeat(1_200)));
        assert!(notes.iter().all(|note| utf16_len(note) <= BOT_MEMORY_LIMITS.entry_chars));
        let words = |text: &str| text.split_whitespace().map(ToOwned::to_owned).collect::<Vec<_>>();
        let kept: Vec<String> = notes.iter().flat_map(|note| words(note)).filter(|word| !word.contains('x')).collect();
        assert_eq!(kept, words(&long));
        assert_eq!(notes.concat().matches('x').count(), 1_200);
    }
}
