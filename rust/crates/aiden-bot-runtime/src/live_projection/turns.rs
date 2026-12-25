//! Where one turn of a Bot's conversation ends and the next begins.

use aiden_bots::open_work::provenance::entry_continues_turn;
use serde_json::Value;

use super::extract_text_and_images;
use crate::bot_input_entry::{BOT_PEER_INPUT_KIND, is_bot_input_entry_kind};
use crate::durable_harness::{EntryRecord, USER_ENTRY_KIND};

#[derive(Debug, Clone)]
pub(super) struct ProjectedTurn {
    pub(super) silent: bool,
    pub(super) retry_text: Option<String>,
    pub(super) entry_id: Option<String>,
    pub(super) is_person: bool,
}

/// Goes on with the turn a Stop hook would not let end: the same input, with the same words to retry.
/// Only its silence is judged answer by answer.
pub(super) fn continue_turn(turns: &mut Vec<ProjectedTurn>, current: Option<usize>) -> Option<usize> {
    let turn = ProjectedTurn { silent: false, ..turns[current?].clone() };
    turns.push(turn);
    Some(turns.len() - 1)
}

/// Hides every part of the turn `index` belongs to.
pub(super) fn silence_turn(turns: &mut [ProjectedTurn], index: usize) {
    turns[index].silent = true;
    let Some(input) = turns[index].entry_id.clone() else { return };
    let parts = turns.iter_mut().filter(|turn| turn.entry_id.as_ref() == Some(&input));
    parts.for_each(|turn| turn.silent = true);
}

/// What a Stop hook asked for: neither a message of the person's nor a turn of its own.
pub(super) fn continues_turn(entry: &EntryRecord) -> bool {
    entry.kind == USER_ENTRY_KIND
        && entry_continues_turn(&entry.kind, entry.data.as_ref(), &extract_text_and_images(&entry.model).0)
}

pub(super) fn find_active_turn_boundary(entries: &[EntryRecord]) -> usize {
    for (i, record) in entries.iter().enumerate().rev() {
        if record.kind == BOT_PEER_INPUT_KIND {
            return i;
        }
        if is_bot_input_entry_kind(&record.kind)
            && record.model.first().and_then(|m| m.get("role")).and_then(Value::as_str) == Some("user")
            && !continues_turn(record)
        {
            return i;
        }
    }
    0
}

pub(super) fn has_same_raw_prefix(entries: &[EntryRecord], prefix: &[EntryRecord]) -> bool {
    if entries.len() < prefix.len() {
        return false;
    }
    entries[..prefix.len()] == prefix[..]
}
