//! Bot Remote API wire contract parsers and constants (`main/services/aiden-remote-protocol.ts`).
//!
//! Covers Bot summaries, lists, details, CRUD requests, capability catalogs, access views,
//! conversations, avatars, presets, shared images, spending summaries, host-feed Bot previews,
//! strict session entries/events/notifications, and revision 61 Bot UX entries.

pub mod fixture;
pub mod session;
pub mod ux;

use std::collections::HashSet;

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};
use crate::text::bounded_js_text;
use crate::time::{compare_rfc3339, parse_rfc3339};

// ---------------------------------------------------------------------------
// Contract revisions and limits

/// `AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION`.
pub const BOT_HANDOFFS_CONTRACT_REVISION: u32 = 37;
/// `AIDEN_REMOTE_BOT_HANDOFF_NOTE_CONTRACT_REVISION`.
pub const BOT_HANDOFF_NOTE_CONTRACT_REVISION: u32 = 40;
/// `AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION`.
pub const BOT_ISSUES_CONTRACT_REVISION: u32 = 42;
/// `AIDEN_REMOTE_BOT_HANDOFF_ON_MAC_CONTRACT_REVISION`.
pub const BOT_HANDOFF_ON_MAC_CONTRACT_REVISION: u32 = 43;
/// `AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION`.
pub const BOT_IMAGES_CONTRACT_REVISION: u32 = 45;
/// `AIDEN_REMOTE_BOT_MESSAGING_CONTRACT_REVISION`.
pub const BOT_MESSAGING_CONTRACT_REVISION: u32 = 54;
/// `AIDEN_REMOTE_BOT_ACCESS_REQUESTS_CONTRACT_REVISION`.
pub const BOT_ACCESS_REQUESTS_CONTRACT_REVISION: u32 = 55;
/// `AIDEN_REMOTE_BOT_PLANS_CONTRACT_REVISION`.
pub const BOT_PLANS_CONTRACT_REVISION: u32 = 56;
/// `AIDEN_REMOTE_BOT_ALLOWED_CONTRACT_REVISION`.
pub const BOT_ALLOWED_CONTRACT_REVISION: u32 = 57;
/// `AIDEN_REMOTE_BOT_WATCHES_CONTRACT_REVISION`.
pub const BOT_WATCHES_CONTRACT_REVISION: u32 = 59;
/// `AIDEN_REMOTE_BOT_OPEN_WORK_CONTRACT_REVISION`.
pub const BOT_OPEN_WORK_CONTRACT_REVISION: u32 = 59;
/// `AIDEN_REMOTE_BOT_ROUTINE_MODELS_CONTRACT_REVISION`.
pub const BOT_ROUTINE_MODELS_CONTRACT_REVISION: u32 = 59;
/// `AIDEN_REMOTE_BOT_PEERS_CONTRACT_REVISION`.
pub const BOT_PEERS_CONTRACT_REVISION: u32 = 59;
/// `AIDEN_REMOTE_BOT_UX_CONTRACT_REVISION`.
pub const BOT_UX_CONTRACT_REVISION: u32 = 61;
/// `AIDEN_REMOTE_BOT_FEED_PREVIEW_CONTRACT_REVISION`.
pub const BOT_FEED_PREVIEW_CONTRACT_REVISION: u32 = 66;
/// `AIDEN_REMOTE_BOT_SESSION_PAGES_CONTRACT_REVISION`.
pub const BOT_SESSION_PAGES_CONTRACT_REVISION: u32 = 67;
/// `AIDEN_REMOTE_BOT_NEEDS_YOU_CONTRACT_REVISION`.
pub const BOT_NEEDS_YOU_CONTRACT_REVISION: u32 = 68;
/// `AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION`.
pub const SPENDING_LIMITS_CONTRACT_REVISION: u32 = 47;
/// `AIDEN_REMOTE_BOT_ATTACHMENTS_CONTRACT_REVISION`.
pub const BOT_ATTACHMENTS_CONTRACT_REVISION: u32 = 33;
/// `AIDEN_REMOTE_BOT_ACTIVITY_CONTRACT_REVISION`.
pub const BOT_ACTIVITY_CONTRACT_REVISION: u32 = 30;
/// `AIDEN_REMOTE_MOBILE_SIMULATORS_CONTRACT_REVISION`.
pub const MOBILE_SIMULATORS_CONTRACT_REVISION: u32 = 26;
/// `AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION`.
pub const VOICE_INPUT_CONTRACT_REVISION: u32 = 60;
/// `AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION`.
pub const LIVE_VOICE_CONTRACT_REVISION: u32 = 72;

/// `AIDEN_REMOTE_BOT_MAX_COUNT`.
pub const BOT_MAX_COUNT: usize = 256;
/// `AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS`.
pub const BOT_MAX_CATALOG_MODELS: usize = 512;
/// `AIDEN_REMOTE_BOT_MAX_CONVERSATIONS`.
pub const BOT_MAX_CONVERSATIONS: usize = 50;
/// `AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES`.
pub const BOT_SESSION_MAX_ENTRIES: usize = 200;
/// `AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS`.
pub const BOT_SESSION_MAX_TEXT_CHARS: usize = 100_000;
/// `AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS`.
pub const BOT_MESSAGE_MAX_CHARS: usize = 32_000;
/// `AIDEN_REMOTE_BOT_ROUTINES_MAX`.
pub const BOT_ROUTINES_MAX: usize = 64;
/// `AIDEN_REMOTE_BOT_PRESETS_MAX`.
pub const BOT_PRESETS_MAX: usize = 8;
/// `AIDEN_REMOTE_BOT_QUEUED_MAX`.
pub const BOT_QUEUED_MAX: usize = 20;
/// `AIDEN_REMOTE_BOT_ISSUE_MAX`.
pub const BOT_ISSUE_MAX: usize = BOT_ISSUE_OPEN_PER_BOT + BOT_ISSUE_RETAINED_RESOLVED;
/// `BOT_ISSUE_LIMITS.openPerBot` (`renderer/shared/bot-issues.ts`).
pub const BOT_ISSUE_OPEN_PER_BOT: usize = 8;
/// `BOT_ISSUE_LIMITS.retainedResolved`.
pub const BOT_ISSUE_RETAINED_RESOLVED: usize = 50;
/// `BOT_ISSUE_LIMITS.titleChars`.
pub const BOT_ISSUE_TITLE_MAX_CHARS: usize = 80;
/// `BOT_ISSUE_LIMITS.bodyChars`.
pub const BOT_ISSUE_BODY_MAX_CHARS: usize = 280;
/// `AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE`.
pub const BOT_ALLOWED_PAGE_SIZE: usize = 50;
/// `AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES`.
pub const BOT_SHARED_IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// `AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS`.
pub const BOT_SHARED_IMAGE_NAME_MAX_CHARS: usize = 255;
/// `AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX`.
pub const BOT_ROUTINE_NOTIFICATIONS_MAX: usize = 100;
/// `AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS`.
pub const BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS: usize = 160;
/// `AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES`.
pub const BOT_MEMORY_STORE_MAX_ENTRIES: usize = 64;
/// `AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS`.
pub const BOT_MEMORY_ENTRY_MAX_CHARS: usize = 500;
/// `AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS`.
pub const BOT_MEMORY_TEXT_MAX_CHARS: usize = 500;
/// `AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS`.
pub const BOT_ACTIVITY_APP_MAX_CHARS: usize = 40;
/// `AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX`.
pub const HOST_FEED_BOT_PREVIEW_MAX: usize = 140;
/// `AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES`.
pub const BOT_MAX_AVATAR_BYTES: usize = 4 * 1_048_576;
/// `AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS`.
pub const BOT_MAX_AVATAR_BASE64_CHARACTERS: usize = 5_592_408;
/// `AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS`.
pub const BOT_MESSAGE_MAX_ATTACHMENTS: usize = 10;
/// `BOT_HANDOFF_ACTION_MAX_CHARS`.
pub const BOT_HANDOFF_ACTION_MAX_CHARS: usize = 160;
/// `BOT_HANDOFF_WHY_MAX_CHARS`.
pub const BOT_HANDOFF_WHY_MAX_CHARS: usize = 400;
/// `BOT_HANDOFF_URL_MAX_CHARS`.
pub const BOT_HANDOFF_URL_MAX_CHARS: usize = 2_048;
/// `BOT_HANDOFF_NOTE_MAX_CHARS`.
pub const BOT_HANDOFF_NOTE_MAX_CHARS: usize = 4_000;
/// `BOT_STARTER_INSTRUCTIONS` (`renderer/shared/bot-presets.ts`).
pub const BOT_STARTER_INSTRUCTIONS: &str = "You don't have a job yet.\nAsk me what I'd like you to help with.\nOnce I tell you, write yourself a short description and first instructions with update_bot, then get started.";
/// `BOT_TEMPLATE_STALE_MESSAGE` (`renderer/shared/bot-presets.ts`).
pub const BOT_TEMPLATE_STALE_MESSAGE: &str = "This template changed. Close it and open it again.";

/// `AIDEN_REMOTE_BOT_HEALTH_STATES`.
pub const BOT_HEALTH_STATES: [&str; 3] = ["ready", "degraded", "unavailable"];

/// `AIDEN_REMOTE_BOT_SESSION_STATES`.
pub const BOT_SESSION_STATES: [&str; 6] = ["idle", "running", "interrupted", "needs_model", "unavailable", "paused"];

