//! Contract revision 74: seamless desktop and phone sync (`main/services/aiden-remote-protocol.ts`).
//!
//! Two phone-only opt-ins: `inbox:events` (`GET /inbox/events`, content-free invalidation hints)
//! and `runs:prompt-snapshot` (`GET /chats/{chatId}/runs/current/prompt`, the pending approval and
//! question cards without opening a run stream).

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};
use crate::fixture::fixture_record;
use crate::host_feed_fixture::RUN_STATES;
use crate::limits::{MAX_IDENTIFIER_LENGTH, PROTOCOL_VERSION};
use crate::strict_json::assert_json_value;
use crate::text::bounded_js_text;

/// `AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES`.
pub const INBOX_EVENTS_CAPABILITIES: [&str; 1] = ["inbox:events"];
/// `AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES`.
pub const RUN_PROMPT_SNAPSHOT_CAPABILITIES: [&str; 1] = ["runs:prompt-snapshot"];

/// `AidenRemoteInboxHintDomain`: what a hint says may have changed, never how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InboxHintDomain {
    /// The chat list or a chat's summary.
    Chats,
    /// The Bot roster or a Bot's session.
    Bots,
    /// The workspace list.
    Workspaces,
    /// A run started, settled or changed its pending prompt.
    Runs,
    /// The model catalog the host serves.
    Models,
    /// Scheduled tasks.
    Schedules,
    /// The keep-awake state.
    KeepAwake,
    /// The routine feed.
    RoutineFeed,
}

/// `AIDEN_REMOTE_INBOX_HINT_DOMAINS`, in wire order.
pub const INBOX_HINT_DOMAINS: [InboxHintDomain; 8] = [
    InboxHintDomain::Chats,
    InboxHintDomain::Bots,
    InboxHintDomain::Workspaces,
    InboxHintDomain::Runs,
    InboxHintDomain::Models,
    InboxHintDomain::Schedules,
    InboxHintDomain::KeepAwake,
    InboxHintDomain::RoutineFeed,
];

impl InboxHintDomain {
    /// The wire token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::Bots => "bots",
            Self::Workspaces => "workspaces",
            Self::Runs => "runs",
            Self::Models => "models",
            Self::Schedules => "schedules",
            Self::KeepAwake => "keep_awake",
            Self::RoutineFeed => "routine_feed",
        }
    }

    /// Reads a wire token.
    pub fn parse(value: &str) -> Option<Self> {
        INBOX_HINT_DOMAINS.into_iter().find(|domain| domain.as_str() == value)
    }
}

/// `AidenRemoteInboxHintEvent`: one frame on `GET /inbox/events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxHintEvent {
    /// The stream is open and the phone should refresh once.
    Ready,
    /// These domains may have changed.
    Hint(Vec<InboxHintDomain>),
}

impl InboxHintEvent {
    /// The event's `type` token, which is also the SSE event name.
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Hint(_) => "hint",
        }
    }

    /// The wire object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("protocolVersion", u32::from(PROTOCOL_VERSION).into());
        out.insert("type", self.event_type().into());
        if let Self::Hint(domains) = self {
            out.insert("domains", Value::Array(domains.iter().map(|domain| domain.as_str().into()).collect()));
        }
        Value::Object(out)
    }
}

/// `AidenRemoteCurrentRunPromptProjection`: `GET /chats/{chatId}/runs/current/prompt`.
#[derive(Debug, Clone, PartialEq)]
pub struct CurrentRunPromptProjection {
    /// The chat asked about.
    pub chat_id: String,
    /// The active run and its state, or `None` when nothing runs.
    pub run: Option<(String, String)>,
    /// Pending approval cards, projected for the device.
    pub approvals: Vec<Value>,
    /// Pending question prompts.
    pub questions: Vec<Value>,
}

impl CurrentRunPromptProjection {
    /// The snapshot of a chat with no active run.
    pub fn idle(chat_id: &str) -> Self {
        Self { chat_id: chat_id.to_owned(), run: None, approvals: Vec::new(), questions: Vec::new() }
    }

