//! Open Work provenance resolution (`main/services/bot-open-work/provenance.ts`
//! + `main/services/bot-runtime/bot-input-entry.ts` routine origin token).

#![allow(clippy::type_complexity)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::abort::BotAbortSignal;
use crate::open_work::parse::valid_bot_open_work_id;
use crate::open_work::store::BotOpenWorkOrigin;
use crate::open_work::types::BotOpenWorkSource;

/// Intro request prefix that cannot gain person authority.
pub const BOT_INTRO_REQUEST_PREFIX: &str = "intro:";
/// Entry kind for person inputs.
pub const BOT_PERSON_INPUT_KIND: &str = "aiden.person-input";
/// Entry kind for routine inputs.
pub const BOT_ROUTINE_INPUT_KIND: &str = "aiden.routine-input";
/// Entry kind for peer inputs.
pub const BOT_PEER_INPUT_KIND: &str = "aiden.peer-input";
/// Request id prefix of a paired Bot's delivery.
pub const BOT_PEER_REQUEST_PREFIX: &str = "peer:";
/// Entry data key naming the desktop chat that sent an input (`{ "chatId": ... }`). Rust only: the
/// Electron app keeps the entry and ignores the key.
pub const BOT_CHAT_BRIDGE_INPUT_KEY: &str = "chatBridge";
/// How the host opens every message a desktop chat sends a Bot, in both apps.
pub const BOT_CHAT_BRIDGE_HEADING: &str = "[Bridged from desktop chat ";
/// Entry data key naming the failed routine **Fix with Aiden** asks about (`{ "routineId": ... }`):
/// Aiden wrote the text around the routine's name and last error, which may be anybody's words.
/// Rust only, like [`BOT_CHAT_BRIDGE_INPUT_KEY`].
pub const BOT_ROUTINE_REPAIR_INPUT_KEY: &str = "routineRepair";
/// How that request opens, in both apps (`buildFixBotRoutinePrompt`).
pub const BOT_ROUTINE_REPAIR_HEADING: &str = "Fix the failing routine (ID: ";

/// Entry data key of a message a Stop hook wrote (`{ "answerHook": true }`): nobody sent it. Rust only,
/// like [`BOT_CHAT_BRIDGE_INPUT_KEY`].
pub const BOT_ANSWER_HOOK_INPUT_KEY: &str = "answerHook";
/// How that message opens in both apps (`hookStopContinuation`), around the hook's name.
const BOT_ANSWER_HOOK_HEADING: (&str, &str) = ("[Aiden hook] ", " asked you to keep going before you finish:\n");

/// Whether a Stop hook wrote an input. The Electron app marks its own with nothing but the heading.
pub fn input_from_answer_hook(data: Option<&Value>, text: &str) -> bool {
    let (opens, asks) = BOT_ANSWER_HOOK_HEADING;
    data.and_then(|data| data.get(BOT_ANSWER_HOOK_INPUT_KEY)).is_some_and(|value| !value.is_null())
        || text.trim_start().strip_prefix(opens).is_some_and(|rest| rest.contains(asks))
}

/// Whether an entry only goes on with the turn before it: what a Stop hook asked for after an answer.
/// Every other input starts a turn.
pub fn entry_continues_turn(kind: &str, data: Option<&Value>, text: &str) -> bool {
    kind == "pi.user" && input_from_answer_hook(data, text)
}

/// Whether an input holds a paired Bot's, a desktop chat's or a failed run's words, whatever kind it
/// was saved as.
///
/// Earlier builds saved them all under the person's kind. A peer delivery still has its peer data.
/// The Electron app marks bridged text and repair requests with nothing but their fixed heading.
pub fn input_holds_others_words(data: Option<&Value>, text: &str) -> bool {
    let field = |key: &str| data.and_then(|data| data.get(key)).filter(|value| !value.is_null());
    let request_id = field("requestId").and_then(Value::as_str).unwrap_or_default();
    ["peerOrigin", "peerRequestId", BOT_CHAT_BRIDGE_INPUT_KEY, BOT_ROUTINE_REPAIR_INPUT_KEY]
        .iter()
        .any(|key| field(key).is_some())
        || [BOT_PEER_REQUEST_PREFIX, crate::messages::shared::BOT_CHAT_BRIDGE_REQUEST_PREFIX]
            .iter()
            .any(|prefix| request_id.starts_with(prefix))
        || [BOT_CHAT_BRIDGE_HEADING, BOT_ROUTINE_REPAIR_HEADING]
            .iter()
            .any(|heading| text.trim_start().starts_with(heading))
}

