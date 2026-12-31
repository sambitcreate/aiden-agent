//! `renderer/lib/composer-history.ts`: recall earlier prompts with ↑ in the composer.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use aiden_json::Value;
use aiden_protocol::{ChatMessage, ChatRole, GenerationTimelineStatus};
use aiden_shared::app_controls::parse_app_control_panels;
use aiden_shared::provider_failure::{parse_provider_failure_v1, provider_failure_presentation};
use aiden_shared::silent_reply::is_silent_reply;
use regex::Regex;

use crate::draft_store::words_or_chips;
use crate::text::{bounded_unicode_prefix, clipped_unicode, collapse_whitespace, is_blank, trim};

/// `BOT_FAILED_TURN_TEXT`.
pub const BOT_FAILED_TURN_TEXT: &str = "I couldn't finish that reply.";

const MAX_PROMPT_SCAN_CODE_UNITS: usize = 512;
const MAX_PROMPT_PREVIEW_CODE_UNITS: usize = 160;
const MAX_REPLY_SCAN_CODE_UNITS: usize = 1200;
const MAX_REPLY_PREVIEW_CODE_UNITS: usize = 320;

/// `ComposerHistoryReplyStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplyStatus {
    /// A reply arrived.
    Answered,
    /// The reply failed.
    Failed,
    /// A hook blocked the prompt.
    Blocked,
    /// The person stopped the reply.
    Stopped,
    /// Still waiting.
    Pending,
    /// A later turn started without a reply.
    None,
}

/// `ComposerHistoryEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// The user message id.
    pub id: String,
    /// Exact prompt text to recall.
    pub prompt: String,
    /// One-line preview.
    pub prompt_preview: String,
    /// Plain-text preview of the reply.
    pub reply_preview: Option<String>,
    /// What became of the reply.
    pub reply_status: ReplyStatus,
    /// When it was sent.
    pub created_at: Option<f64>,
    /// The time beside it, as this computer writes times (`formatHistoryTime`). The host fills it in.
    pub time_label: Option<String>,
    /// Attachments and grabbed elements sent with it.
    pub attachment_count: Option<usize>,
    /// Set when this turn can be edited in a fork.
    pub fork_message_id: Option<String>,
}

/// `ComposerHistoryState`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryState {
    /// Browsing history.
    pub open: bool,
    /// The selected entry.
    pub active_id: Option<String>,
    /// The draft before browsing, restored on Escape or ↓ past the newest.
    pub saved_draft: String,
}

/// `CLOSED_COMPOSER_HISTORY`.
pub const CLOSED_COMPOSER_HISTORY: HistoryState =
    HistoryState { open: false, active_id: None, saved_draft: String::new() };

/// A history move: the next state and the composer text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMove {
    /// Next state.
    pub state: HistoryState,
    /// Text for the composer.
    pub text: String,
    /// ↓ past the newest closed history.
    pub closed: bool,
}

/// `formatHistoryPromptPreview`.
pub fn format_history_prompt_preview(raw: &str) -> String {
    let collapsed = collapse_whitespace(bounded_unicode_prefix(raw, MAX_PROMPT_SCAN_CODE_UNITS));
    clipped_unicode(trim(&collapsed), MAX_PROMPT_PREVIEW_CODE_UNITS)
}

fn rx(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static FENCE_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| rx(r"(?m)^[ \t]*(?:`{3,}|~{3,})[^\n]*$"));
static IMAGE: LazyLock<Option<Regex>> = LazyLock::new(|| rx(r"!\[([^\]]*)\]\([^)]*\)"));
static LINK: LazyLock<Option<Regex>> = LazyLock::new(|| rx(r"\[([^\]]+)\]\([^)]*\)"));
static PREFIX: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let s = r"[\t\n\v\f\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";
    rx(&format!(r"(?m)^[ \t]*(?:(?:>{s}*)*(?:#{{1,6}}{s}+|[-*+]{s}+|[0-9]+\.{s}+|>{s}*))+"))
});
static CODE: LazyLock<Option<Regex>> = LazyLock::new(|| rx(r"`([^`]+)`"));
static BOLD: LazyLock<Option<Regex>> = LazyLock::new(|| rx(r"\*\*([^*]+)\*\*"));
static STRIKE: LazyLock<Option<Regex>> = LazyLock::new(|| rx(r"~~([^~]+)~~"));