/// `AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS`.
pub const BOT_SESSION_BLOCKED_REASONS: [&str; 2] = ["access_changed", "bot_missing"];

/// `AIDEN_REMOTE_BOT_LAST_TURN_ENDS`.
pub const BOT_LAST_TURN_ENDS: [&str; 2] = ["failed", "stopped"];

/// `AIDEN_REMOTE_BOT_AVATAR_SHAPES`.
pub const BOT_AVATAR_SHAPES: [&str; 8] = ["wisp", "orb", "drop", "hex", "cloud", "peak", "squircle", "capsule"];

/// `AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES`.
pub const BOT_AVATAR_COLORS: [&str; 12] =
    ["lilac", "sky", "mint", "sun", "periwinkle", "coral", "peach", "aqua", "rose", "lime", "plum", "graphite"];

/// `BOT_CHAT_ACTIVITY_LEVELS`.
pub const BOT_CHAT_ACTIVITY_LEVELS: [&str; 3] = ["quiet", "summary", "detailed"];

/// `BOT_CHAT_ACTIVITY_WORDINGS`.
pub const BOT_CHAT_ACTIVITY_WORDINGS: [&str; 2] = ["follows", "thinking"];

/// `AIDEN_REMOTE_BOT_WHEN_BUSY_MODES`.
pub const BOT_WHEN_BUSY_MODES: [&str; 2] = ["steer", "queue"];

/// `AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES`.
pub const BOT_QUEUED_WITHDRAW_OUTCOMES: [&str; 3] = ["withdrawn", "started", "gone"];

/// `AIDEN_REMOTE_BOT_HANDOFF_KINDS`.
pub const BOT_HANDOFF_KINDS: [&str; 2] = ["action", "sign_in"];

/// `AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES`.
pub const BOT_HANDOFF_OUTCOMES: [&str; 2] = ["done", "skipped"];

/// `AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES`.
pub const BOT_SHARED_IMAGE_MIME_TYPES: [&str; 2] = ["image/png", "image/jpeg"];

/// `AIDEN_REMOTE_BOT_ISSUE_KINDS`.
pub const BOT_ISSUE_KINDS: [&str; 5] =
    ["preflight_failed", "routine_failed", "routine_paused", "run_stalled", "access_needed"];

/// `AIDEN_REMOTE_BOT_ROUTINE_RESULTS`.
pub const BOT_ROUTINE_RESULTS: [&str; 5] = ["success", "error", "silent", "blocked", "skipped"];

/// `AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES`.
pub const BOT_ROUTINE_PROPOSAL_STATUSES: [&str; 3] = ["pending", "accepted", "dismissed"];

/// `AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS`.
pub const BOT_ROUTINE_NOTIFICATION_KINDS: [&str; 4] = ["routine", "issue", "peer", "message"];

/// `AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES`.
pub const BOT_SESSION_EVENT_TYPES: [&str; 13] = [
    "snapshot",
    "partial",
    "entry",
    "state",
    "question",
    "approval",
    "activity",
    "queued",
    "plan",
    "access_request",
    "handoff",
    "issues",
    "closed",
];

/// Shared Bot activity phase table (`BOT_ACTIVITY_PHASES` in `renderer/shared/bot-activity.ts`).
pub const BOT_ACTIVITY_PHASES: [(&str, &str, &str); 19] = [
    ("preparing", "Getting ready", "bounce"),
    ("thinking", "Thinking", "tri-step"),
    ("reading", "Reading", "scan-grid"),
    ("photo", "Looking at your photo", "scan-grid"),
    ("searching", "Searching the web", "scan-grid"),
    ("command", "Running a command", "quad-shuffle"),
    ("editing", "Editing files", "quad-shuffle"),
    ("app", "Using an app", "quad-shuffle"),
    ("helper", "Asking a helper", "quad-shuffle"),
    ("computer", "Using your Mac", "quad-shuffle"),
    ("remembering", "Remembering", "compose"),
    ("routine", "Setting up a routine", "tri-step"),
    ("working", "Working", "quad-shuffle"),
    ("writing", "Writing", "compose"),
    ("waiting", "Waiting for you", "glance"),
    ("tidying", "Tidying up its notes", "bounce"),
    ("stopping", "Stopping", "bounce"),
    ("resuming", "Picking up where it left off", "bounce"),
    ("reconnecting", "Reconnecting to your computer", "bounce"),
];

/// Phases preserved even when `wording == "thinking"`.
pub const BOT_ACTIVITY_THINKING_KEEPS: [&str; 3] = ["waiting", "stopping", "reconnecting"];

/// Display projection of a Bot activity phase (`botActivityDisplay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotActivityDisplay {
    /// Resolved phase id.
    pub phase: &'static str,
    /// Human-readable word.
    pub word: String,
    /// Animation mark name.
    pub mark: &'static str,
}

/// Computes `botActivityDisplay(phase, wording, app)`.
#[must_use]
pub fn bot_activity_display(phase: &str, wording: &str, app: Option<&str>) -> BotActivityDisplay {
    let resolved =
        if wording == "thinking" && !BOT_ACTIVITY_THINKING_KEEPS.contains(&phase) { "thinking" } else { phase };
    let (id, default_word, mark) = BOT_ACTIVITY_PHASES.iter().copied().find(|(k, _, _)| *k == resolved).unwrap_or((
        "working",
        "Working",
        "quad-shuffle",
    ));
    let word = if id == "app" {
        match app.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => format!("Using {name}"),
            None => default_word.to_owned(),
        }
    } else {
        default_word.to_owned()
    };
    BotActivityDisplay { phase: id, word, mark }
}

/// Computes `botElapsedLabel(startedAt, now)`.
#[must_use]
pub fn bot_elapsed_label(started_at: i64, now: i64) -> Option<String> {
    if now < started_at {
        return None;
    }
    let seconds = (now - started_at) / 1_000;
    if seconds < 20 {
        return None;
    }
    if seconds < 60 {
        return Some(format!("{seconds}s"));
    }
    let minutes = seconds / 60;
    let rem_s = seconds % 60;
    if minutes < 60 {
        return if rem_s == 0 { Some(format!("{minutes}m")) } else { Some(format!("{minutes}m {rem_s}s")) };
    }
    let hours = minutes / 60;
    let rem_m = minutes % 60;
    if rem_m == 0 { Some(format!("{hours}h")) } else { Some(format!("{hours}h {rem_m}m")) }
}

/// `BOT_AVATAR_FACE_HEX`.
pub const BOT_AVATAR_FACE_HEX: &str = "#292735";

/// Shared Bot avatar palette (`BOT_AVATAR_COLOR_HEX` in `renderer/shared/bot-avatar-palette.ts`).
pub const BOT_AVATAR_COLOR_HEX: [(&str, &str); 12] = [
    ("lilac", "#C6A9FF"),
    ("sky", "#83D8FF"),
    ("mint", "#88E8B1"),
    ("sun", "#FFDA7B"),
    ("periwinkle", "#B2BCFF"),
    ("coral", "#FF9F9B"),
    ("peach", "#FFC294"),
    ("aqua", "#78E8DF"),
    ("rose", "#FFA3C7"),
    ("lime", "#C6EC7E"),
    ("plum", "#DDA8F2"),
    ("graphite", "#C5C5CE"),
];

// ---------------------------------------------------------------------------
// Shared strict parsing helpers

pub(crate) fn has_own(obj: &Object, key: &str) -> bool {
    obj.get(key).is_some()
}

pub(crate) fn assert_exact_keys(obj: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    Ok(())
}

pub(crate) fn bounded_text(
    value: Option<&Value>,
    label: &str,
    max: usize,
    allow_empty: bool,
) -> Result<String, ProtoError> {
    bounded_js_text(value, label, max, allow_empty).map(str::to_owned)
}

pub(crate) fn enum_member<'a>(value: Option<&'a Value>, allowed: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(s) if allowed.contains(&s) => Ok(s),
        _ => fail(format!("{label} is invalid.")),
    }
}

/// `requiredBooleanValue`.
pub(crate) fn required_bool(value: Option<&Value>, label: &str) -> Result<bool, ProtoError> {
    match value.and_then(Value::as_bool) {
        Some(b) => Ok(b),
        None => fail(format!("{label} must be boolean.")),
    }
}

/// `boundedIntegerValue`.
pub(crate) fn bounded_int(value: Option<&Value>, label: &str, min: i64, max: i64) -> Result<i64, ProtoError> {
    match aiden_shared::js::safe_integer(value) {
        Some(n) if n >= min as f64 && n <= max as f64 => Ok(n as i64),
        _ => fail(format!("{label} must be an integer from {min} through {max}.")),
    }
}

/// `dateTimeValue`.
pub(crate) fn date_time_value(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let raw = bounded_text(value, label, 80, false)?;
    parse_rfc3339(&raw, label)?;
    Ok(raw)
}

/// `AIDEN_REMOTE_BOT_ID` (`/^[A-Za-z0-9._:-]+$/u`); every caller bounds the length.
pub(crate) fn is_bot_id(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `boundedBotId`.
pub(crate) fn bounded_bot_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let id = bounded_text(value, label, 160, false)?;
    if !is_bot_id(&id) {
        return fail(format!("{label} must use the canonical Bot identifier grammar."));
    }
    Ok(id)
}

/// `boundedRevision`.
pub(crate) fn bounded_revision(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    bounded_text(value, label, 128, false)
}

