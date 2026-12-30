//! The turns of a Bot's conversation, as a phone sees them.

use aiden_shared::js::trim;
use aiden_shared::silent_reply::{BOT_SILENT_REPLY, is_silent_reply};
use serde_json::Value as SjValue;

use super::{entry_kind, is_bot_input_kind};

pub(super) struct TurnState {
    pub(super) silent: bool,
    pub(super) retry_text: Option<String>,
    /// The person did not start it, so a marker that looks like `[SILENT]` is no answer either.
    pub(super) may_be_quiet: bool,
}

/// Goes on with the turn a Stop hook would not let end: the same words to retry. Only its silence is
/// judged answer by answer.
pub(super) fn continue_turn(turns: &mut Vec<TurnState>, current: Option<usize>) -> Option<usize> {
    let TurnState { ref retry_text, may_be_quiet, .. } = turns[current?];
    let retry_text = retry_text.clone();
    turns.push(TurnState { silent: false, retry_text, may_be_quiet });
    Some(turns.len() - 1)
}

/// Whether an answer in `turn` says nothing (`isSilentAnswer`).
pub(super) fn is_silent_answer(turn: Option<&TurnState>, text: &str, tool_calls: usize) -> bool {
    let quiet = turn.is_some_and(|turn| turn.may_be_quiet);
    tool_calls == 0 && if quiet { is_silent_reply(text) } else { trim(text) == BOT_SILENT_REPLY }
}

pub(super) fn input_answered(entries: &[SjValue]) -> bool {
    for entry in entries.iter().rev() {
        let kind = entry_kind(entry);
        if kind == "pi.assistant" {
            return true;
        }
        if is_bot_input_kind(kind) {
            return false;
        }
    }
    false
}