fn replace(text: String, pattern: &LazyLock<Option<Regex>>, with: &str) -> String {
    match pattern.as_ref() {
        Some(re) => re.replace_all(&text, with).into_owned(),
        None => text,
    }
}

/// `formatHistoryReplyPreview`: a Markdown reply as one readable plain-text line.
pub fn format_history_reply_preview(raw: &str) -> String {
    let mut text = bounded_unicode_prefix(raw, MAX_REPLY_SCAN_CODE_UNITS).to_owned();
    text = replace(text, &FENCE_LINE, " ");
    text = replace(text, &IMAGE, "$1");
    text = replace(text, &LINK, "$1");
    text = replace(text, &PREFIX, "");
    text = replace(text, &CODE, "$1");
    text = replace(text, &BOLD, "$1");
    text = replace(text, &STRIKE, "$1");
    let collapsed = collapse_whitespace(&text);
    clipped_unicode(trim(&collapsed), MAX_REPLY_PREVIEW_CODE_UNITS)
}

fn extra_len(message: &ChatMessage, key: &str) -> usize {
    message.extra.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

fn non_text_assistant_preview(message: &ChatMessage) -> Option<&'static str> {
    if extra_len(message, "htmlArtifacts") > 0 || extra_len(message, "uiVisuals") > 0 {
        return Some("Visual reply");
    }
    if message.attachments.as_ref().is_some_and(|a| !a.is_empty()) {
        return Some("Attachment reply");
    }
    if parse_app_control_panels(message.extra.get("appPanels")).is_some() || extra_len(message, "appProposals") > 0 {
        return Some("Interactive reply");
    }
    None
}