/// `boundedOpaqueSelectionId`.
pub(crate) fn bounded_selection_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let id = bounded_text(value, label, 128, false)?;
    if !is_bot_id(&id) {
        return fail(format!("{label} must be a path-safe opaque identifier."));
    }
    Ok(id)
}

/// `withoutBotHandoffControls`: drops `CARD_CONTROL_CHARACTERS` and turns the Unicode line and
/// paragraph separators into plain newlines. Tabs and line breaks stay, as do the zero-width
/// joiners emoji and Persian need.
#[must_use]
pub fn without_bot_handoff_controls(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c as u32 {
            0x00..=0x08
            | 0x0E..=0x1F
            | 0x7F..=0x9F
            | 0xAD
            | 0x061C
            | 0x180E
            | 0x200B
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB => None,
            0x2028 | 0x2029 => Some('\n'),
            _ => Some(c),
        })
        .collect()
}

/// `normalizeBotHandoffAction`: collapses whitespace and drops trailing full stops.
#[must_use]
pub fn normalize_bot_handoff_action(text: &str) -> String {
    let clean = without_bot_handoff_controls(text);
    let collapsed =
        clean.split(aiden_shared::js::is_js_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    collapsed.trim_end_matches(['.', '\u{3002}']).trim_end().to_owned()
}

/// `isBotHandoffOpenUrl`: an absolute `https:` URL with a host, no user name or password, no
/// surrounding whitespace, at most 2,048 UTF-16 units. Parsed by the WHATWG parser, as TS does.
#[must_use]
pub fn is_bot_handoff_open_url(raw: &str) -> bool {
    if raw.is_empty() || crate::text::utf16_len(raw) > BOT_HANDOFF_URL_MAX_CHARS || aiden_shared::js::trim(raw) != raw {
        return false;
    }
    url::Url::parse(raw).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed.host_str().is_some_and(|host| !host.is_empty())
            && parsed.username().is_empty()
            && parsed.password().is_none_or(str::is_empty)
    })
}

// ---------------------------------------------------------------------------
// Private Bot wire key fence

/// `isPrivateBotWireKey`.
#[must_use]
pub fn is_private_bot_wire_key(key: &str) -> bool {
    crate::private_fields::is_private_bot_wire_key(key)
}

/// `AIDEN_REMOTE_PRIVATE_BOT_FIXTURE_ROOTS`.
const PRIVATE_BOT_FIXTURE_ROOTS: &[&str] = &[
    "chat",
    "botSummary",
    "botList",
    "botDetail",
    "botAvatar",
    "botCreate",
    "botIdentity",
    "botConversation",
    "botConversations",
    "botConversationQuery",
    "botChatCreate",
    "botCapabilityCatalog",
    "botPolicy",
    "botPolicyUpdate",
    "botSession",
    "botSessionNeedsModel",
    "botSessionEvents",
    "botSessionSend",
    "botPresets",
    "botPresetCreate",
    "botMemory",
    "botMemoryEdit",
    "botRoutineProposalRespond",
    "botRoutineNotifications",
    "botAvatarUpload",
    "botAvatarMetadata",
    "taskProgress",
    "agentRoster",
    "deviceCapabilitiesUpdate",
    "chatProgressEvents",
    "botHandoffs",
    "botAccessRequests",
    "botPlans",
    "botAllowed",
    "botIssues",
];

/// `isAllowedBotIdentityField`.
fn is_allowed_bot_identity_field(root: &str, path: &[String]) -> bool {
    let Some(key) = path.last().map(String::as_str) else {
        return false;
    };
    if root == "botIssues" {
        // Contract revision 42: the act route's receipt is `{ result: "done" | "not_open" }`;
        // that word is a receipt, not a tool result.
        let joined = path.join(".");
        return key == "result" && (path.len() == 1 || joined == "act.response.result" || joined == "notOpen.result");
    }
    // `openingGreeting` was retired in revision 27 and is never on the wire.
    if key != "instructions" {
        return false;
    }
    match root {
        "botDetail" => path.len() == 1,
        "botHandoffs" => path.len() == 2 && path[0] == "pausedDetail",
        "botCreate" | "botIdentity" => path.len() == 2 && (path[0] == "request" || path[0] == "response"),
        _ => false,
    }
}

/// `isAllowedBotQuestionHeader`: a waiting question's `header` is the card's short label, not an
/// HTTP header. Only that path inside a Bot session may carry the name.
fn is_allowed_bot_question_header(root: &str, path: &[String]) -> bool {
    matches!(root, "botSession" | "botSessionNeedsModel" | "botSessionEvents")
        && path.len() >= 4
        && path[path.len() - 4..] == ["question", "questions", "[]", "header"]
}

/// `assertNoPrivateBotWireFields`: no private Bot wire key appears in any Bot root of a fixture.
pub fn assert_no_private_bot_wire_fields(value: &Value) -> Result<(), ProtoError> {
    let Some(obj) = value.as_object() else {
        return Ok(());
    };
    for (root, child) in obj {
        if !PRIVATE_BOT_FIXTURE_ROOTS.contains(&root.as_str()) {
            continue;
        }
        crate::private_fields::walk_value(child, &mut Vec::new(), &mut |key, path| {
            if is_private_bot_wire_key(key)
                && !is_allowed_bot_identity_field(root, path)
                && !is_allowed_bot_question_header(root, path)
            {
                return fail(format!("Forbidden private Bot wire key {key} at {root}.{}.", path.join(".")));
            }
            Ok(())
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Avatar parsers

/// `parseBotSemanticAvatar`: `{ version: 1, shape, color }`. `eyes` and `detail` are retired
/// (contract revision 25): accepted from older senders and ignored.
pub fn parse_bot_semantic_avatar(value: &Value, exact: bool) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot semantic avatar is invalid.");
    };
    if exact {
        assert_exact_keys(obj, &["version", "shape", "color", "eyes", "detail"], "Bot semantic avatar")?;
    }
    for retired in ["eyes", "detail"] {
        if has_own(obj, retired) {
            bounded_text(obj.get(retired), &format!("Bot avatar {retired}"), 32, false)?;
        }
    }
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return fail("Bot semantic avatar version must be 1.");
    }
    let shape = enum_member(obj.get("shape"), &BOT_AVATAR_SHAPES, "Bot avatar shape")?;
    let color = enum_member(obj.get("color"), &BOT_AVATAR_COLORS, "Bot avatar color")?;
    Ok(aiden_json::json!({ "version": 1, "shape": shape, "color": color }))
}

/// Parses a Bot avatar view (`{ semantic, asset? }`).
pub fn parse_bot_avatar_view(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot avatar view must be an object.");
    };
    let semantic = parse_bot_semantic_avatar(
        obj.get("semantic").ok_or_else(|| ProtoError::new("Bot avatar semantic is required."))?,
        false,
    )?;
    let mut out = Object::new();
    out.insert("semantic", semantic);
    if let Some(asset) = obj.get("asset") {
        out.insert("asset", parse_bot_avatar_metadata(asset)?);
    }
    Ok(Value::Object(out))
}

/// `parseBotAvatarAsset`: the canonical 512 × 512 PNG's metadata.
pub fn parse_bot_avatar_metadata(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot avatar asset metadata must be an object.");
    };
    let side = |key: &str| obj.get(key).and_then(Value::as_f64) == Some(512.0);
    if !side("width") || !side("height") {
        return fail("Canonical Bot avatars must be 512 × 512 pixels.");
    }
    let asset_revision = bounded_revision(obj.get("assetRevision"), "Bot avatar asset revision")?;
    if !is_bot_id(&asset_revision) {
        return fail("Bot avatar asset revision has invalid characters.");
    }
    let mime = enum_member(obj.get("mimeType"), &["image/png"], "Bot avatar MIME type")?;
    let byte_size = bounded_int(obj.get("byteSize"), "Bot avatar byte size", 1, BOT_MAX_AVATAR_BYTES as i64)?;
    Ok(aiden_json::json!({
        "assetRevision": asset_revision,
        "mimeType": mime,
        "width": 512,
        "height": 512,
        "byteSize": byte_size as f64,
    }))
}

/// `parseAidenRemoteBotAvatarUploadRequest`, with the decoded bytes.
pub fn parse_bot_avatar_upload_request(value: &Value) -> Result<(String, Vec<u8>), ProtoError> {
    use base64::Engine as _;
    let Some(obj) = value.as_object() else {
        return fail("Bot avatar upload request must be an object.");
    };
    assert_exact_keys(obj, &["mimeType", "data"], "Bot avatar upload request")?;
    let mime = enum_member(obj.get("mimeType"), &["image/png", "image/jpeg"], "Bot avatar upload MIME type")?;
    let data = bounded_text(obj.get("data"), "Bot avatar upload data", BOT_MAX_AVATAR_BASE64_CHARACTERS, false)?;
    let body = data.trim_end_matches('=');
    if data.len() < 4
        || !data.len().is_multiple_of(4)
        || data.len() - body.len() > 2
        || !body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return fail("Bot avatar upload data must be canonical base64.");
    }
    // The standard engine is canonical: it refuses wrong padding and non-zero trailing bits, which
    // is TS's `decoded.toString("base64") !== data`.
    match base64::engine::general_purpose::STANDARD.decode(&data) {
        Ok(decoded) if decoded.len() <= BOT_MAX_AVATAR_BYTES => Ok((mime.to_owned(), decoded)),
        _ => fail("Bot avatar upload data exceeds the decoded limit or is noncanonical."),
    }
}

