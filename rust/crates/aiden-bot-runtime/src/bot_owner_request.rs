//! Owner request extraction for the Auto approval judge
//! (`main/services/bot-runtime/bot-owner-request.ts`).

use aiden_bots::open_work::provenance::{input_from_answer_hook, input_holds_others_words};
use aiden_bots::proactive::BOT_OPEN_WAITS_HEADER;
use aiden_bots::routine_notes::BOT_ROUTINE_NOTES_HEADER;
use aiden_bots::scheduled_routines::bot_routine_prompt_of;
use serde_json::Value;

use crate::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND, parse_bot_routine_input_origin};
use crate::bot_tool_policy::bot_turn_of_request;

/// Matches the opening of a block `eventTriggerBlock` wrote (`<event source="`).
pub const EVENT_TRIGGER_BLOCK_MARKER: &str = "<event source=\"";

/// One run input inspected by the Auto approval judge.
#[derive(Debug, Clone)]
pub struct BotRunInputForJudge {
    /// The submission's request id, when the host gave one.
    pub request_id: Option<String>,
    /// The input entry's kind.
    pub kind: String,
    /// Optional structured metadata on the input entry.
    pub data: Option<Value>,
    /// The user text the input put in front of the model.
    pub text: String,
}

/// Whether a request id can carry the owner's words: not another Bot, a retired channel, a peer,
/// a chat bridge, a self-introduction, or a wake-up the Bot set.
fn owner_request_id(request_id: Option<&str>) -> bool {
    let turn = bot_turn_of_request(request_id);
    !(turn.bot_message
        || turn.retired_ingress
        || turn.peer
        || turn.intro
        || turn.chat_bridge
        || request_id.is_some_and(|id| id.starts_with("wake:")))
}

/// Whether a run was started only by the owner's own messages: every input is one the person sent,
/// never a routine (even one they accepted), an event, another Bot, a peer,
/// a self-introduction, or a wake-up.
pub fn bot_run_started_by_owner(request_ids: Option<&[Option<&str>]>) -> bool {
    let Some(ids) = request_ids else {
        return false;
    };
    if ids.is_empty() {
        return false;
    }
    ids.iter().all(|request_id| {
        let Some(id) = request_id else {
            return false;
        };
        owner_request_id(Some(id)) && !bot_turn_of_request(Some(id)).routine
    })
}

/// The owner's own words in one input, or `None` when the input carries anyone else's.
///
/// Unlike main, that covers a peer's, a desktop chat's or a Stop hook's text saved under the person's
/// kind, and the same text sent again with Retry.
pub fn owner_words_of(input: &BotRunInputForJudge) -> Option<String> {
    let turn = bot_turn_of_request(input.request_id.as_deref());
    if !owner_request_id(input.request_id.as_deref())
        || input_holds_others_words(input.data.as_ref(), &input.text)
        || input_from_answer_hook(input.data.as_ref(), &input.text)
    {
        return None;
    }
    if input.kind == BOT_ROUTINE_INPUT_KIND {
        let origin_val = input.data.as_ref().and_then(|d| d.get("routineOrigin"))?;
        let origin = parse_bot_routine_input_origin(origin_val)?;
        if origin.kind == "event" || origin.model_authored_prompt {
            return None;
        }
        if input.text.starts_with(BOT_ROUTINE_NOTES_HEADER)
            || input.text.contains(BOT_OPEN_WAITS_HEADER)
            || input.text.contains("<open_waits>")
            || input.text.contains(EVENT_TRIGGER_BLOCK_MARKER)
        {
            return None;
        }
        return Some(bot_routine_prompt_of(&input.text).to_owned());
    }
    if input.kind == BOT_PERSON_INPUT_KIND || input.kind == "pi.user" {
        if turn.routine {
            return None;
        }
        return Some(input.text.clone());
    }
    None
}

/// The owner's request for a run: every input's own words joined by `\n\n`, or `None` when any
/// input isn't only the owner's.
pub fn owner_request_of(inputs: &[BotRunInputForJudge]) -> Option<String> {
    if inputs.is_empty() {
        return None;
    }
    let mut words = Vec::with_capacity(inputs.len());
    for input in inputs {
        let own = owner_words_of(input)?;
        words.push(own);
    }
    Some(words.join("\n\n"))
}