    /// The wire object, keys in the TS order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("protocolVersion", u32::from(PROTOCOL_VERSION).into());
        out.insert("chatId", self.chat_id.as_str().into());
        out.insert("runId", self.run.as_ref().map_or(Value::Null, |(id, _)| id.as_str().into()));
        out.insert("state", self.run.as_ref().map_or(Value::Null, |(_, state)| state.as_str().into()));
        out.insert("approvals", Value::Array(self.approvals.clone()));
        out.insert("questions", Value::Array(self.questions.clone()));
        Value::Object(out)
    }
}

/// `AidenRemoteSeamlessSyncFixture`.
#[derive(Debug, Clone, PartialEq)]
pub struct SeamlessSyncFixture {
    /// `inboxEvents`, `ready` first.
    pub inbox_events: Vec<InboxHintEvent>,
    /// `currentRunPrompt.waiting`.
    pub waiting: CurrentRunPromptProjection,
    /// `currentRunPrompt.idle`.
    pub idle: CurrentRunPromptProjection,
}

impl SeamlessSyncFixture {
    /// The fixture section.
    pub fn to_value(&self) -> Value {
        let mut prompt = Object::new();
        prompt.insert("waiting", self.waiting.to_value());
        prompt.insert("idle", self.idle.to_value());
        let mut out = Object::new();
        let capabilities = INBOX_EVENTS_CAPABILITIES.iter().chain(&RUN_PROMPT_SNAPSHOT_CAPABILITIES);
        out.insert("capabilities", Value::Array(capabilities.map(|capability| (*capability).into()).collect()));
        out.insert("inboxEvents", Value::Array(self.inbox_events.iter().map(InboxHintEvent::to_value).collect()));
        out.insert("currentRunPrompt", Value::Object(prompt));
        Value::Object(out)
    }
}

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match record.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} contains unsupported field {key}.")),
        None => Ok(()),
    }
}

fn is_protocol_version(record: &Object) -> bool {
    record.get("protocolVersion").and_then(Value::as_f64) == Some(f64::from(PROTOCOL_VERSION))
}

/// `parseAidenRemoteInboxHintEvent`.
pub fn parse_inbox_hint_event(value: &Value) -> Result<InboxHintEvent, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Inbox hint event must be an object.");
    };
    if !is_protocol_version(record) {
        return fail("Inbox hint event protocolVersion is invalid.");
    }
    match record.get("type").and_then(Value::as_str) {
        Some("ready") => {
            exact_keys(record, &["protocolVersion", "type"], "Inbox hint ready event")?;
            Ok(InboxHintEvent::Ready)
        }
        Some("hint") => {
            exact_keys(record, &["protocolVersion", "type", "domains"], "Inbox hint event")?;
            let entries = record
                .get("domains")
                .and_then(Value::as_array)
                .filter(|entries| (1..=INBOX_HINT_DOMAINS.len()).contains(&entries.len()))
                .ok_or_else(|| ProtoError::new("Inbox hint event domains must be a non-empty bounded list."))?;
            let mut domains: Vec<InboxHintDomain> = Vec::with_capacity(entries.len());
            for entry in entries {
                let domain = entry
                    .as_str()
                    .and_then(InboxHintDomain::parse)
                    .ok_or_else(|| ProtoError::new("Inbox hint domain is invalid."))?;
                if domains.contains(&domain) {
                    return fail(format!("Inbox hint domain \"{}\" is duplicated.", domain.as_str()));
                }
                domains.push(domain);
            }
            Ok(InboxHintEvent::Hint(domains))
        }
        _ => fail("Inbox hint event type is invalid."),
    }
}

fn prompt_list(record: &Object, key: &str) -> Result<Vec<Value>, ProtoError> {
    match record.get(key).and_then(Value::as_array) {
        Some(items) if items.iter().all(|item| item.as_object().is_some()) => Ok(items.clone()),
        _ => fail(format!("Current run prompt {key} must be a list of objects.")),
    }
}