// ---------------------------------------------------------------------------
// Bot summary, list, detail, create, identity, access, catalog, conversations

fn assert_bot_paused_agrees(session_state: Option<&str>, paused: bool, label: &str) -> Result<(), ProtoError> {
    if let Some(state) = session_state
        && (state == "paused") != paused
    {
        return fail(format!("{label} paused must agree with its sessionState."));
    }
    Ok(())
}

fn parse_bot_summary_base(value: &Value) -> Result<Object, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot summary must be an object.");
    };
    let health = enum_member(obj.get("health"), &BOT_HEALTH_STATES, "Bot health")?;
    let created_at = date_time_value(obj.get("createdAt"), "Bot createdAt")?;
    let updated_at = date_time_value(obj.get("updatedAt"), "Bot updatedAt")?;
    if compare_rfc3339(&updated_at, "Bot updatedAt", &created_at, "Bot createdAt")? == std::cmp::Ordering::Less {
        return fail("Bot updatedAt must not precede createdAt.");
    }
    if has_own(obj, "archivedAt") {
        return fail("Bot summaries no longer carry archivedAt.");
    }
    let id = bounded_bot_id(obj.get("id"), "Bot id")?;
    let name = bounded_text(obj.get("name"), "Bot name", 80, false)?;
    let purpose = bounded_text(obj.get("purpose"), "Bot purpose", 280, true)?;
    let avatar = parse_bot_avatar_view(obj.get("avatar").ok_or_else(|| ProtoError::new("Bot avatar is required."))?)?;
    let revision = bounded_revision(obj.get("revision"), "Bot revision")?;

    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("name", name.into());
    out.insert("purpose", purpose.into());
    out.insert("avatar", avatar);
    out.insert("health", health.into());
    out.insert("createdAt", created_at.into());
    out.insert("updatedAt", updated_at.into());
    out.insert("revision", revision.into());
    if has_own(obj, "sessionState") {
        let ss = enum_member(obj.get("sessionState"), &BOT_SESSION_STATES, "Bot sessionState")?;
        out.insert("sessionState", ss.into());
    }
    Ok(out)
}

/// `parseAidenRemoteBotSummary`.
pub fn parse_bot_summary(value: &Value) -> Result<Value, ProtoError> {
    let mut out = parse_bot_summary_base(value)?;
    let obj = value.as_object().ok_or_else(|| ProtoError::new("Value must be an object."))?;
    if has_own(obj, "issueCount") {
        let count = bounded_int(obj.get("issueCount"), "Bot issueCount", 0, BOT_ISSUE_OPEN_PER_BOT as i64)?;
        out.insert("issueCount", Value::from(count as f64));
    }
    if has_own(obj, "needsYou") {
        if obj.get("needsYou").and_then(Value::as_bool) != Some(true) {
            return fail("Bot summary needsYou must be true when present.");
        }
        out.insert("needsYou", true.into());
    }
    if has_own(obj, "lastActiveAt") {
        let at = date_time_value(obj.get("lastActiveAt"), "Bot summary lastActiveAt")?;
        out.insert("lastActiveAt", at.into());
    }
    if has_own(obj, "lastTurnEnd") {
        let end = enum_member(obj.get("lastTurnEnd"), &BOT_LAST_TURN_ENDS, "Bot summary lastTurnEnd")?;
        out.insert("lastTurnEnd", end.into());
    }
    let session_state = out.get("sessionState").and_then(Value::as_str);
    if !has_own(obj, "paused") {
        assert_bot_paused_agrees(session_state, false, "Bot summary")?;
    } else {
        if obj.get("paused").and_then(Value::as_bool) != Some(true) {
            return fail("Bot summary paused must be true when present.");
        }
        assert_bot_paused_agrees(session_state, true, "Bot summary")?;
        out.insert("paused", true.into());
    }
    Ok(Value::Object(out))
}

/// `/[\p{Cc}\p{Cf}\u2028\u2029]/u`.
fn is_preview_control(c: char) -> bool {
    static FORMAT: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^[\p{Cc}\p{Cf}\x{2028}\x{2029}]$").ok());
    c.is_control() || FORMAT.as_ref().is_none_or(|format| format.is_match(c.encode_utf8(&mut [0; 4])))
}

/// `parseAidenRemoteHostFeedBot`.
pub fn parse_host_feed_bot(value: &Value, label: &str) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    if has_own(obj, "issueCount") {
        return fail(format!("{label} carries no issueCount."));
    }
    let mut summary_obj = Object::new();
    for (k, v) in obj {
        if !matches!(k.as_str(), "needsYou" | "failed" | "lastReplyAt" | "preview" | "summarized") {
            summary_obj.insert(k.clone(), v.clone());
        }
    }
    parse_bot_summary(&Value::Object(summary_obj.clone()))?;
    assert_exact_keys(
        &summary_obj,
        &["id", "name", "purpose", "avatar", "health", "createdAt", "updatedAt", "revision", "sessionState", "paused"],
        label,
    )?;
    for flag in ["needsYou", "failed", "summarized"] {
        if let Some(v) = obj.get(flag)
            && v.as_bool() != Some(true)
        {
            return fail(format!("{label} {flag} must be true when present."));
        }
    }
    if let Some(v) = obj.get("lastReplyAt") {
        date_time_value(Some(v), &format!("{label} lastReplyAt"))?;
    }
    if let Some(v) = obj.get("preview") {
        let text = bounded_text(Some(v), &format!("{label} preview"), HOST_FEED_BOT_PREVIEW_MAX, false)?;
        if aiden_shared::js::trim(&text) != text
            || text.chars().any(|c| !matches!(c, '\u{200C}' | '\u{200D}') && is_preview_control(c))
        {
            return fail(format!("{label} preview must be one trimmed plain line."));
        }
    }
    Ok(value.clone())
}

/// `parseAidenRemoteBotMessagingSettings`.
pub fn parse_bot_messaging_settings(value: &Value) -> Result<bool, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot messaging settings must be an object.");
    };
    assert_exact_keys(obj, &["enabled"], "Bot messaging settings")?;
    required_bool(obj.get("enabled"), "Bot messaging enabled")
}