/// `isGrabbedElementThumbnailId`: `^grab-thumb_[A-Za-z0-9_-]{1,64}$`.
pub fn is_grabbed_element_thumbnail_id(id: &str) -> bool {
    id.strip_prefix("grab-thumb_").is_some_and(|rest| {
        (1..=64).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

fn truthy_extra(message: &ChatMessage, key: &str) -> bool {
    message.extra.get(key).is_some_and(|value| aiden_shared::js::truthy(Some(value)))
}

/// `composerHistoryFromMessages`: the person's prompts, oldest first, each with its reply.
pub fn composer_history_from_messages(
    messages: &[ChatMessage],
    forkable: Option<&BTreeSet<String>>,
) -> Vec<HistoryEntry> {
    let mut entries = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != ChatRole::User || truthy_extra(message, "notice") || truthy_extra(message, "fromLeadChat") {
            continue;
        }
        if is_blank(message.content.as_str()) {
            continue;
        }
        let mut reply_status = ReplyStatus::Pending;
        let mut reply_preview: Option<String> = None;
        if let Some(blocked) = &message.hook_blocked {
            reply_status = ReplyStatus::Blocked;
            let reason = format_history_reply_preview(blocked.reason.as_str());
            if !reason.is_empty() {
                reply_preview = Some(reason);
            }
        } else {
            let mut last_content = "";
            let mut last_non_text: Option<&str> = None;
            let mut last_assistant: Option<&ChatMessage> = None;
            let mut has_later_turn = false;
            for next in &messages[index + 1..] {
                if next.role == ChatRole::User {
                    has_later_turn = true;
                    break;
                }
                if next.role != ChatRole::Assistant {
                    continue;
                }
                last_assistant = Some(next);
                if !is_blank(next.content.as_str()) {
                    last_content = next.content.as_str();
                }
                if let Some(non_text) = non_text_assistant_preview(next) {
                    last_non_text = Some(non_text);
                }
            }
            let status = last_assistant.and_then(|a| a.timeline.as_ref()).map(|t| t.status);
            let failure =
                last_assistant.and_then(|a| a.provider_failure.as_ref()).filter(|v| aiden_shared::js::truthy(Some(v)));
            if last_assistant.is_some() && status == Some(GenerationTimelineStatus::Cancelled) {
                reply_status = ReplyStatus::Stopped;
                let partial = if last_content.is_empty() {
                    last_non_text.map(str::to_owned)
                } else {
                    Some(format_history_reply_preview(last_content))
                };
                reply_preview = partial.filter(|p| !p.is_empty());
            } else if let Some(assistant) =
                last_assistant.filter(|_| failure.is_some() || status == Some(GenerationTimelineStatus::Failed))
            {
                reply_status = ReplyStatus::Failed;
                let source = if !is_blank(assistant.content.as_str()) {
                    assistant.content.as_str().to_owned()
                } else {
                    failure
                        .and_then(|value| parse_provider_failure_v1(Some(value)))
                        .map(|failure| provider_failure_presentation(&failure).description.to_owned())
                        .unwrap_or_default()
                };
                let formatted = format_history_reply_preview(&source);
                if !formatted.is_empty() {
                    reply_preview = Some(formatted);
                }
            } else if !last_content.is_empty() {
                reply_status = ReplyStatus::Answered;
                reply_preview = Some(format_history_reply_preview(last_content));
            } else if let Some(non_text) = last_non_text {
                reply_status = ReplyStatus::Answered;
                reply_preview = Some(non_text.to_owned());
            } else if has_later_turn {
                reply_status = ReplyStatus::None;
            }
        }
        let attachments = message
            .attachments
            .as_ref()
            .map_or(0, |list| list.iter().filter(|a| !is_grabbed_element_thumbnail_id(&a.id)).count());
        let attachment_count = attachments + extra_len(message, "grabbedElements");
        entries.push(HistoryEntry {
            id: message.id.clone(),
            prompt: message.content.as_str().to_owned(),
            prompt_preview: format_history_prompt_preview(&words_or_chips(message.content.as_str())),
            reply_preview,
            reply_status,
            created_at: Some(message.created_at),
            time_label: None,
            attachment_count: (attachment_count > 0).then_some(attachment_count),
            fork_message_id: forkable.filter(|ids| ids.contains(&message.id)).map(|_| message.id.clone()),
        });
    }
    entries
}

/// `BotTranscriptEntry`, the fields history reads.
#[derive(Debug, Clone, PartialEq)]
pub enum BotEntry {
    /// The person wrote.
    User {
        /// Entry id.
        id: String,
        /// Text.
        text: String,
        /// Images sent with it.
        image_count: usize,
        /// When.
        at: Option<f64>,
    },
    /// The Bot replied.
    Assistant {
        /// Text.
        text: String,
        /// `stop`, `aborted`, `error`, …
        stop_reason: Option<String>,
        /// Provider error.
        error_message: Option<String>,
    },
    /// A turn failed.
    FailedTurn {
        /// What failed.
        error_message: Option<String>,
    },
    /// The Bot shared an image.
    SharedImage,
    /// The Bot touched a file.
    File {
        /// Its path.
        path: String,
    },
    /// A tool result.
    ToolResult {
        /// `stopped`, …
        status: Option<String>,
    },
    /// A message from a peer Bot.
    Peer {
        /// `sent` or `received`.
        direction: String,
        /// `request`, `question`, `result`, …
        message_kind: String,
    },
    /// A routine, a notice, or a Bot-initiated message: a turn boundary.
    Boundary,
    /// Anything else.
    Other,
}

impl BotEntry {
    /// Read one transcript entry.
    pub fn from_value(value: &Value) -> Self {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        match value.get("type").and_then(Value::as_str) {
            Some("user") => Self::User {
                id: text("id").unwrap_or_default(),
                text: text("text").unwrap_or_default(),
                image_count: value.get("imageCount").and_then(Value::as_f64).map_or(0, |n| n.max(0.0) as usize),
                at: value.get("at").and_then(Value::as_f64),
            },
            Some("assistant") => Self::Assistant {
                text: text("text").unwrap_or_default(),
                stop_reason: text("stopReason"),
                error_message: text("errorMessage"),
            },
            Some("failed_turn") => Self::FailedTurn { error_message: text("errorMessage") },
            Some("shared_image") => Self::SharedImage,
            Some("file") => Self::File { path: text("path").unwrap_or_default() },
            Some("tool_result") => Self::ToolResult { status: text("status") },
            Some("peer") => Self::Peer {
                direction: text("direction").unwrap_or_default(),
                message_kind: text("messageKind").unwrap_or_default(),
            },
            Some("routine" | "notice" | "bot_message") => Self::Boundary,
            _ => Self::Other,
        }
    }

    fn is_turn_boundary(&self) -> bool {
        match self {
            Self::User { .. } | Self::Boundary => true,
            Self::Peer { direction, message_kind } => {
                direction == "received" && matches!(message_kind.as_str(), "request" | "question" | "result")
            }
            _ => false,
        }
    }
}

fn non_empty_trim(value: Option<&str>) -> Option<&str> {
    value.map(trim).filter(|v| !v.is_empty())
}

/// `composerHistoryFromBotEntries`.
pub fn composer_history_from_bot_entries(entries: &[BotEntry]) -> Vec<HistoryEntry> {
    let mut result = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let BotEntry::User { id, text, image_count, at } = entry else { continue };
        if is_blank(text) {
            continue;
        }
        let mut reply_status = ReplyStatus::Pending;
        let mut reply_preview = None;
        let mut last_assistant: Option<(&Option<String>, &Option<String>)> = None;
        let mut last_failed: Option<&Option<String>> = None;
        let mut last_text = "";
        let mut stopped = false;
        let mut shared_images = 0usize;
        let mut touched: Vec<&str> = Vec::new();
        let mut has_later_turn = false;
        for next in &entries[index + 1..] {
            if next.is_turn_boundary() {
                has_later_turn = true;
                break;
            }
            match next {
                BotEntry::FailedTurn { error_message } => {
                    last_failed = Some(error_message);
                    stopped = false;
                }
                BotEntry::SharedImage => shared_images += 1,
                BotEntry::File { path } => touched.push(path),
                BotEntry::ToolResult { status } => {
                    if status.as_deref() == Some("stopped") {
                        stopped = true;
                    }
                }
                BotEntry::Assistant { text, stop_reason, error_message } => {
                    last_assistant = Some((stop_reason, error_message));
                    stopped = stop_reason.as_deref() == Some("aborted");
                    let trimmed = trim(text);
                    if !trimmed.is_empty() && !is_silent_reply(trimmed) {
                        last_text = text;
                    }
                }
                _ => {}
            }
        }
        let assistant_failed = last_assistant.is_some_and(|(reason, error)| {
            reason.as_deref() == Some("error") || error.as_deref().is_some_and(|e| !e.is_empty())
        });
        if last_failed.is_some() || assistant_failed {
            reply_status = ReplyStatus::Failed;
            let source = non_empty_trim(last_failed.and_then(Option::as_deref))
                .or_else(|| non_empty_trim(Some(last_text)))
                .or_else(|| non_empty_trim(last_assistant.and_then(|(_, error)| error.as_deref())))
                .unwrap_or(BOT_FAILED_TURN_TEXT);
            let formatted = format_history_reply_preview(source);
            if !formatted.is_empty() {
                reply_preview = Some(formatted);
            }
        } else if !last_text.is_empty() {
            reply_status = ReplyStatus::Answered;
            reply_preview = Some(format_history_reply_preview(last_text));
        } else if stopped {
            reply_status = ReplyStatus::Stopped;
        } else if shared_images > 0 {
            reply_status = ReplyStatus::Answered;
            reply_preview = Some(if shared_images == 1 {
                "Shared an image".to_owned()
            } else {
                format!("Shared {shared_images} images")
            });
        } else if !touched.is_empty() {
            reply_status = ReplyStatus::Answered;
            reply_preview = Some(if touched.len() == 1 {
                format!("Updated {}", touched[0])
            } else {
                format!("Updated {} files", touched.len())
            });
        } else if has_later_turn {
            reply_status = ReplyStatus::None;
        }
        result.push(HistoryEntry {
            id: id.clone(),
            prompt: text.clone(),
            prompt_preview: format_history_prompt_preview(text),
            reply_preview,
            reply_status,
            created_at: *at,
            time_label: None,
            attachment_count: (*image_count > 0).then_some(*image_count),
            fork_message_id: None,
        });
    }
    result
}

/// `resolveComposerHistoryIndex`: the selected index, or `None` while closed.
pub fn resolve_composer_history_index(entries: &[HistoryEntry], state: &HistoryState) -> Option<usize> {
    if !state.open || entries.is_empty() {
        return None;
    }
    if let Some(active) = &state.active_id
        && let Some(found) = entries.iter().position(|entry| &entry.id == active)
    {
        return Some(found);
    }
    Some(entries.len() - 1)
}

/// `reconcileComposerHistory`: keep the selection anchored when messages change.
pub fn reconcile_composer_history(entries: &[HistoryEntry], state: &HistoryState) -> HistoryState {
    if !state.open {
        return state.clone();
    }
    let Some(newest) = entries.last() else { return CLOSED_COMPOSER_HISTORY };
    if state.active_id.as_ref().is_some_and(|active| entries.iter().any(|entry| &entry.id == active)) {
        return state.clone();
    }
    HistoryState { active_id: Some(newest.id.clone()), ..state.clone() }
}

/// What changes when the messages do while history is open, or `None` when nothing does: a
/// highlighted message that is gone gives way to the newest one, and without messages the list
/// closes and the draft returns (the effect on `reconciledHistory` in `composer.tsx`).
pub fn follow_composer_history(entries: &[HistoryEntry], state: &HistoryState) -> Option<HistoryMove> {
    if !state.open {
        return None;
    }
    let next = reconcile_composer_history(entries, state);
    if !next.open {
        return Some(dismiss_composer_history(state));
    }
    if next.active_id == state.active_id {
        return None;
    }
    let text = entries.last()?.prompt.clone();
    Some(HistoryMove { state: next, text, closed: false })
}

/// `openComposerHistory`.
pub fn open_composer_history(entries: &[HistoryEntry], saved_draft: &str) -> Option<HistoryMove> {
    let newest = entries.last()?;
    Some(HistoryMove {
        state: HistoryState { open: true, active_id: Some(newest.id.clone()), saved_draft: saved_draft.to_owned() },
        text: newest.prompt.clone(),
        closed: false,
    })
}

/// `stepComposerHistoryUp`: older, clamped at the oldest.
pub fn step_composer_history_up(entries: &[HistoryEntry], state: &HistoryState) -> Option<HistoryMove> {
    let current = resolve_composer_history_index(entries, state)?;
    let next = &entries[current.saturating_sub(1)];
    Some(HistoryMove {
        state: HistoryState { active_id: Some(next.id.clone()), ..state.clone() },
        text: next.prompt.clone(),
        closed: false,
    })
}

/// `stepComposerHistoryDown`: newer; past the newest it closes and restores the draft.
pub fn step_composer_history_down(entries: &[HistoryEntry], state: &HistoryState) -> Option<HistoryMove> {
    let current = resolve_composer_history_index(entries, state)?;
    match entries.get(current + 1) {
        None => Some(HistoryMove { state: CLOSED_COMPOSER_HISTORY, text: state.saved_draft.clone(), closed: true }),
        Some(next) => Some(HistoryMove {
            state: HistoryState { active_id: Some(next.id.clone()), ..state.clone() },
            text: next.prompt.clone(),
            closed: false,
        }),
    }
}

/// `selectComposerHistoryEntry`.
pub fn select_composer_history_entry(entries: &[HistoryEntry], entry_id: &str) -> Option<HistoryMove> {
    let entry = entries.iter().find(|entry| entry.id == entry_id)?;
    Some(HistoryMove { state: CLOSED_COMPOSER_HISTORY, text: entry.prompt.clone(), closed: false })
}

/// `dismissComposerHistory`.
pub fn dismiss_composer_history(state: &HistoryState) -> HistoryMove {
    HistoryMove { state: CLOSED_COMPOSER_HISTORY, text: state.saved_draft.clone(), closed: false }
}

/// `detachComposerHistory`.
pub fn detach_composer_history() -> HistoryState {
    CLOSED_COMPOSER_HISTORY
}