/// What Retry on a failed turn sends again as the person's message: nothing for a blank input,
/// somebody else's words or a hook's output. Main offers those too.
pub fn words_to_retry(data: Option<&Value>, text: &str) -> Option<String> {
    let own = !text.trim().is_empty() && !input_holds_others_words(data, text) && !input_from_answer_hook(data, text);
    own.then(|| text.to_owned())
}

/// Durable host routine input origin payload (`BotRoutineInputOrigin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotRoutineInputOrigin {
    /// Schema version (1).
    pub version: u32,
    /// Target Bot id.
    pub bot_id: String,
    /// Routine id.
    pub routine_id: String,
    /// Run/request id.
    pub run_id: String,
    /// `"scheduled" | "manual" | "event" | "retry" | "catch_up"`.
    pub kind: String,
    /// True when the routine prompt was authored or rewritten directly by the Bot without person review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_authored_prompt: bool,
}

/// Branded token proving a routine origin was issued by the host sender, not forged by a plain caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedBotRoutineInputOrigin {
    /// Underlying durable origin payload.
    pub origin: BotRoutineInputOrigin,
    issued_by_host: bool,
}

impl IssuedBotRoutineInputOrigin {
    /// Construct an unissued (plain/forged) wrapper for testing `is_issued_bot_routine_input_origin`.
    pub fn unissued(origin: BotRoutineInputOrigin) -> Self {
        Self { origin, issued_by_host: false }
    }
}

/// Issue a host-branded routine input origin.
pub fn issue_bot_routine_input_origin(origin: BotRoutineInputOrigin) -> IssuedBotRoutineInputOrigin {
    IssuedBotRoutineInputOrigin { origin, issued_by_host: true }
}

/// Check whether `candidate` was issued by [`issue_bot_routine_input_origin`].
pub fn is_issued_bot_routine_input_origin(candidate: &IssuedBotRoutineInputOrigin) -> bool {
    candidate.issued_by_host
}

/// Parse a durable `BotRoutineInputOrigin` from JSON.
pub fn parse_bot_routine_input_origin(value: &Value) -> Option<BotRoutineInputOrigin> {
    let parsed: BotRoutineInputOrigin = serde_json::from_value(value.clone()).ok()?;
    if parsed.version != 1
        || ![&parsed.bot_id, &parsed.routine_id, &parsed.run_id].into_iter().all(|id| valid_bot_open_work_id(id))
        || !matches!(parsed.kind.as_str(), "scheduled" | "manual" | "event" | "retry" | "catch_up")
    {
        return None;
    }
    Some(parsed)
}

/// Submission record visible to a Bot tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotToolCallSubmission {
    /// Numeric submission id.
    pub id: u64,
    /// Submission type (`"input"`).
    pub kind: String,
    /// Status (`"placed"`, `"done"`, `"queued"`, `"unanswered"`).
    pub status: String,
    /// Request id.
    pub request_id: String,
    /// Entry id.
    pub entry: u64,
}

/// Context entry visible to a Bot tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotToolCallEntry {
    /// Entry id.
    pub id: u64,
    /// Entry kind (`"pi.user"`, `"aiden.routine-input"`, `"aiden.bot-notice"`, etc.).
    pub kind: String,
    /// Optional structured entry data.
    pub data: Option<Value>,
    /// Role of first model message (e.g. `Some("user")`).
    pub first_message_role: Option<String>,
    /// The text of the entry's user messages.
    pub text: String,
}

/// Resolver callback checking whether a routine request was accepted by the person.
pub type BotOpenWorkRoutineOriginFn<'a> =
    &'a dyn Fn(&str, &str, &str, Option<&BotRoutineInputOrigin>) -> Result<Option<(String, String)>, String>;