fn parse_bot_messaging(value: &Value, patch: bool) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot messaging must be an object.");
    };
    assert_exact_keys(obj, &["receive", "send"], "Bot messaging")?;
    if patch && obj.is_empty() {
        return fail("Bot messaging patch must change a switch.");
    }
    let mut out = Object::new();
    if !patch || has_own(obj, "receive") {
        out.insert("receive", required_bool(obj.get("receive"), "Bot messaging receive")?.into());
    }
    if !patch || has_own(obj, "send") {
        out.insert("send", required_bool(obj.get("send"), "Bot messaging send")?.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotList`.
pub fn parse_bot_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot list must contain a bots array.");
    };
    let Some(arr) = obj.get("bots").and_then(Value::as_array) else {
        return fail("Bot list must contain a bots array.");
    };
    if arr.len() > BOT_MAX_COUNT {
        return fail("Bot list exceeds 256 entries.");
    }
    if obj.get("maxBots").and_then(Value::as_f64) != Some(BOT_MAX_COUNT as f64) {
        return fail("Bot list maxBots must be 256.");
    }
    assert_exact_keys(obj, &["bots", "maxBots", "messaging"], "Bot list")?;
    let mut bots = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let parsed = parse_bot_summary(item)?;
        let id = parsed.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(id) {
            return fail("Bot list ids must be unique.");
        }
        bots.push(parsed);
    }
    let mut out = Object::new();
    out.insert("bots", Value::Array(bots));
    out.insert("maxBots", Value::from(BOT_MAX_COUNT as f64));
    if let Some(m) = obj.get("messaging") {
        let enabled = parse_bot_messaging_settings(m)?;
        out.insert("messaging", aiden_json::json!({ "enabled": enabled }));
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotChatActivity`.
pub fn parse_bot_chat_activity(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot chat activity must be an object.");
    };
    assert_exact_keys(obj, &["level", "wording"], "Bot chat activity")?;
    let level = enum_member(obj.get("level"), &BOT_CHAT_ACTIVITY_LEVELS, "Bot chat activity level")?;
    let wording = enum_member(obj.get("wording"), &BOT_CHAT_ACTIVITY_WORDINGS, "Bot chat activity wording")?;
    Ok(aiden_json::json!({ "level": level, "wording": wording }))
}

fn ignore_retired_greeting(obj: &Object, label: &str) -> Result<(), ProtoError> {
    if has_own(obj, "openingGreeting") {
        bounded_text(obj.get("openingGreeting"), &format!("{label} openingGreeting"), 2_000, true)?;
    }
    Ok(())
}

/// `parseAidenRemoteBotCreateRequest`.
pub fn parse_bot_create_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot create request must be an object.");
    };
    assert_exact_keys(
        obj,
        &["name", "purpose", "openingGreeting", "instructions", "avatar", "access"],
        "Bot create request",
    )?;
    ignore_retired_greeting(obj, "Bot create")?;
    let name = bounded_text(obj.get("name"), "Bot create name", 80, false)?;
    let purpose = if has_own(obj, "purpose") {
        bounded_text(obj.get("purpose"), "Bot create purpose", 280, true)?
    } else {
        String::new()
    };
    let instructions = if has_own(obj, "instructions") {
        bounded_text(obj.get("instructions"), "Bot create instructions", 32_000, false)?
    } else {
        BOT_STARTER_INSTRUCTIONS.to_owned()
    };
    let avatar = parse_bot_semantic_avatar(
        obj.get("avatar").ok_or_else(|| ProtoError::new("Bot create avatar is required."))?,
        true,
    )?;
    let mut out = Object::new();
    out.insert("name", name.into());
    out.insert("purpose", purpose.into());
    out.insert("instructions", instructions.into());
    out.insert("avatar", avatar);
    if let Some(access) = obj.get("access") {
        out.insert("access", parse_bot_access_update_request(access)?);
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotIdentityPatchRequest`.
pub fn parse_bot_identity_patch_request(
    value: &Value,
    allow_chat_activity: bool,
    allow_bot_messaging: bool,
) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot identity patch must be an object.");
    };
    let mut allowed = vec!["name", "purpose", "openingGreeting", "instructions", "avatar"];
    if allow_chat_activity {
        allowed.push("chatActivity");
    }
    if allow_bot_messaging {
        allowed.push("botMessaging");
    }
    assert_exact_keys(obj, &allowed, "Bot identity patch")?;
    if obj.is_empty() {
        return fail("Bot identity patch must change at least one field.");
    }
    ignore_retired_greeting(obj, "Bot identity")?;
    let mut out = Object::new();
    if has_own(obj, "name") {
        out.insert("name", bounded_text(obj.get("name"), "Bot identity name", 80, false)?.into());
    }
    if has_own(obj, "purpose") {
        out.insert("purpose", bounded_text(obj.get("purpose"), "Bot identity purpose", 280, true)?.into());
    }
    if has_own(obj, "instructions") {
        out.insert(
            "instructions",
            bounded_text(obj.get("instructions"), "Bot identity instructions", 32_000, false)?.into(),
        );
    }
    if let Some(avatar) = obj.get("avatar") {
        out.insert("avatar", parse_bot_semantic_avatar(avatar, true)?);
    }
    if let Some(ca) = obj.get("chatActivity") {
        out.insert("chatActivity", parse_bot_chat_activity(ca)?);
    }
    if let Some(bm) = obj.get("botMessaging") {
        out.insert("botMessaging", parse_bot_messaging(bm, true)?);
    }
    Ok(Value::Object(out))
}

fn parse_bounded_unique_ids(value: Option<&Value>, label: &str, max: usize) -> Result<Vec<String>, ProtoError> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return fail(format!("{label} must contain at most {max} entries."));
    };
    if arr.len() > max {
        return fail(format!("{label} must contain at most {max} entries."));
    }
    let mut ids = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let id = bounded_text(Some(item), &format!("{label} item"), 128, false)?;
        if !is_bot_id(&id) {
            return fail(format!("{label} items must be path-safe opaque identifiers."));
        }
        if !seen.insert(id.clone()) {
            return fail(format!("{label} must be unique."));
        }
        ids.push(id);
    }
    Ok(ids)
}

/// Parses a Bot custom selection object.
pub fn parse_bot_custom_selection(value: &Value, exact_request: bool) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot custom selection must be an object.");
    };
    if exact_request {
        assert_exact_keys(
            obj,
            &[
                "providerId",
                "modelId",
                "fileScopeIds",
                "shellEnabled",
                "connectionIds",
                "skillIds",
                "otherCapabilityIds",
            ],
            "Bot custom selection",
        )?;
    }
    let file_scope_ids = parse_bounded_unique_ids(obj.get("fileScopeIds"), "Bot custom file scopes", 64)?;
    let shell_enabled = required_bool(obj.get("shellEnabled"), "Bot custom shellEnabled")?;
    let connection_ids = parse_bounded_unique_ids(obj.get("connectionIds"), "Bot custom connections", 128)?;
    let skill_ids = parse_bounded_unique_ids(obj.get("skillIds"), "Bot custom skills", 256)?;
    let other_ids = parse_bounded_unique_ids(obj.get("otherCapabilityIds"), "Bot custom other capabilities", 128)?;
    let provider_id = bounded_text(obj.get("providerId"), "Bot custom providerId", 256, false)?;
    let model_id = bounded_text(obj.get("modelId"), "Bot custom modelId", 512, false)?;
    let to_arr = |v: Vec<String>| Value::Array(v.into_iter().map(Value::from).collect());
    let mut out = Object::new();
    out.insert("providerId", provider_id.into());
    out.insert("modelId", model_id.into());
    out.insert("fileScopeIds", to_arr(file_scope_ids));
    out.insert("shellEnabled", shell_enabled.into());
    out.insert("connectionIds", to_arr(connection_ids));
    out.insert("skillIds", to_arr(skill_ids));
    out.insert("otherCapabilityIds", to_arr(other_ids));
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotAccessView`.
pub fn parse_bot_access_view(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot access view must be an object.");
    };
    let mode = enum_member(obj.get("accessMode"), &["full", "custom"], "Bot access mode")?;
    let custom = match obj.get("custom") {
        Some(c) => Some(parse_bot_custom_selection(c, false)?),
        None => None,
    };
    if (mode == "custom") != custom.is_some() {
        return fail("Bot Custom access and custom selection must agree.");
    }
    let mut out = Object::new();
    out.insert("botId", bounded_bot_id(obj.get("botId"), "Bot access botId")?.into());
    out.insert("revision", bounded_revision(obj.get("revision"), "Bot access revision")?.into());
    out.insert("policyEpoch", bounded_revision(obj.get("policyEpoch"), "Bot access policyEpoch")?.into());
    out.insert("summary", bounded_text(obj.get("summary"), "Bot access summary", 280, false)?.into());
    out.insert("accessMode", mode.into());
    if let Some(c) = custom {
        out.insert("custom", c);
    }
    Ok(Value::Object(out))
}

/// A detail's `modelSelection` / `visionModelSelection`.
fn parse_model_pair(value: &Value, label: &str, part: &str) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    assert_exact_keys(obj, &["providerId", "modelId"], label)?;
    let provider_id = bounded_text(obj.get("providerId"), &format!("{part} providerId"), 256, false)?;
    let model_id = bounded_text(obj.get("modelId"), &format!("{part} modelId"), 512, false)?;
    Ok(aiden_json::json!({ "providerId": provider_id, "modelId": model_id }))
}

/// `parseRemoteNullableModelSelection`.
fn parse_nullable_model_selection(value: &Value) -> Result<Value, ProtoError> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let Some(obj) = value.as_object() else {
        return fail("Bot companion vision model must be an object or null.");
    };
    assert_exact_keys(obj, &["providerId", "modelId"], "Bot companion vision model")?;
    let provider_id = bounded_selection_id(obj.get("providerId"), "Bot companion providerId")?;
    let model_id = bounded_text(obj.get("modelId"), "Bot companion modelId", 512, false)?;
    Ok(aiden_json::json!({ "providerId": provider_id, "modelId": model_id }))
}