/// `parseAidenRemoteCurrentRunPromptProjection`.
pub fn parse_current_run_prompt_projection(value: &Value) -> Result<CurrentRunPromptProjection, ProtoError> {
    const LABEL: &str = "Current run prompt snapshot";
    let Some(record) = value.as_object() else {
        return fail(format!("{LABEL} must be an object."));
    };
    exact_keys(record, &["protocolVersion", "chatId", "runId", "state", "approvals", "questions"], LABEL)?;
    if !is_protocol_version(record) {
        return fail(format!("{LABEL} protocolVersion is invalid."));
    }
    let chat_id =
        bounded_js_text(record.get("chatId"), "Current run prompt chatId", MAX_IDENTIFIER_LENGTH, false)?.to_owned();
    let run_id = match record.get("runId") {
        Some(Value::Null) => None,
        value => Some(bounded_js_text(value, "Current run prompt runId", MAX_IDENTIFIER_LENGTH, false)?.to_owned()),
    };
    let state = match record.get("state") {
        Some(Value::Null) => None,
        value => match value.and_then(Value::as_str) {
            Some(state) if RUN_STATES.contains(&state) => Some(state.to_owned()),
            _ => return fail("Current run prompt state is invalid."),
        },
    };
    let run = match (run_id, state) {
        (Some(run_id), Some(state)) => Some((run_id, state)),
        (None, None) => None,
        _ => return fail("Current run prompt runId and state must both be null or both be present."),
    };
    let approvals = prompt_list(record, "approvals")?;
    let questions = prompt_list(record, "questions")?;
    if run.is_none() && !(approvals.is_empty() && questions.is_empty()) {
        return fail("Current run prompt without an active run must carry no prompts.");
    }
    assert_json_value(value, LABEL)?;
    Ok(CurrentRunPromptProjection { chat_id, run, approvals, questions })
}

/// `parseAidenRemoteSeamlessSyncFixture`: revision 74's `seamlessSync` section.
pub fn parse_seamless_sync_fixture(value: &Value) -> Result<SeamlessSyncFixture, ProtoError> {
    let section = fixture_record(
        Some(value),
        "Seamless sync fixture",
        &["capabilities", "inboxEvents", "currentRunPrompt"],
        &[],
    )?;
    let named = section.get("capabilities").and_then(Value::as_array).is_some_and(|tokens| {
        let expected = INBOX_EVENTS_CAPABILITIES.iter().chain(&RUN_PROMPT_SNAPSHOT_CAPABILITIES);
        tokens.iter().map(Value::as_str).eq(expected.map(|token| Some(*token)))
    });
    if !named {
        return fail("Seamless sync fixture must name inbox:events and runs:prompt-snapshot.");
    }
    let events = section
        .get("inboxEvents")
        .and_then(Value::as_array)
        .filter(|events| events.len() >= 2)
        .ok_or_else(|| ProtoError::new("Seamless sync fixture inboxEvents must include ready and hint events."))?;
    let inbox_events = events.iter().map(parse_inbox_hint_event).collect::<Result<Vec<_>, _>>()?;
    if inbox_events.first() != Some(&InboxHintEvent::Ready) {
        return fail("Seamless sync fixture inboxEvents must start with a ready event.");
    }
    if !inbox_events.iter().any(|event| matches!(event, InboxHintEvent::Hint(_))) {
        return fail("Seamless sync fixture inboxEvents must include a hint event.");
    }
    let prompt = fixture_record(
        section.get("currentRunPrompt"),
        "Seamless sync currentRunPrompt fixture",
        &["waiting", "idle"],
        &[],
    )?;
    let waiting = parse_current_run_prompt_projection(prompt.get("waiting").unwrap_or(&Value::Null))?;
    if waiting.run.is_none() || (waiting.approvals.is_empty() && waiting.questions.is_empty()) {
        return fail("Seamless sync waiting prompt fixture must carry an active run and pending prompt.");
    }
    let idle = parse_current_run_prompt_projection(prompt.get("idle").unwrap_or(&Value::Null))?;
    // The parser already refuses prompts without a run, so only the run needs checking.
    if idle.run.is_some() {
        return fail("Seamless sync idle prompt fixture must carry null runId/state and empty prompt lists.");
    }
    Ok(SeamlessSyncFixture { inbox_events, waiting, idle })
}