/// Resolve only current placed host inputs for Open Work provenance.
#[allow(clippy::too_many_arguments)]
pub fn resolve_bot_open_work_origin(
    bot_id: &str,
    signal: Option<&BotAbortSignal>,
    run_request_ids: &[String],
    submissions: &[BotToolCallSubmission],
    entries: &[BotToolCallEntry],
    source_index: Option<usize>,
    routine: BotOpenWorkRoutineOriginFn<'_>,
    peer: Option<&dyn Fn(&str) -> Result<BotOpenWorkOrigin, String>>,
) -> Result<BotOpenWorkOrigin, String> {
    if let Some(sig) = signal
        && sig.aborted()
    {
        return Err(sig.reason());
    }
    if run_request_ids.is_empty() || run_request_ids.len() > 64 || run_request_ids.iter().any(String::is_empty) {
        return Err("Open work needs a current accepted person request or routine.".to_owned());
    }
    let index = match source_index {
        Some(i) => i,
        None if run_request_ids.len() == 1 => 0,
        None => return Err("Choose sourceIndex for one of this run's current inputs.".to_owned()),
    };
    if index >= run_request_ids.len() {
        return Err("Choose sourceIndex for one of this run's current inputs.".to_owned());
    }
    let request_id = &run_request_ids[index];
    let Some(record) = submissions.get(index) else {
        return Err("This input is no longer active for Open work.".to_owned());
    };
    if record.kind != "input" || record.status != "placed" || &record.request_id != request_id {
        return Err("This input is no longer active for Open work.".to_owned());
    }
    let Some(entry) = entries.iter().find(|e| e.id == record.entry) else {
        return Err("The source input could not be verified.".to_owned());
    };
    if entry.first_message_role.as_deref() != Some("user") {
        return Err("The source input could not be verified.".to_owned());
    }
    let hidden = entries.iter().any(|c| {
        c.kind == "aiden.bot-notice"
            && c.data.as_ref().and_then(|d| d.get("notice")).and_then(Value::as_str) == Some("hidden_input")
            && c.data.as_ref().and_then(|d| d.get("requestId")).and_then(Value::as_str) == Some(request_id.as_str())
    });
    if hidden {
        return Err("Hidden and self-generated input cannot create Open work.".to_owned());
    }

    let origin = if entry.kind == BOT_PEER_INPUT_KIND {
        let Some(peer_fn) = peer else {
            return Err("Peer Open work needs its protected exchange host.".to_owned());
        };
        let o = peer_fn(bot_id)?;
        let matches = o.request_id == *request_id
            && matches!(
                &o.source,
                BotOpenWorkSource::Peer { submission_id: Some(s), entry_id: Some(e), .. }
                    if s == &record.id.to_string() && e == &entry.id.to_string()
            );
        if !matches {
            return Err("The peer work source changed.".to_owned());
        }
        o
    } else if entry.kind == BOT_ROUTINE_INPUT_KIND {
        let raw_origin = entry.data.as_ref().and_then(|d| d.get("routineOrigin"));
        let stored = match raw_origin {
            Some(val) => {
                let Some(parsed) = parse_bot_routine_input_origin(val) else {
                    return Err("This routine input has invalid host provenance.".to_owned());
                };
                if parsed.bot_id != bot_id || parsed.run_id != *request_id {
                    return Err("The routine origin belongs to another request.".to_owned());
                }
                Some(parsed)
            }
            None => None,
        };
        let Some((routine_id, run_id)) = routine(bot_id, request_id, &record.id.to_string(), stored.as_ref())? else {
            return Err("This input does not belong to an accepted person-created routine.".to_owned());
        };
        BotOpenWorkOrigin {
            request_id: request_id.clone(),
            source: BotOpenWorkSource::Routine {
                submission_id: record.id.to_string(),
                entry_id: entry.id.to_string(),
                routine_id,
                run_id,
            },
        }
    } else if entry.kind == "pi.user" || entry.kind == BOT_PERSON_INPUT_KIND {
        if request_id.starts_with(BOT_INTRO_REQUEST_PREFIX)
            || request_id.starts_with("routine:")
            || request_id.starts_with("wake:")
            || request_id.starts_with(BOT_PEER_REQUEST_PREFIX)
            || request_id.starts_with(crate::messages::shared::BOT_CHAT_BRIDGE_REQUEST_PREFIX)
            || input_holds_others_words(entry.data.as_ref(), &entry.text)
            || input_from_answer_hook(entry.data.as_ref(), &entry.text)
        {
            return Err("This input's host provenance is not a person request.".to_owned());
        }
        BotOpenWorkOrigin {
            request_id: request_id.clone(),
            source: BotOpenWorkSource::Person {
                submission_id: Some(record.id.to_string()),
                entry_id: Some(entry.id.to_string()),
            },
        }
    } else {
        return Err("This input cannot create Open work.".to_owned());
    };

    if let Some(sig) = signal
        && sig.aborted()
    {
        return Err(sig.reason());
    }
    Ok(origin)
}