/// `parseAidenRemoteBotDetail`.
pub fn parse_bot_detail(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot detail must be an object.");
    };
    let mut out = parse_bot_summary_base(value)?;
    let paused =
        if has_own(obj, "paused") { Some(required_bool(obj.get("paused"), "Bot detail paused")?) } else { None };
    assert_bot_paused_agrees(out.get("sessionState").and_then(Value::as_str), paused == Some(true), "Bot detail")?;
    let access =
        parse_bot_access_view(obj.get("access").ok_or_else(|| ProtoError::new("Bot detail access is required."))?)?;
    if access.get("botId").and_then(Value::as_str) != out.get("id").and_then(Value::as_str) {
        return fail("Bot detail access belongs to another Bot.");
    }
    if let Some(bm) = obj.get("botMessaging") {
        out.insert("botMessaging", parse_bot_messaging(bm, false)?);
    }
    if let Some(p) = paused {
        out.insert("paused", p.into());
    }
    out.insert("instructions", bounded_text(obj.get("instructions"), "Bot instructions", 32_000, false)?.into());
    out.insert("access", access);
    if let Some(ms) = obj.get("modelSelection") {
        out.insert("modelSelection", parse_model_pair(ms, "Bot model selection", "Bot model")?);
    }
    if let Some(vms) = obj.get("visionModelSelection") {
        out.insert("visionModelSelection", parse_model_pair(vms, "Bot vision model selection", "Bot vision")?);
    }
    if let Some(ca) = obj.get("chatActivity") {
        out.insert("chatActivity", parse_bot_chat_activity(ca)?);
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotAccessUpdateRequest`.
pub fn parse_bot_access_update_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot access update request must be an object.");
    };
    match obj.get("accessMode").and_then(Value::as_str) {
        Some("full") => {
            assert_exact_keys(
                obj,
                &["accessMode", "catalogRevision", "confirmedForeground", "providerId", "modelId", "visionModel"],
                "Full Bot access update",
            )?;
            let has_p = has_own(obj, "providerId");
            let has_m = has_own(obj, "modelId");
            if obj.get("confirmedForeground").and_then(Value::as_bool) != Some(true) || has_p != has_m {
                return fail("Full Bot access update requires foreground confirmation.");
            }
            let mut out = Object::new();
            out.insert("accessMode", "full".into());
            out.insert(
                "catalogRevision",
                bounded_revision(obj.get("catalogRevision"), "Full Bot access catalogRevision")?.into(),
            );
            out.insert("confirmedForeground", true.into());
            if has_p {
                out.insert("providerId", bounded_selection_id(obj.get("providerId"), "Full Bot providerId")?.into());
                out.insert("modelId", bounded_text(obj.get("modelId"), "Full Bot modelId", 512, false)?.into());
            }
            if let Some(vm) = obj.get("visionModel") {
                out.insert("visionModel", parse_nullable_model_selection(vm)?);
            }
            Ok(Value::Object(out))
        }
        Some("custom") => {
            assert_exact_keys(
                obj,
                &["accessMode", "catalogRevision", "custom", "visionModel"],
                "Custom Bot access update",
            )?;
            let mut out = Object::new();
            out.insert("accessMode", "custom".into());
            out.insert(
                "catalogRevision",
                bounded_revision(obj.get("catalogRevision"), "Custom Bot access catalogRevision")?.into(),
            );
            let custom =
                obj.get("custom").ok_or_else(|| ProtoError::new("Custom Bot access selection is required."))?;
            out.insert("custom", parse_bot_custom_selection(custom, true)?);
            if let Some(vm) = obj.get("visionModel") {
                out.insert("visionModel", parse_nullable_model_selection(vm)?);
            }
            Ok(Value::Object(out))
        }
        _ => fail("Bot access update mode is invalid."),
    }
}

/// `parseBotCapabilityOption`.
fn parse_capability_option(value: &Value, label: &str) -> Result<Object, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    let mut out = Object::new();
    out.insert("id", bounded_selection_id(obj.get("id"), &format!("{label} id"))?.into());
    out.insert("label", bounded_text(obj.get("label"), &format!("{label} label"), 120, false)?.into());
    out.insert("available", required_bool(obj.get("available"), &format!("{label} available"))?.into());
    if has_own(obj, "description") {
        out.insert(
            "description",
            bounded_text(obj.get("description"), &format!("{label} description"), 280, true)?.into(),
        );
    }
    Ok(out)
}

/// `parseBotFileScopeOption`.
fn parse_file_scope_option(value: &Value, label: &str) -> Result<Object, ProtoError> {
    let mut out = parse_capability_option(value, label)?;
    let kind = enum_member(value.get("kind"), &["full_mac", "bot_home", "approved_location"], "Bot file scope kind")?;
    out.insert("kind", kind.into());
    Ok(out)
}

/// `parseBotProviderOption`.
fn parse_provider_option(value: &Value, _label: &str) -> Result<Object, ProtoError> {
    let (Some(obj), Some(models)) = (value.as_object(), value.get("models").and_then(Value::as_array)) else {
        return fail("Bot provider option must contain models.");
    };
    if models.len() > 256 {
        return fail("Bot provider model list exceeds 256 entries.");
    }
    let mut seen = HashSet::new();
    let mut unique = true;
    let models = models
        .iter()
        .enumerate()
        .map(|(index, model)| {
            let label = format!("Bot provider model {index}");
            let Some(model) = model.as_object() else {
                return fail(format!("{label} must be an object."));
            };
            let id = bounded_text(model.get("id"), &format!("{label} id"), 512, false)?;
            unique &= seen.insert(id.clone());
            Ok(aiden_json::json!({
                "id": id,
                "label": bounded_text(model.get("label"), &format!("{label} label"), 160, false)?,
                "available": required_bool(model.get("available"), &format!("{label} available"))?,
                "supportsImages": required_bool(model.get("supportsImages"), &format!("{label} supportsImages"))?,
            }))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !unique {
        return fail("Bot provider model ids must be unique per provider.");
    }
    let mut out = Object::new();
    out.insert("id", bounded_text(obj.get("id"), "Bot provider id", 256, false)?.into());
    out.insert("label", bounded_text(obj.get("label"), "Bot provider label", 120, false)?.into());
    out.insert("available", required_bool(obj.get("available"), "Bot provider available")?.into());
    out.insert("models", Value::Array(models));
    Ok(out)
}

/// `parseAidenRemoteBotCapabilityCatalog`.
pub fn parse_bot_capability_catalog(value: &Value) -> Result<Value, ProtoError> {
    type OptionParser = fn(&Value, &str) -> Result<Object, ProtoError>;
    let Some(obj) = value.as_object() else {
        return fail("Bot capability catalog must be an object.");
    };
    let options = |key: &str, plural: &str, label: &str, max: usize, parse: OptionParser| {
        let items = obj
            .get(key)
            .and_then(Value::as_array)
            .filter(|items| items.len() <= max)
            .ok_or_else(|| ProtoError::new(format!("{plural} must contain at most {max} entries.")))?;
        items.iter().map(|item| parse(item, label)).collect::<Result<Vec<_>, _>>()
    };
    let providers = options("providers", "Bot catalog providers", "Bot provider", 64, parse_provider_option)?;
    let models: usize = providers.iter().filter_map(|p| p.get("models").and_then(Value::as_array)).map(Vec::len).sum();
    if models > BOT_MAX_CATALOG_MODELS {
        return fail("Bot catalog exceeds 512 total provider models.");
    }
    let file_scopes = options("fileScopes", "Bot catalog file scopes", "Bot file scope", 64, parse_file_scope_option)?;
    let connections =
        options("connections", "Bot catalog connections", "Bot connection", 128, parse_capability_option)?;
    let skills = options("skills", "Bot catalog skills", "Bot skill", 256, parse_capability_option)?;
    let other = options(
        "otherCapabilities",
        "Bot catalog other capabilities",
        "Bot other capability",
        128,
        parse_capability_option,
    )?;
    for (rows, label) in [
        (&providers, "Bot provider"),
        (&file_scopes, "Bot file scope"),
        (&connections, "Bot connection"),
        (&skills, "Bot skill"),
        (&other, "Bot other capability"),
    ] {
        let ids: HashSet<&str> = rows.iter().filter_map(|row| row.get("id").and_then(Value::as_str)).collect();
        if ids.len() != rows.len() {
            return fail(format!("{label} ids must be unique."));
        }
    }
    let rows = |rows: Vec<Object>| Value::Array(rows.into_iter().map(Value::Object).collect());
    let mut out = Object::new();
    out.insert("revision", bounded_revision(obj.get("revision"), "Bot capability catalog revision")?.into());
    out.insert("providers", rows(providers));
    out.insert("fileScopes", rows(file_scopes));
    out.insert("shellAvailable", required_bool(obj.get("shellAvailable"), "Bot catalog shellAvailable")?.into());
    out.insert("connections", rows(connections));
    out.insert("skills", rows(skills));
    if has_own(obj, "skillsEnabled") {
        out.insert("skillsEnabled", required_bool(obj.get("skillsEnabled"), "Bot catalog skillsEnabled")?.into());
    }
    out.insert("otherCapabilities", rows(other));
    Ok(Value::Object(out))
}

/// `parseBotConversationItem`.
pub fn parse_bot_conversation_item(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot conversation item must be an object.");
    };
    let activity_state = enum_member(
        obj.get("activityState"),
        &["idle", "queued", "running", "waiting_for_approval", "reconciling"],
        "Bot conversation activity state",
    )?;
    let created_at = date_time_value(obj.get("createdAt"), "Bot conversation createdAt")?;
    let updated_at = date_time_value(obj.get("updatedAt"), "Bot conversation updatedAt")?;
    if compare_rfc3339(&updated_at, "Bot conversation updatedAt", &created_at, "Bot conversation createdAt")?
        == std::cmp::Ordering::Less
    {
        return fail("Bot conversation updatedAt must not precede createdAt.");
    }
    let can_respond = required_bool(obj.get("canRespondToApproval"), "Bot conversation canRespondToApproval")?;
    if can_respond && activity_state != "waiting_for_approval" {
        return fail("Bot conversation approval responses require waiting_for_approval state.");
    }
    let mut out = Object::new();
    out.insert("chatId", bounded_text(obj.get("chatId"), "Bot conversation chatId", 128, false)?.into());
    out.insert("botId", bounded_bot_id(obj.get("botId"), "Bot conversation botId")?.into());
    out.insert("title", bounded_text(obj.get("title"), "Bot conversation title", 1_024, true)?.into());
    out.insert("createdAt", created_at.into());
    out.insert("updatedAt", updated_at.into());
    out.insert("revision", bounded_revision(obj.get("revision"), "Bot conversation revision")?.into());
    if has_own(obj, "preview") {
        out.insert("preview", bounded_text(obj.get("preview"), "Bot conversation preview", 500, true)?.into());
    }
    out.insert("activityState", activity_state.into());
    out.insert("canRespondToApproval", (activity_state == "waiting_for_approval" && can_respond).into());
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotConversationPage`.
pub fn parse_bot_conversation_page(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot conversation page must contain conversations.");
    };
    let Some(arr) = obj.get("conversations").and_then(Value::as_array) else {
        return fail("Bot conversation page must contain conversations.");
    };
    if arr.len() > BOT_MAX_CONVERSATIONS {
        return fail("Bot conversation page exceeds 50 entries.");
    }
    let mut items = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let parsed = parse_bot_conversation_item(item)?;
        let chat_id = parsed.get("chatId").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(chat_id) {
            return fail("Bot conversation page chat ids must be unique.");
        }
        items.push(parsed);
    }
    let mut out = Object::new();
    out.insert("conversations", Value::Array(items));
    if has_own(obj, "nextCursor") {
        out.insert("nextCursor", bounded_text(obj.get("nextCursor"), "Bot conversation cursor", 128, false)?.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotConversationQuery`.
pub fn parse_bot_conversation_query(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot conversation query fixture must be an object.");
    };
    assert_exact_keys(obj, &["cursor", "query", "botId", "limit"], "Bot conversation query")?;
    let mut out = Object::new();
    if has_own(obj, "cursor") {
        out.insert("cursor", bounded_text(obj.get("cursor"), "Bot conversation query cursor", 128, false)?.into());
    }
    if has_own(obj, "query") {
        out.insert("query", bounded_text(obj.get("query"), "Bot conversation search query", 200, true)?.into());
    }
    if has_own(obj, "botId") {
        out.insert("botId", bounded_bot_id(obj.get("botId"), "Bot conversation query botId")?.into());
    }
    if has_own(obj, "limit") {
        out.insert("limit", (bounded_int(obj.get("limit"), "Bot conversation query limit", 1, 50)? as f64).into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotChatCreateRequest`.
pub fn parse_bot_chat_create_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot chat create request must be an object.");
    };
    assert_exact_keys(obj, &["providerId", "modelId"], "Bot chat create request")?;
    let has_p = has_own(obj, "providerId");
    let has_m = has_own(obj, "modelId");
    if has_p != has_m {
        return fail("Bot chat create providerId and modelId must be supplied together.");
    }
    if has_p {
        let p = bounded_text(obj.get("providerId"), "Bot chat providerId", 256, false)?;
        let m = bounded_text(obj.get("modelId"), "Bot chat modelId", 512, false)?;
        Ok(aiden_json::json!({ "providerId": p, "modelId": m }))
    } else {
        Ok(Value::Object(Object::new()))
    }
}

/// `boundedPluginId`.
pub(crate) fn bounded_plugin_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let id = bounded_text(value, label, 80, false)?;
    let lower = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !id.bytes().next().is_some_and(lower) || !id.bytes().all(|b| lower(b) || matches!(b, b'.' | b'_' | b'-')) {
        return fail(format!("{label} is invalid."));
    }
    Ok(id)
}

/// `parseBotConnectionChip`.
fn parse_bot_connection_chip(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot connection chip must be an object.");
    };
    assert_exact_keys(obj, &["pluginId", "name", "iconId"], "Bot connection chip")?;
    Ok(aiden_json::json!({
        "pluginId": bounded_plugin_id(obj.get("pluginId"), "Bot connection chip pluginId")?,
        "name": bounded_text(obj.get("name"), "Bot connection chip name", 120, false)?,
        "iconId": bounded_plugin_id(obj.get("iconId"), "Bot connection chip iconId")?,
    }))
}

/// `parseAidenRemoteBotPresetList`.
pub fn parse_bot_preset_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot preset list must be an object.");
    };
    assert_exact_keys(obj, &["presets"], "Bot preset list")?;
    let presets =
        obj.get("presets").and_then(Value::as_array).filter(|items| items.len() <= BOT_PRESETS_MAX).ok_or_else(
            || ProtoError::new(format!("Bot preset list must contain at most {BOT_PRESETS_MAX} presets.")),
        )?;
    let mut seen = HashSet::new();
    let mut unique = true;
    let presets = presets
        .iter()
        .map(|preset| {
            let Some(preset) = preset.as_object() else {
                return fail("Bot preset must be an object.");
            };
            assert_exact_keys(
                preset,
                &["id", "name", "subtitle", "avatar", "suggestedConnections", "suggestedRoutine"],
                "Bot preset",
            )?;
            let avatar = parse_bot_semantic_avatar(preset.get("avatar").unwrap_or(&Value::Null), true)?;
            let connections = preset
                .get("suggestedConnections")
                .and_then(Value::as_array)
                .filter(|items| items.len() <= 8)
                .ok_or_else(|| ProtoError::new("Bot preset suggestedConnections must contain at most 8 items."))?;
            let routine = match preset.get("suggestedRoutine") {
                None => None,
                Some(routine) => {
                    let Some(routine) = routine.as_object() else {
                        return fail("Bot preset routine must be an object.");
                    };
                    assert_exact_keys(routine, &["name", "label"], "Bot preset routine")?;
                    Some(aiden_json::json!({
                        "name": bounded_text(routine.get("name"), "Bot preset routine name", 120, false)?,
                        "label": bounded_text(routine.get("label"), "Bot preset routine label", 200, false)?,
                    }))
                }
            };
            let id = bounded_plugin_id(preset.get("id"), "Bot preset id")?;
            unique &= seen.insert(id.clone());
            let mut out = Object::new();
            out.insert("id", id.into());
            out.insert("name", bounded_text(preset.get("name"), "Bot preset name", 80, false)?.into());
            out.insert("subtitle", bounded_text(preset.get("subtitle"), "Bot preset subtitle", 280, false)?.into());
            out.insert("avatar", avatar);
            let connections = connections.iter().map(parse_bot_connection_chip).collect::<Result<Vec<_>, _>>()?;
            out.insert("suggestedConnections", Value::Array(connections));
            if let Some(routine) = routine {
                out.insert("suggestedRoutine", routine);
            }
            Ok(Value::Object(out))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !unique {
        return fail("Bot preset ids must be unique.");
    }
    Ok(aiden_json::json!({ "presets": presets }))
}

/// `parseAidenRemoteBotPresetCreateRequest`: the preset id.
pub fn parse_bot_preset_create_request(value: &Value) -> Result<String, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot preset create request must be an object.");
    };
    assert_exact_keys(obj, &["presetId"], "Bot preset create request")?;
    bounded_plugin_id(obj.get("presetId"), "Bot preset id")
}

/// `parseAidenRemoteBotPresetCreateResult`.
pub fn parse_bot_preset_create_result(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot preset create result must be an object.");
    };
    assert_exact_keys(obj, &["created", "bot"], "Bot preset create result")?;
    Ok(aiden_json::json!({
        "created": required_bool(obj.get("created"), "Bot preset create result created")?,
        "bot": parse_bot_summary(obj.get("bot").unwrap_or(&Value::Null))?,
    }))
}

/// `parseAidenRemoteEmptyRequest`.
pub fn parse_empty_request(value: &Value, label: &str) -> Result<(), ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    assert_exact_keys(obj, &[], label)
}

/// `parseBotRoutineSchedule` (`renderer/shared/bot-routines.ts`), through the host's own parser.
pub fn parse_bot_routine_schedule(value: &Value) -> Result<Value, ProtoError> {
    let raw: serde_json::Value =
        aiden_json::from_value_ref(value).map_err(|_| ProtoError::new("Invalid routine schedule."))?;
    let schedule = aiden_schedule::bot_routine::parse_bot_routine_schedule(&raw).map_err(ProtoError::new)?;
    aiden_json::to_value(&schedule).map_err(|error| ProtoError::new(error.to_string()))
}

/// `routineTimezone`.
fn routine_timezone(value: Option<&Value>) -> Result<String, ProtoError> {
    let zone = bounded_text(value, "Bot routine timezone", 120, false)?;
    if aiden_shared::js::trim(&zone) != zone {
        return fail("Bot routine timezone is invalid.");
    }
    Ok(zone)
}

/// `parseAidenRemoteBotRoutine`.
pub fn parse_bot_routine(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine must be an object.");
    };
    assert_exact_keys(
        obj,
        &[
            "id",
            "botId",
            "name",
            "message",
            "schedule",
            "timezone",
            "label",
            "enabled",
            "nextRunAt",
            "lastRunAt",
            "lastResult",
            "lastError",
            "updatedAt",
            "revision",
        ],
        "Bot routine",
    )?;
    let Some(schedule) = obj.get("schedule") else {
        return fail("Bot routine schedule is required.");
    };
    let id = bounded_text(obj.get("id"), "Bot routine id", 160, false)?;
    if !is_bot_id(&id) {
        return fail("Bot routine id is invalid.");
    }
    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("botId", bounded_bot_id(obj.get("botId"), "Bot routine botId")?.into());
    out.insert("name", bounded_text(obj.get("name"), "Bot routine name", 120, false)?.into());
    out.insert("message", bounded_text(obj.get("message"), "Bot routine message", 32_768, true)?.into());
    out.insert("schedule", if schedule.is_null() { Value::Null } else { parse_bot_routine_schedule(schedule)? });
    out.insert("timezone", routine_timezone(obj.get("timezone"))?.into());
    out.insert("label", bounded_text(obj.get("label"), "Bot routine label", 200, false)?.into());
    out.insert("enabled", required_bool(obj.get("enabled"), "Bot routine enabled")?.into());
    for key in ["nextRunAt", "lastRunAt"] {
        if has_own(obj, key) {
            out.insert(key, date_time_value(obj.get(key), &format!("Bot routine {key}"))?.into());
        }
    }
    if has_own(obj, "lastResult") {
        out.insert(
            "lastResult",
            enum_member(obj.get("lastResult"), &BOT_ROUTINE_RESULTS, "Bot routine lastResult")?.into(),
        );
    }
    if has_own(obj, "lastError") {
        out.insert("lastError", bounded_text(obj.get("lastError"), "Bot routine lastError", 500, false)?.into());
    }
    out.insert("updatedAt", date_time_value(obj.get("updatedAt"), "Bot routine updatedAt")?.into());
    out.insert("revision", bounded_revision(obj.get("revision"), "Bot routine revision")?.into());
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotRoutineList`.
pub fn parse_bot_routine_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine list must be an object.");
    };
    assert_exact_keys(obj, &["routines"], "Bot routine list")?;
    let routines =
        obj.get("routines").and_then(Value::as_array).filter(|items| items.len() <= BOT_ROUTINES_MAX).ok_or_else(
            || ProtoError::new(format!("Bot routine list must contain at most {BOT_ROUTINES_MAX} routines.")),
        )?;
    let routines = routines.iter().map(parse_bot_routine).collect::<Result<Vec<_>, _>>()?;
    let ids: HashSet<&str> = routines.iter().filter_map(|row| row.get("id").and_then(Value::as_str)).collect();
    if ids.len() != routines.len() {
        return fail("Bot routine ids must be unique.");
    }
    Ok(aiden_json::json!({ "routines": routines }))
}

fn routine_words(obj: &Object, key: &str, max: usize) -> Result<String, ProtoError> {
    let text = bounded_text(obj.get(key), &format!("Bot routine {key}"), max, false)?;
    if aiden_shared::js::trim(&text).is_empty() {
        return fail("Bot routine name and message must not be blank.");
    }
    Ok(text)
}

/// `parseAidenRemoteBotRoutineCreateRequest`.
pub fn parse_bot_routine_create_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine create request must be an object.");
    };
    assert_exact_keys(obj, &["name", "schedule", "message", "timezone"], "Bot routine create request")?;
    let message = routine_words(obj, "message", 32_768)?;
    let mut out = Object::new();
    out.insert("name", routine_words(obj, "name", 120)?.into());
    out.insert("schedule", parse_bot_routine_schedule(obj.get("schedule").unwrap_or(&Value::Null))?);
    out.insert("message", message.into());
    if has_own(obj, "timezone") {
        out.insert("timezone", routine_timezone(obj.get("timezone"))?.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotRoutineUpdateRequest`.
pub fn parse_bot_routine_update_request(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot routine update request must be an object.");
    };
    assert_exact_keys(obj, &["name", "schedule", "message", "timezone", "enabled"], "Bot routine update request")?;
    if obj.is_empty() {
        return fail("Bot routine update must change at least one field.");
    }
    let mut out = Object::new();
    if has_own(obj, "name") {
        out.insert("name", routine_words(obj, "name", 120)?.into());
    }
    if let Some(schedule) = obj.get("schedule") {
        out.insert("schedule", parse_bot_routine_schedule(schedule)?);
    }
    if has_own(obj, "message") {
        out.insert("message", routine_words(obj, "message", 32_768)?.into());
    }
    if has_own(obj, "timezone") {
        out.insert("timezone", routine_timezone(obj.get("timezone"))?.into());
    }
    if has_own(obj, "enabled") {
        out.insert("enabled", required_bool(obj.get("enabled"), "Bot routine enabled")?.into());
    }
    Ok(Value::Object(out))
}

/// `parseAidenRemoteBotConnectionRequest`: the plugin id.
pub fn parse_bot_connection_request(value: &Value) -> Result<String, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot connection request must be an object.");
    };
    assert_exact_keys(obj, &["pluginId"], "Bot connection request")?;
    bounded_plugin_id(obj.get("pluginId"), "Bot connection pluginId")
}

/// `parseAidenRemoteBotConnectionRequestReceipt`.
pub fn parse_bot_connection_request_receipt(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot connection receipt must be an object.");
    };
    assert_exact_keys(obj, &["pluginId", "name", "status"], "Bot connection receipt")?;
    if obj.get("status").and_then(Value::as_str) != Some("sent") {
        return fail("Bot connection receipt status must be sent.");
    }
    Ok(aiden_json::json!({
        "pluginId": bounded_plugin_id(obj.get("pluginId"), "Bot connection receipt pluginId")?,
        "name": bounded_text(obj.get("name"), "Bot connection receipt name", 120, false)?,
        "status": "sent",
    }))
}

// ---------------------------------------------------------------------------
// Spending (revisions 38, 47 and 71)

/// `requiredString`.
fn required_string(obj: &Object, key: &str) -> Result<String, ProtoError> {
    match obj.get(key) {
        Some(Value::String(text)) if !text.as_str().is_empty() && !text.has_lone_surrogates() => {
            Ok(text.as_str().to_owned())
        }
        _ => fail(format!("Aiden Remote field {key} must be a non-empty string.")),
    }
}

/// `parseAidenRemoteSpendingStatus`.
pub fn parse_spending_summary(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Spending status must be an object.");
    };
    assert_exact_keys(obj, &["spending"], "Spending status")?;
    let spending = match obj.get("spending") {
        Some(Value::Null) => return Ok(aiden_json::json!({ "spending": null })),
        Some(Value::Object(spending)) => spending,
        _ => return fail("Spending must be an object or null."),
    };
    assert_exact_keys(
        spending,
        &[
            "period",
            "state",
            "limitUsd",
            "allowedUsd",
            "spentUsd",
            "allowMoreUsd",
            "periodStart",
            "periodEnd",
            "revision",
        ],
        "Spending",
    )?;
    let amount = |key: &str, positive: bool| {
        spending
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0 && !(positive && *n == 0.0) && *n <= 1e9)
            .ok_or_else(|| {
                let sign = if positive { "positive" } else { "non-negative" };
                ProtoError::new(format!("Spending {key} must be a {sign} dollar amount."))
            })
    };
    let period = enum_member(spending.get("period"), &["chat", "month"], "Spending period")?;
    let limit_usd = amount("limitUsd", true)?;
    let allowed_usd = amount("allowedUsd", true)?;
    if allowed_usd < limit_usd {
        return fail("Spending allowedUsd cannot be below the limit.");
    }
    let time = |key: &str| -> Result<Option<String>, ProtoError> {
        if !has_own(spending, key) {
            return Ok(None);
        }
        let text = required_string(spending, key)?;
        if !crate::time::is_js_date(&text) {
            return fail(format!("Spending {key} must be a time."));
        }
        Ok(Some(text))
    };
    let (period_start, period_end) = (time("periodStart")?, time("periodEnd")?);
    if (period == "month") != (period_start.is_some() && period_end.is_some()) {
        return fail("Only a month carries its start and end.");
    }
    let revision = required_string(spending, "revision")?;
    if revision.chars().count() > 128 {
        return fail("Spending revision is too long.");
    }
    let mut out = Object::new();
    out.insert("period", period.into());
    out.insert("state", enum_member(spending.get("state"), &["under", "nearing", "reached"], "Spending state")?.into());
    out.insert("limitUsd", limit_usd.into());
    out.insert("allowedUsd", allowed_usd.into());
    out.insert("spentUsd", amount("spentUsd", false)?.into());
    out.insert("allowMoreUsd", amount("allowMoreUsd", true)?.into());
    if let Some(start) = period_start {
        out.insert("periodStart", start.into());
    }
    if let Some(end) = period_end {
        out.insert("periodEnd", end.into());
    }
    out.insert("revision", revision.into());
    Ok(aiden_json::json!({ "spending": Value::Object(out) }))
}

/// `AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS`.
pub const BOT_SPENDING_MAX_ROWS: usize = 500;

/// `parseAidenRemoteBotSpendingList` (`GET /spending/bots?period=current`, revision 71).
pub fn parse_bot_spending_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot spending list must be an object.");
    };
    assert_exact_keys(obj, &["periodStart", "bots"], "Bot spending list")?;
    let rows = obj.get("bots").and_then(Value::as_array).filter(|rows| rows.len() <= BOT_SPENDING_MAX_ROWS);
    let Some(rows) = rows else {
        return fail(format!("Bot spending list holds at most {BOT_SPENDING_MAX_ROWS} Bots."));
    };
    let amount = |value: Option<&Value>, label: &str| {
        value
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && (0.0..=1_000_000_000.0).contains(n))
            .ok_or_else(|| ProtoError::new(format!("{label} must be a non-negative amount.")))
    };
    let mut seen = HashSet::new();
    let rows = rows
        .iter()
        .map(|row| {
            let Some(row) = row.as_object() else {
                return fail("Bot spending row must be an object.");
            };
            assert_exact_keys(row, &["botId", "spentUsd", "periodStart", "periodEnd", "limitUsd"], "Bot spending row")?;
            let bot_id = bounded_bot_id(row.get("botId"), "Bot spending botId")?;
            if !seen.insert(bot_id.clone()) {
                return fail("Bot spending list names a Bot twice.");
            }
            let spent = amount(row.get("spentUsd"), "Bot spending spentUsd")?;
            if spent == 0.0 {
                return fail("Bot spending list leaves out Bots with no spend.");
            }
            let start = date_time_value(row.get("periodStart"), "Bot spending periodStart")?;
            let end = date_time_value(row.get("periodEnd"), "Bot spending periodEnd")?;
            if parse_rfc3339(&end, "Bot spending periodEnd")? <= parse_rfc3339(&start, "Bot spending periodStart")? {
                return fail("Bot spending period must end after it starts.");
            }
            let limit = match row.get("limitUsd") {
                None => return fail("Bot spending limitUsd is required."),
                Some(Value::Null) => Value::Null,
                Some(limit) => amount(Some(limit), "Bot spending limitUsd")?.into(),
            };
            Ok(aiden_json::json!({
                "botId": bot_id,
                "spentUsd": spent,
                "periodStart": start,
                "periodEnd": end,
                "limitUsd": limit,
            }))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Object::new();
    if has_own(obj, "periodStart") {
        out.insert("periodStart", date_time_value(obj.get("periodStart"), "Bot spending list periodStart")?.into());
    }
    out.insert("bots", Value::Array(rows));
    Ok(Value::Object(out))
}
