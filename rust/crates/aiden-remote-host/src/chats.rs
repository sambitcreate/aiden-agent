//! The phone's chat projections and summary rows over a chat store, ported from
//! `main/services/aiden-remote-chats.ts` (`projectAidenRemoteChat`,
//! `projectAidenRemoteChatMessagesWindow`, `SafeSummaryRow`, `freezeSummaryPage` and
//! `inboxSignalFields`).
//!
//! Pure over stored chat maps: no I/O, no Rune. `aiden-remote-server`'s chat service calls
//! these, so one implementation serves every HTTP read and the desktop's own projections.

use std::collections::{HashMap, HashSet};

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;
use sha2::Digest as _;

use crate::error::{HostError, HostResult};

/// `AIDEN_REMOTE_MAX_CHAT_MESSAGES`.
pub const MAX_CHAT_MESSAGES: usize = aiden_remote_proto::MAX_CHAT_MESSAGES;
const MAX_JSON: usize = aiden_remote_proto::MAX_JSON_RESPONSE_BYTES;
const DEFAULT_WORKSPACE_ID: &str = "default";

/// `GENERATION_THINKING_LEVELS`.
const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// `SAFE_ID`: `^[A-Za-z0-9._:-]{1,128}$`.
pub fn is_safe_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn response_too_large() -> HostError {
    HostError::service(ErrorCode::PayloadTooLarge, "This response exceeds the Aiden Remote JSON limit.", 413)
}

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn str_of(object: &Object, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `new Date(at).toISOString()` for a safe, non-negative timestamp.
pub fn iso_time(at: f64) -> Option<String> {
    if !at.is_finite() || at.fract() != 0.0 || at < 0.0 || at > 9_007_199_254_740_991.0 {
        return None;
    }
    aiden_remote_proto::time::iso_millis(at as i64)
}

fn iso_of(value: Option<&Value>) -> String {
    value.and_then(Value::as_f64).and_then(iso_time).unwrap_or_default()
}

/// `boundedUnicodeScalarPrefix(value, maximum)`.
pub fn bounded_scalar_prefix(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn workspace_of(chat: &Object) -> String {
    chat.get("workspaceId").and_then(Value::as_str).unwrap_or(DEFAULT_WORKSPACE_ID).to_owned()
}

/// `APP_CONTROL_TOPICS`.
const APP_CONTROL_TOPICS: [&str; 5] = ["appearance", "memory", "web-search", "skills", "models"];
/// `REMOTE_APP_CONTROL_TOPICS`: the cards paired phones understand.
const REMOTE_APP_CONTROL_TOPICS: [&str; 4] = ["appearance", "memory", "web-search", "skills"];

fn is_app_control_id(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        (1..=128).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}

/// `parseAppControlPanels`: `None` when any card is malformed (all cards are then dropped).
fn parse_app_panels(value: Option<&Value>) -> Option<Vec<Object>> {
    let entries = value?.as_array()?;
    if entries.len() > 4 {
        return None;
    }
    let mut ids = HashSet::new();
    let mut panels = Vec::new();
    for entry in entries {
        let panel = entry.as_object()?;
        let id = panel.get("id").filter(|id| is_app_control_id(id))?.as_str()?.to_owned();
        let topic = panel.get("topic").and_then(Value::as_str)?;
        let fallback = panel.get("fallback").and_then(Value::as_str)?;
        if panel.get("version").and_then(Value::as_f64) != Some(1.0)
            || !ids.insert(id.clone())
            || !APP_CONTROL_TOPICS.contains(&topic)
            || fallback.chars().count() > 500
            || panel.get("workspaceId").is_some_and(|workspace| !is_app_control_id(workspace))
            || panel.keys().any(|key| !["version", "id", "topic", "fallback", "workspaceId"].contains(&key.as_str()))
        {
            return None;
        }
        let mut out = Object::new();
        out.insert("version", 1.0.into());
        out.insert("id", id.into());
        out.insert("topic", topic.into());
        out.insert("fallback", fallback.into());
        if let Some(workspace) =
            panel.get("workspaceId").filter(|_| panel.get("workspaceId").is_some_and(|w| !w.is_null()))
        {
            out.insert("workspaceId", workspace.clone());
        }
        panels.push(out);
    }
    Some(panels)
}

/// `parseChatInputSource`: only `"voice"` is a source.
pub fn parse_chat_input_source(value: Option<&Value>) -> Option<&'static str> {
    (value.and_then(Value::as_str) == Some("voice")).then_some("voice")
}

/// `remoteMessageText`: a follow-up notice becomes one readable line; its model-facing text
/// (which can carry fenced command output) never reaches a phone.
fn remote_message_text(message: &Object) -> String {
    if message.get("role").and_then(Value::as_str) == Some("user")
        && let Some(notice) = aiden_chats::message_fields::parse_agent_notice_v1(message.get("notice"))
    {
        let title = notice.get("title").and_then(Value::as_str).unwrap_or_default();
        let summary = notice.get("summary").and_then(Value::as_str).unwrap_or_default();
        return if summary.is_empty() { title.to_owned() } else { format!("{title}: {summary}") };
    }
    message.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// `safeSummaryMetadata(meta)`.
pub fn safe_summary_metadata(meta: &Object) -> Option<Object> {
    let workspace_id = workspace_of(meta);
    let id = meta.get("id").and_then(Value::as_str)?;
    let created = meta.get("createdAt").and_then(Value::as_f64)?;
    let updated = meta.get("updatedAt").and_then(Value::as_f64)?;
    let (created_iso, updated_iso) = (iso_ms(created)?, iso_ms(updated)?);
    if aiden_chats::contracts::chat_surface(meta) != "regular"
        || !is_safe_id(id)
        || !is_safe_id(&workspace_id)
        || updated < created
    {
        return None;
    }
    let mut row = Object::new();
    row.insert("id", id.into());
    row.insert("workspaceId", workspace_id.into());
    row.insert(
        "title",
        bounded_scalar_prefix(meta.get("title").and_then(Value::as_str).unwrap_or_default(), 1_024).into(),
    );
    row.insert("createdAt", created_iso.into());
    row.insert("updatedAt", updated_iso.into());
    row.insert("revision", aiden_chats::summary_revision::chat_summary_revision(meta).into());
    if let Some(lineage) = project_fork_lineage(meta, false) {
        row.insert("forkedFrom", lineage);
    }
    if let Some(at) = meta.get("lastAssistantAt").and_then(Value::as_f64).filter(|n| n.fract() == 0.0) {
        row.insert("lastAssistantAt", at.into());
        if let Some(seq) = meta.get("lastAssistantSequence") {
            row.insert("lastAssistantSequence", seq.clone());
        }
        if let Some(message) = meta.get("lastAssistantMessageId").and_then(Value::as_str).filter(|m| is_safe_id(m)) {
            row.insert("lastAssistantMessageId", message.into());
        }
        if meta.get("lastAssistantFailed") == Some(&Value::Bool(true)) {
            row.insert("lastAssistantFailed", true.into());
        }
    }
    Some(row)
}

/// A finite date (any sign) as ISO, like `new Date(ms).toISOString()` within range.
fn iso_ms(ms: f64) -> Option<String> {
    if !ms.is_finite() {
        return None;
    }
    aiden_remote_proto::time::iso_millis(ms.trunc() as i64)
}

/// `safeSummaryRows(metadata)`: newest first, then by id.
pub fn safe_summary_rows(metadata: &[Object]) -> Vec<Object> {
    let mut rows: Vec<Object> = metadata.iter().filter_map(safe_summary_metadata).collect();
    rows.sort_by(|left, right| {
        let updated = |o: &Object| o.get("updatedAt").and_then(Value::as_str).unwrap_or_default().to_owned();
        let id = |o: &Object| o.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        updated(right).cmp(&updated(left)).then_with(|| id(left).cmp(&id(right)))
    });
    rows
}

/// A chat's live-run times (revision 51), epoch milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RunTimes {
    /// When the run's oldest pending approval was raised, or else its oldest question.
    pub attention_since: Option<f64>,
    /// When the run started.
    pub run_started_at: Option<f64>,
}

/// Everything outside the stored index a summary row's revision-52 fields read.
pub struct SummarySignals<'a> {
    /// `isTitlePending(id)`.
    pub title_pending: &'a dyn Fn(&str) -> bool,
    /// Chats with a live run.
    pub active: &'a HashSet<String>,
    /// Chats with a pending approval.
    pub approvals: &'a HashSet<String>,
    /// Chats with a pending question.
    pub inputs: &'a HashSet<String>,
    /// The live run's times (only read for an active chat, as TS does).
    pub run_times: &'a dyn Fn(&str) -> Option<RunTimes>,
    /// The shared Inbox triage document.
    pub triage: Option<&'a aiden_chats::triage::TriageSnapshot>,
    /// The shared read markers.
    pub markers: Option<&'a aiden_shared::chat_row_state::ChatReadMarkersSnapshot>,
    /// The host's clock.
    pub now: i64,
}

/// The Inbox bucket a host reports on a summary row (`renderer/shared/inbox-state.ts`
/// `hostInboxPlacement`): the host applies no recent window and counts the row as not open.
pub fn host_inbox_placement(signals: HostInboxSignals, now: i64) -> (&'static str, f64) {
    use aiden_shared::chat_row_state::ChatRowState;
    let updated = signals.updated_at;
    let needs_you = signals.attention_since.unwrap_or(updated);
    if signals.row_state == ChatRowState::NeedsApproval || signals.row_state == ChatRowState::NeedsInput {
        return ("needs_you", needs_you);
    }
    if signals.row_state == ChatRowState::Idle && signals.failed && signals.unread {
        return ("needs_you", needs_you);
    }
    if signals.row_state == ChatRowState::Working {
        return ("working", signals.run_started_at.unwrap_or(updated));
    }
    let hold = inbox_triage_hold(signals, now);
    if hold.0 {
        return ("done", placement_ignoring_triage(signals, now).1);
    }
    if hold.1 {
        return ("snoozed", placement_ignoring_triage(signals, now).1);
    }
    placement_ignoring_triage(signals, now)
}

/// What a host knows about one of its chats (TS `HostInboxSignals`, without `attention`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HostInboxSignals {
    /// The row's state.
    pub row_state: aiden_shared::chat_row_state::ChatRowState,
    /// Output arrived after the last view.
    pub unread: bool,
    /// The newest run failed.
    pub failed: bool,
    /// The row's update time (ms).
    pub updated_at: f64,
    /// Newest assistant output (ms).
    pub last_assistant_at: Option<f64>,
    /// Oldest pending prompt (ms).
    pub attention_since: Option<f64>,
    /// Live run start (ms).
    pub run_started_at: Option<f64>,
    /// Pinned since (ms).
    pub pinned_at: Option<f64>,
    /// Marked done at (ms).
    pub done_at: Option<f64>,
    /// Snoozed until (ms).
    pub snoozed_until: Option<f64>,
}

/// `inboxTriageHold`: Done holds until newer output, Snooze until it ends.
fn inbox_triage_hold(signals: HostInboxSignals, now: i64) -> (bool, bool) {
    let done = signals.done_at.is_some_and(|done| signals.last_assistant_at.unwrap_or(f64::NEG_INFINITY) <= done);
    let snoozed = signals.snoozed_until.is_some_and(|until| until > now as f64);
    (done, snoozed)
}

/// `inboxState(..., Number.POSITIVE_INFINITY, includeTriaged)`: triage skipped, no recent window.
fn placement_ignoring_triage(signals: HostInboxSignals, _now: i64) -> (&'static str, f64) {
    use aiden_shared::chat_row_state::ChatRowState;
    let updated = signals.updated_at;
    if signals.row_state == ChatRowState::NeedsApproval || signals.row_state == ChatRowState::NeedsInput {
        return ("needs_you", signals.attention_since.unwrap_or(updated));
    }
    if signals.row_state == ChatRowState::Idle && signals.failed && signals.unread {
        return ("needs_you", signals.attention_since.unwrap_or(updated));
    }
    if signals.row_state == ChatRowState::Working {
        return ("working", signals.run_started_at.unwrap_or(updated));
    }
    if let Some(pinned) = signals.pinned_at {
        return ("pinned", pinned);
    }
    if signals.unread {
        return ("updates", signals.last_assistant_at.unwrap_or(updated));
    }
    ("earlier", updated)
}

/// `freezeSummaryPage` over metadata: `safeSummaryRows` then the live state and signals.
pub fn summarize_rows(metadata: &[Object], signals: &SummarySignals<'_>) -> Vec<Value> {
    summarize_safe_rows(safe_summary_rows(metadata), signals)
}

/// `freezeSummaryPage` over rows already through `safeSummaryRows`.
pub fn summarize_safe_rows(rows: Vec<Object>, signals: &SummarySignals<'_>) -> Vec<Value> {
    use aiden_shared::chat_row_state::{ChatRowStateSignals, chat_row_state, is_chat_unread};

    let triage_of = |chat_id: &str| {
        signals
            .triage
            .and_then(|triage| triage.chats.iter().find(|(id, _)| id == chat_id).map(|(_, entry)| entry))
            .filter(|entry| entry.revision.is_finite() && entry.revision >= 1.0)
    };
    rows.into_iter()
        .map(|mut row| {
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let last_assistant_at = row.remove("lastAssistantAt").and_then(|v| v.as_f64());
            let sequence = row.remove("lastAssistantSequence").and_then(|v| v.as_f64());
            let failed = row.remove("lastAssistantFailed") == Some(Value::Bool(true));
            let active = signals.active.contains(&id);
            let row_state = chat_row_state(ChatRowStateSignals {
                active,
                needs_approval: signals.approvals.contains(&id),
                needs_input: signals.inputs.contains(&id),
            });
            let unread = is_chat_unread(last_assistant_at, signals.markers, &id, sequence);
            let title_pending = (signals.title_pending)(&id);
            let updated_at = row.get("updatedAt").and_then(Value::as_str).and_then(parse_iso_ms);
            row.insert("titlePending", title_pending.into());
            row.insert("activity", if active { "active" } else { "idle" }.into());
            row.insert("rowState", row_state.as_str().into());
            row.insert("unread", unread.into());
            if failed {
                row.insert("lastRunFailed", true.into());
            }
            let run = if active { (signals.run_times)(&id) } else { None };
            let entry = triage_of(&id);
            // Each time the row reports, ISO, as `inboxSignalFields` lays them out.
            for (key, at) in [
                ("attentionSince", run.and_then(|r| r.attention_since)),
                ("runStartedAt", run.and_then(|r| r.run_started_at)),
                ("lastAssistantAt", last_assistant_at),
            ] {
                if let Some(iso) = at.and_then(iso_time) {
                    row.insert(key, iso.into());
                }
            }
            if let Some(entry) = entry {
                row.insert("triageRevision", entry.revision.into());
                for (key, at) in
                    [("pinnedAt", entry.pinned_at), ("doneAt", entry.done_at), ("snoozedUntil", entry.snoozed_until)]
                {
                    if let Some(iso) = at.and_then(iso_time) {
                        row.insert(key, iso.into());
                    }
                }
            }
            if let Some(updated_at) = updated_at {
                let triage_entry = entry.filter(|entry| entry.revision.is_finite() && entry.revision >= 1.0);
                let row_signals = HostInboxSignals {
                    row_state,
                    unread,
                    failed,
                    updated_at: updated_at as f64,
                    last_assistant_at: last_assistant_at.filter(|at| iso_time(*at).is_some()),
                    attention_since: run.and_then(|r| r.attention_since).filter(|at| iso_time(*at).is_some()),
                    run_started_at: run.and_then(|r| r.run_started_at).filter(|at| iso_time(*at).is_some()),
                    pinned_at: triage_entry.and_then(|entry| entry.pinned_at),
                    done_at: triage_entry.and_then(|entry| entry.done_at),
                    snoozed_until: triage_entry.and_then(|entry| entry.snoozed_until),
                };
                let (bucket, sort_at) = host_inbox_placement(row_signals, signals.now);
                if let Some(sort_iso) = iso_time(sort_at) {
                    row.insert("inboxBucket", bucket.into());
                    row.insert("inboxSortAt", sort_iso.into());
                }
            }
            Value::Object(row)
        })
        .collect()
}

/// The host feed's chat view: non-Bot summaries plus the ids of Bot-owned chats.
pub struct HostFeedChats {
    /// Every non-Bot summary (the same projection `list_summaries` serves).
    pub summaries: Vec<Value>,
    /// Chats whose surface is `bot`.
    pub bot_chat_ids: HashSet<String>,
}

/// `hostFeedChats`: transcript-free; one read of the summary index.
#[allow(clippy::too_many_arguments)]
pub fn host_feed_chats(metadata: &[Object], signals: &SummarySignals<'_>) -> HostFeedChats {
    let bot_chat_ids = metadata
        .iter()
        .filter(|meta| aiden_chats::contracts::chat_surface(meta) == "bot")
        .filter_map(|meta| meta.get("id").and_then(Value::as_str).filter(|id| is_safe_id(id)).map(str::to_owned))
        .collect();
    HostFeedChats { summaries: summarize_rows(metadata, signals), bot_chat_ids }
}

/// A stored RFC 3339 timestamp as epoch milliseconds, or `None` when unreadable.
fn parse_iso_ms(value: &str) -> Option<i64> {
    aiden_remote_proto::time::parse_rfc3339(value, "time").ok()
}
fn visible_messages(chat: &Object) -> Vec<Object> {
    chat.get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter_map(Value::as_object)
                .filter(|m| matches!(m.get("role").and_then(Value::as_str), Some("user" | "assistant")))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// `projectedAttachmentId(value)`.
pub fn projected_attachment_id(value: &str) -> String {
    if (1..=256).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        value.to_owned()
    } else {
        format!("legacy_{}", b64url(&sha2::Sha256::digest(value.as_bytes())))
    }
}

fn safe_attachment_name(value: &str) -> String {
    let normalized = value.replace('\\', "/");
    let leaf = normalized.rsplit('/').next().unwrap_or_default();
    let cleaned: String = leaf.chars().filter(|c| (*c as u32) > 0x1f && *c != '\u{7f}').take(255).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { "Attachment".to_owned() } else { cleaned.to_owned() }
}

/// `parseChatImagePlacements`: lenient, the first 40 entries, first placement per attachment.
fn parse_chat_image_placements(value: Option<&Value>) -> HashMap<String, String> {
    fn is_id(value: Option<&Value>) -> Option<&str> {
        value.and_then(Value::as_str).filter(|id| (1..=256).contains(&id.len()))
    }
    let mut placements = HashMap::new();
    for entry in value.and_then(Value::as_array).map(|entries| &entries[..entries.len().min(40)]).unwrap_or_default() {
        if let (Some(attachment), Some(call)) = (is_id(entry.get("attachmentId")), is_id(entry.get("toolCallId"))) {
            placements.entry(attachment.to_owned()).or_insert_with(|| call.to_owned());
        }
    }
    placements
}

/// `withInferredImagePlacements(timeline, attachments, placements)`: the shared aiden-chats port
/// (desktop transcript and Remote projection use the same pairing rule).
fn with_inferred_image_placements(
    timeline: Option<&Value>,
    attachments: &[Value],
    placements: HashMap<String, String>,
) -> HashMap<String, String> {
    let pairs: Vec<(String, String)> = placements.into_iter().collect();
    aiden_chats::with_inferred_image_placements(timeline, attachments, &pairs).into_iter().collect()
}

fn is_visual_tool_call_id(value: &str) -> bool {
    value.strip_prefix("call-").is_some_and(|digits| {
        !digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

fn project_attachments(message: &Object) -> Vec<Value> {
    let attachments =
        aiden_chats::message_fields::safe_stored_attachments(message.get("attachments")).unwrap_or_default();
    // `assistantImagePlacements` (contract revision 44): the call that produced each assistant image.
    let placements = (message.get("role").and_then(Value::as_str) == Some("assistant")).then(|| {
        let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
        let timeline = stored_timeline(message, content);
        with_inferred_image_placements(
            timeline.as_ref(),
            &attachments,
            parse_chat_image_placements(message.get("imagePlacements")),
        )
    });
    attachments
        .iter()
        .filter_map(Value::as_object)
        .map(|a| {
            let kind = a.get("kind").and_then(Value::as_str).unwrap_or("file");
            let mime = a.get("mimeType").and_then(Value::as_str).unwrap_or_default();
            let mime_ok = (1..=120).contains(&mime.len()) && mime.bytes().all(|b| (0x21..=0x7e).contains(&b));
            let mut out = Object::new();
            out.insert("id", projected_attachment_id(a.get("id").and_then(Value::as_str).unwrap_or_default()).into());
            out.insert("name", safe_attachment_name(a.get("name").and_then(Value::as_str).unwrap_or_default()).into());
            out.insert(
                "mimeType",
                if mime_ok {
                    mime.to_owned()
                } else if kind == "image" {
                    "image/unknown".to_owned()
                } else {
                    "text/plain".to_owned()
                }
                .into(),
            );
            out.insert("kind", kind.into());
            out.insert("size", a.get("size").cloned().unwrap_or(Value::from(0.0)));
            let id = a.get("id").and_then(Value::as_str).unwrap_or_default();
            if let Some(call) = placements.as_ref().filter(|_| kind == "image").and_then(|placed| placed.get(id))
                && is_visual_tool_call_id(call)
            {
                out.insert("toolCallId", call.as_str().into());
            }
            Value::Object(out)
        })
        .collect()
}

fn html_artifacts(message: &Object) -> Vec<(String, String)> {
    message
        .get("htmlArtifacts")
        .and_then(Value::as_array)
        .map(|artifacts| {
            artifacts
                .iter()
                .filter_map(|a| Some((a.get("mediaId")?.as_str()?.to_owned(), a.get("title")?.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn visual_title(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded = bounded_scalar_prefix(&collapsed, 120);
    let trimmed = bounded.trim();
    if trimmed.is_empty() { "Visual".to_owned() } else { trimmed.to_owned() }
}

fn is_visual_id(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `projectMessageVisuals`: each inline visual with the snapshot attachment showing it (revision
/// 28), the call that drew it and its layout, in reply order. The tree, data and saved state stay
/// on the host.
fn project_visuals(message: &Object, attachments: &[Value]) -> Vec<Value> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    let attachment_ids: HashSet<&str> =
        attachments.iter().filter_map(|attachment| attachment.get("id").and_then(Value::as_str)).collect();
    let mut snapshots: HashMap<String, String> = HashMap::new();
    if let Some(refs) = aiden_genui_core::visual_snapshots::parse_visual_snapshots(
        message.get("visualSnapshots").unwrap_or(&Value::Null),
    ) {
        for reference in refs {
            let projected = projected_attachment_id(&reference.attachment_id);
            if attachment_ids.contains(projected.as_str()) {
                snapshots.insert(reference.visual_id, projected);
            }
        }
    }
    let placements: HashMap<String, aiden_genui_core::placements::HtmlArtifactPlacementV1> =
        aiden_genui_core::placements::parse_html_artifact_placements(
            message.get("htmlArtifactPlacements").unwrap_or(&Value::Null),
        )
        .unwrap_or_default()
        .into_iter()
        .map(|placement| (placement.media_id.clone(), placement))
        .collect();
    let mut visuals: Vec<Value> = Vec::new();
    let mut seen = HashSet::new();
    for (id, title) in html_artifacts(message) {
        if !is_visual_id(&id) || !seen.insert(id.clone()) {
            continue;
        }
        let mut out = Object::new();
        out.insert("id", id.as_str().into());
        out.insert("kind", "html".into());
        out.insert("title", visual_title(&title).as_str().into());
        let placement = placements.get(&id);
        if let Some(placement) = placement.filter(|placement| is_visual_tool_call_id(&placement.tool_call_id)) {
            out.insert("toolCallId", placement.tool_call_id.as_str().into());
        }
        if let Some(snapshot) = snapshots.get(&id) {
            out.insert("snapshotAttachmentId", snapshot.as_str().into());
        }
        if placement.is_some_and(|placement| placement.layout.as_deref() == Some("wide")) {
            out.insert("layout", "wide".into());
        }
        visuals.push(Value::Object(out));
    }
    if let Some(list) =
        aiden_genui_core::aiden_ui::parse_chat_ui_visuals(message.get("uiVisuals").unwrap_or(&Value::Null))
    {
        for visual in list {
            if !is_visual_id(&visual.id) || !seen.insert(visual.id.clone()) {
                continue;
            }
            let mut out = Object::new();
            out.insert("id", visual.id.as_str().into());
            out.insert("kind", "ui".into());
            out.insert("title", visual_title(&visual.title).as_str().into());
            if let Some(call) = visual.tool_call_id.as_deref().filter(|call| is_visual_tool_call_id(call)) {
                out.insert("toolCallId", call.into());
            }
            let fallback = bounded_scalar_prefix(visual.fallback_text.trim(), 4_000);
            let fallback = fallback.trim();
            if !fallback.is_empty() {
                out.insert("fallbackText", fallback.into());
            }
            if let Some(snapshot) = snapshots.get(&visual.id) {
                out.insert("snapshotAttachmentId", snapshot.as_str().into());
            }
            if visual.layout.as_deref() == Some("wide") {
                out.insert("layout", "wide".into());
            }
            visuals.push(Value::Object(out));
        }
    }
    // Reply order: the order their tool calls ran in, when the timeline knows it.
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    let order: HashMap<String, usize> = stored_timeline(message, content)
        .and_then(|timeline| timeline.get("steps").and_then(Value::as_array).cloned())
        .map(|steps| {
            steps
                .iter()
                .enumerate()
                .filter(|(_, step)| step.get("kind").and_then(Value::as_str) == Some("tool"))
                .filter_map(|(index, step)| Some((step.get("toolCallId")?.as_str()?.to_owned(), index)))
                .collect()
        })
        .unwrap_or_default();
    let mut keyed: Vec<(usize, usize, Value)> = visuals
        .into_iter()
        .enumerate()
        .map(|(index, visual)| {
            let at = visual
                .get("toolCallId")
                .and_then(Value::as_str)
                .and_then(|call| order.get(call).copied())
                .unwrap_or(usize::MAX);
            (at, index, visual)
        })
        .collect();
    keyed.sort_by_key(|(at, index, _)| (*at, *index));
    keyed.into_iter().take(40).map(|(_, _, visual)| visual).collect()
}

fn stored_timeline(message: &Object, content: &str) -> Option<Value> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    aiden_generation_core::timeline::parse_generation_timeline_value(
        message.get("timeline")?,
        Some(utf16_len(content) as f64),
        None,
        &crate::recaps::HostRecaps,
    )
}

/// One visual a message's capped projection lists, with what its phone viewer document is built from.
#[derive(Debug, Clone)]
pub enum MessageVisual {
    /// An HTML artifact; its markup is read from the artifact store.
    Html {
        /// Projected title.
        title: String,
        /// `"wide"`, when the visual is.
        layout: Option<String>,
    },
    /// A native Aiden UI visual.
    Ui {
        /// Projected title.
        title: String,
        /// `"wide"`, when the visual is.
        layout: Option<String>,
        /// The stored visual.
        visual: Box<aiden_genui_core::aiden_ui::ChatUiVisualV1>,
    },
}

/// `messageMayHoldVisual` and then `projectMessageVisuals`: the visual `visual_id` names in this
/// message, or `None` when its capped projection does not list it.
pub fn message_visual(message: &Object, visual_id: &str) -> Option<MessageVisual> {
    let holds = |key: &str, id: &str| {
        message
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|entries| entries.iter().any(|entry| entry.get(id).and_then(Value::as_str) == Some(visual_id)))
    };
    if message.get("role").and_then(Value::as_str) != Some("assistant")
        || !(holds("htmlArtifacts", "mediaId") || holds("uiVisuals", "id"))
    {
        return None;
    }
    let projected = project_visuals(message, &project_attachments(message))
        .into_iter()
        .find(|visual| visual.get("id").and_then(Value::as_str) == Some(visual_id))?;
    let title = projected.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
    let layout = projected.get("layout").and_then(Value::as_str).map(str::to_owned);
    if projected.get("kind").and_then(Value::as_str) == Some("html") {
        return Some(MessageVisual::Html { title, layout });
    }
    let visual = aiden_genui_core::aiden_ui::parse_chat_ui_visuals(message.get("uiVisuals")?)?
        .into_iter()
        .find(|visual| visual.id == visual_id)?;
    Some(MessageVisual::Ui { title, layout, visual: Box::new(visual) })
}

/// `visualSnapshotImages(visual, attachments)` as the viewer's `(id, mimeType, data)` entries.
pub fn message_visual_images(
    visual: &aiden_genui_core::aiden_ui::ChatUiVisualV1,
    attachments: &[Value],
) -> Vec<(String, String, String)> {
    let text = |record: &Object, key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
    let attachments: Vec<aiden_genui_core::snapshot_core::SnapshotAttachment> = attachments
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|record| {
            Some(aiden_genui_core::snapshot_core::SnapshotAttachment {
                id: text(record, "id")?,
                name: text(record, "name").unwrap_or_default(),
                mime_type: text(record, "mimeType")?,
                kind: text(record, "kind")?,
                size: record.get("size").and_then(Value::as_f64).unwrap_or(0.0) as u64,
                data: text(record, "data").filter(|data| !data.is_empty()),
            })
        })
        .collect();
    aiden_genui_core::snapshot_core::visual_snapshot_images(visual, Some(&attachments))
        .into_iter()
        .filter_map(|image| Some((image.id, image.mime_type, image.data?)))
        .collect()
}

/// Whether a tool step of this message's own stored timeline saved the browser recording.
pub fn message_names_recording(message: &Object, recording_id: &str) -> bool {
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    message
        .get("timeline")
        .and_then(|timeline| {
            aiden_generation_core::timeline::parse_generation_timeline_value(
                timeline,
                Some(utf16_len(content) as f64),
                None,
                &crate::recaps::HostRecaps,
            )
        })
        .as_ref()
        .and_then(|timeline| timeline.get("steps"))
        .and_then(Value::as_array)
        .is_some_and(|steps| {
            steps.iter().any(|step| {
                step.get("kind").and_then(Value::as_str) == Some("tool")
                    && step.get("recording").and_then(|recording| recording.get("id")).and_then(Value::as_str)
                        == Some(recording_id)
            })
        })
}

/// `projectMessageOutcome`: a stored provider failure first (the phone's failure card), then a
/// failed or cancelled timeline.
fn project_outcome(message: &Object, content: &str) -> Option<Value> {
    if let Some(failure) = aiden_shared::provider_failure::parse_provider_failure_v1(message.get("providerFailure")) {
        return Some(aiden_json::json!({
            "status": "failed",
            "category": failure.category.as_str(),
            "attempts": f64::from(failure.attempts),
            "retryExhausted": failure.retry_exhausted,
        }));
    }
    let status = stored_timeline(message, content)?.get("status").and_then(Value::as_str).map(str::to_owned)?;
    matches!(status.as_str(), "failed" | "cancelled").then(|| aiden_json::json!({ "status": status.as_str() }))
}

fn without_thinking_offsets(timeline: &Value) -> Value {
    let mut timeline = timeline.clone();
    if let Some(steps) = timeline.as_object_mut().and_then(|t| t.get_mut("steps")).and_then(Value::as_array_mut) {
        for step in steps.iter_mut().filter_map(Value::as_object_mut) {
            if step.get("kind").and_then(Value::as_str) == Some("thinking") {
                step.remove("reasoningStartOffset");
                step.remove("reasoningEndOffset");
            }
        }
    }
    timeline
}

fn message_reasoning(chat: &Object, message: &Object) -> Option<String> {
    let reasoning = message.get("reasoning").and_then(Value::as_str)?;
    (!chat.contains_key("botId")
        && message.get("role").and_then(Value::as_str) == Some("assistant")
        && !reasoning.is_empty()
        && utf16_len(reasoning) <= 100_000)
        .then(|| reasoning.to_owned())
}

/// `projectMessage(chat, message)`.
pub fn project_message(chat: &Object, message: &Object) -> Object {
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    let attachments = project_attachments(message);
    let visuals = project_visuals(message, &attachments);
    let all_panels = parse_app_panels(message.get("appPanels"));
    let phone_panels: Vec<Object> = all_panels
        .iter()
        .flatten()
        .filter(|panel| {
            panel.get("topic").and_then(Value::as_str).is_some_and(|topic| REMOTE_APP_CONTROL_TOPICS.contains(&topic))
        })
        .cloned()
        .collect();
    let text_only: Vec<&str> = all_panels
        .iter()
        .flatten()
        .filter(|panel| {
            !panel.get("topic").and_then(Value::as_str).is_some_and(|topic| REMOTE_APP_CONTROL_TOPICS.contains(&topic))
        })
        .filter_map(|panel| panel.get("fallback").and_then(Value::as_str))
        .collect();
    let joined = std::iter::once(remote_message_text(message))
        .chain(text_only.into_iter().map(str::to_owned))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let text = bounded_scalar_prefix(&joined, 200_000);
    let reasoning = message_reasoning(chat, message);
    let outcome = project_outcome(message, content);
    let stored = stored_timeline(message, content);
    let public = stored.map(|t| if reasoning.is_none() { without_thinking_offsets(&t) } else { t });
    let timeline = public.and_then(|t| {
        aiden_generation_core::timeline::parse_generation_timeline_value(
            &t,
            Some(utf16_len(&text) as f64),
            Some(reasoning.as_deref().map_or(0, utf16_len) as f64),
            &crate::recaps::HostRecaps,
        )
    });
    let mut out = Object::new();
    out.insert("id", message.get("id").cloned().unwrap_or(Value::from("")));
    out.insert("role", message.get("role").cloned().unwrap_or(Value::from("user")));
    out.insert("text", text.into());
    if let Some(reasoning) = reasoning {
        out.insert("reasoning", reasoning.into());
    }
    out.insert("createdAt", iso_of(message.get("createdAt")).into());
    if !attachments.is_empty() {
        out.insert("attachments", Value::Array(attachments));
    }
    if !phone_panels.is_empty() {
        out.insert("appPanels", Value::Array(phone_panels.into_iter().map(Value::Object).collect()));
    }
    // Revision 75: a Bot's chat never shows a card about the whole app.
    if !aiden_app_proposals::belongs_to_bot(chat)
        && message.get("role").and_then(Value::as_str) == Some("assistant")
        && let Some(refs) = message.get("appProposals").and_then(aiden_app_proposals::parse_proposal_refs)
    {
        out.insert(
            "appProposals",
            refs.iter().map(aiden_app_proposals::ProposalRef::to_value).collect::<Vec<_>>().into(),
        );
    }
    let artifacts = html_artifacts(message);
    if !artifacts.is_empty() {
        out.insert(
            "htmlArtifacts",
            Value::Array(
                artifacts
                    .iter()
                    .map(|(id, title)| aiden_json::json!({ "id": id.as_str(), "title": title.as_str() }))
                    .collect(),
            ),
        );
    }
    if !visuals.is_empty() {
        out.insert("visuals", Value::Array(visuals));
    }
    if let Some(outcome) = outcome {
        out.insert("outcome", outcome);
    }
    if let Some(timeline) = timeline {
        out.insert("timeline", timeline);
    }
    if message.get("role").and_then(Value::as_str) == Some("user")
        && !message.contains_key("notice")
        && let Some(source) = parse_chat_input_source(message.get("inputSource"))
    {
        out.insert("inputSource", source.into());
    }
    out
}

fn null_or(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

/// `chatRevision(chat)`: `rev_` + base64url(sha256) of the visible JSON.
pub fn chat_revision(chat: &Object) -> String {
    let provider = str_of(chat, "providerId");
    let model = str_of(chat, "model");
    let has_selection = provider.is_some() && model.is_some();
    let mut visible = Object::new();
    if let Some(lineage) = project_fork_lineage(chat, true) {
        visible.insert("forkedFrom", lineage);
    }
    visible.insert("id", chat.get("id").cloned().unwrap_or(Value::Null));
    visible.insert("workspaceId", workspace_of(chat).into());
    if let Some(bot) = chat.get("botId") {
        visible.insert("botId", bot.clone());
    }
    visible.insert("title", chat.get("title").cloned().unwrap_or(Value::Null));
    visible.insert("providerId", if has_selection { provider.map(Value::from) } else { None }.unwrap_or(Value::Null));
    visible.insert("model", if has_selection { model.map(Value::from) } else { None }.unwrap_or(Value::Null));
    if has_selection
        && !chat.contains_key("botId")
        && chat.get("thinkingLevel").and_then(Value::as_str).is_some_and(|l| THINKING_LEVELS.contains(&l))
        && let Some(level) = chat.get("thinkingLevel")
    {
        visible.insert("thinkingLevel", level.clone());
    }
    visible.insert("createdAt", chat.get("createdAt").cloned().unwrap_or(Value::Null));
    visible.insert("updatedAt", chat.get("updatedAt").cloned().unwrap_or(Value::Null));
    let messages = visible_messages(chat)
        .iter()
        .map(|message| {
            let content = remote_message_text(message);
            let mut m = Object::new();
            m.insert("id", message.get("id").cloned().unwrap_or(Value::Null));
            m.insert("role", message.get("role").cloned().unwrap_or(Value::Null));
            m.insert("content", content.as_str().into());
            m.insert("reasoning", null_or(message_reasoning(chat, message).map(Value::from)));
            m.insert("createdAt", message.get("createdAt").cloned().unwrap_or(Value::Null));
            let attachments = project_attachments(message);
            m.insert("attachments", Value::Array(attachments.clone()));
            m.insert(
                "htmlArtifacts",
                Value::Array(
                    html_artifacts(message)
                        .iter()
                        .map(|(id, title)| aiden_json::json!({ "id": id.as_str(), "title": title.as_str() }))
                        .collect(),
                ),
            );
            m.insert("visuals", Value::Array(project_visuals(message, &attachments)));
            m.insert("outcome", null_or(project_outcome(message, &content)));
            m.insert("timeline", null_or(stored_timeline(message, &content)));
            Value::Object(m)
        })
        .collect();
    visible.insert("messages", Value::Array(messages));
    let digest = sha2::Sha256::digest(aiden_json::to_string(&Value::Object(visible)).as_bytes());
    format!("rev_{}", b64url(&digest))
}

/// `requireRevision`: a chat or summary revision is a valid optimistic-concurrency token.
pub fn revision_matches(expected: &str, chat: &Object) -> bool {
    expected == aiden_chats::summary_revision::chat_summary_revision(chat) || expected == chat_revision(chat)
}

/// `projectChatHeader(chat, options, middle, afterTimestamps)` into `out`.
fn insert_header(
    out: &mut Object,
    chat: &Object,
    middle: Option<(&str, Value)>,
    after: Option<(&str, Value)>,
    title_pending: bool,
) {
    out.insert("workspaceId", workspace_of(chat).into());
    if let Some(bot) = chat.get("botId") {
        out.insert("botId", bot.clone());
    }
    out.insert(
        "title",
        bounded_scalar_prefix(chat.get("title").and_then(Value::as_str).unwrap_or_default(), 1_024).into(),
    );
    if let (Some(provider), Some(model)) = (str_of(chat, "providerId"), str_of(chat, "model")) {
        out.insert("providerId", provider.into());
        out.insert("modelId", model.into());
        if !chat.contains_key("botId")
            && let Some(level) =
                chat.get("thinkingLevel").and_then(Value::as_str).filter(|l| THINKING_LEVELS.contains(l))
        {
            out.insert("thinkingLevel", level.into());
        }
    }
    if let Some((key, value)) = middle {
        out.insert(key, value);
    }
    out.insert("createdAt", iso_of(chat.get("createdAt")).into());
    out.insert("updatedAt", iso_of(chat.get("updatedAt")).into());
    if let Some((key, value)) = after {
        out.insert(key, value);
    }
    if title_pending {
        out.insert("titlePending", true.into());
    }
    if let Some(lineage) = project_fork_lineage(chat, true) {
        out.insert("forkedFrom", lineage);
    }
}

/// `FORK_SUMMARY_FAILURES` (`chat-fork-error.ts`): Aiden's own failure lines, safe to show as
/// they are. Any other failure text (a provider error) is replaced by the generic line.
pub const FORK_SUMMARY_FAILURES: [&str; 9] = [
    "The summary could not be generated.",
    "Summary cancelled.",
    "Summarizing stopped before it finished.",
    "The original chat is no longer available.",
    "The original chat has no model to summarize with.",
    "The fork point is no longer in the original chat.",
    "Nothing happened after this point to summarize.",
    "The original chat's model is unavailable.",
    "The model returned an empty summary.",
];

/// `projectForkLineage(chat, includeSummary)`: the lineage a paired device may see; a damaged
/// lineage (or a Bot chat's) is omitted. A summary never carries host files or provider errors.
pub fn project_fork_lineage(chat: &Object, include_summary: bool) -> Option<Value> {
    if chat.contains_key("botId") {
        return None;
    }
    let lineage = aiden_chats::contracts::parse_chat_fork_lineage_v1(chat.get("forkedFrom")?)?;
    let chat_id = lineage.get("chatId").and_then(Value::as_str).filter(|id| is_safe_id(id))?;
    let message_id = lineage.get("messageId").and_then(Value::as_str).filter(|id| is_safe_id(id))?;
    let at = iso_time(lineage.get("at").and_then(Value::as_f64)?)?;
    let mut out = Object::new();
    out.insert("chatId", chat_id.into());
    out.insert("messageId", message_id.into());
    out.insert("position", lineage.get("position").cloned().unwrap_or(Value::Null));
    out.insert("at", at.into());
    if include_summary && let Some(summary) = lineage.get("summary") {
        let text = |key: &str| summary.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
        let state = text("state").unwrap_or_default();
        let mut projected = Object::new();
        projected.insert("state", state.into());
        projected.insert("afterMessageId", text("afterMessageId").unwrap_or_default().into());
        if let Some(focus) = text("instructions") {
            projected.insert("focus", focus.into());
        }
        if let Some(body) = text("text") {
            projected.insert("text", body.into());
        }
        if state == "failed" {
            let error = text("error").filter(|error| FORK_SUMMARY_FAILURES.contains(error));
            projected.insert("error", error.unwrap_or(FORK_SUMMARY_FAILURES[0]).into());
        }
        out.insert("summary", Value::Object(projected));
    }
    Some(Value::Object(out))
}

fn json_len(value: &Value) -> usize {
    aiden_json::to_string(value).len()
}

fn safe_projection_error() -> HostError {
    HostError::service(ErrorCode::InternalError, "Aiden could not safely project this chat.", 500)
}

fn without_reasoning(message: &mut Value) {
    let Some(object) = message.as_object_mut() else { return };
    if object.remove("reasoning").is_some()
        && let Some(timeline) = object.get("timeline").map(without_thinking_offsets)
    {
        object.insert("timeline", timeline);
    }
}

/// `projectAidenRemoteChat(chat)`.
pub fn project_chat(chat: &Object) -> HostResult<Value> {
    project_chat_with(chat, false)
}

/// `projectAidenRemoteChat(chat, { titlePending })`.
pub fn project_chat_with(chat: &Object, title_pending: bool) -> HostResult<Value> {
    project_chat_at(chat, title_pending, &chat_revision(chat))
}

/// [`project_chat_with`] with the [`chat_revision`] the caller already computed
/// (`precomputedRevision`).
pub fn project_chat_at(chat: &Object, title_pending: bool, revision: &str) -> HostResult<Value> {
    let visible = visible_messages(chat);
    if visible.len() > aiden_remote_proto::MAX_CHAT_MESSAGES {
        return Err(HostError::service(
            ErrorCode::PayloadTooLarge,
            "This chat exceeds the Aiden Remote message limit.",
            413,
        ));
    }
    // A lone UTF-16 surrogate is not well-formed text (`boundedText(…, wellFormed)`); its UTF-8
    // view would silently read as U+FFFD, so it fails closed instead.
    let ill_formed = |value: Option<&Value>| matches!(value, Some(Value::String(s)) if s.has_lone_surrogates());
    if ill_formed(chat.get("title"))
        || visible
            .iter()
            .any(|m| ill_formed(m.get("content")) || ill_formed(m.get("reasoning")) || ill_formed(m.get("id")))
    {
        return Err(safe_projection_error());
    }
    let messages: Vec<Value> = visible.iter().map(|m| Value::Object(project_message(chat, m))).collect();
    let mut out = Object::new();
    out.insert("id", chat.get("id").cloned().ok_or_else(safe_projection_error)?);
    insert_header(
        &mut out,
        chat,
        Some(("messages", Value::Array(messages))),
        Some(("revision", revision.into())),
        title_pending,
    );
    let mut projection = Value::Object(out);
    let mut bytes = json_len(&projection);
    if bytes > MAX_JSON
        && let Some(messages) =
            projection.as_object_mut().and_then(|p| p.get_mut("messages")).and_then(Value::as_array_mut)
    {
        for message in messages.iter_mut().rev() {
            if bytes <= MAX_JSON {
                break;
            }
            if message.get("reasoning").is_none() {
                continue;
            }
            let before = json_len(message);
            without_reasoning(message);
            bytes -= before - json_len(message);
        }
    }
    if bytes > MAX_JSON {
        return Err(response_too_large());
    }
    // `parseAidenRemoteChatProjection`: a stored field the contract cannot carry fails closed
    // with a bounded error that never echoes it.
    aiden_remote_proto::dto::parse_chat_projection(&projection).map_err(|_| safe_projection_error())?;
    // The TS parser also bounds the selection (`providerId` 256, `modelId` 512 UTF-16 units),
    // which `parse_chat_projection` does not yet check.
    let within = |key: &str, maximum: usize| {
        projection.get(key).and_then(Value::as_str).is_none_or(|v| (1..=maximum).contains(&utf16_len(v)))
    };
    if !within("providerId", 256) || !within("modelId", 512) {
        return Err(safe_projection_error());
    }
    Ok(projection)
}

/// `projectAidenRemoteChatMessagesWindow(chat, input)`.
pub fn project_messages_window(chat: &Object, before: Option<&str>, limit: u32) -> HostResult<Value> {
    project_messages_window_with(chat, before, limit, false)
}

/// `projectAidenRemoteChatMessagesWindow(chat, input, { titlePending })`.
pub fn project_messages_window_with(
    chat: &Object,
    before: Option<&str>,
    limit: u32,
    title_pending: bool,
) -> HostResult<Value> {
    let end = messages_window_end(chat, before)?;
    project_messages_window_at(chat, end, limit, title_pending, &chat_revision(chat))
}

/// `resolveMessagesWindowCursor(chat, before)`: where the window ends in the visible messages. An
/// anchor that left the chat is a conflict, whatever the client already holds.
pub fn messages_window_end(chat: &Object, before: Option<&str>) -> HostResult<usize> {
    let visible = visible_messages(chat);
    let Some(before) = before else { return Ok(visible.len()) };
    visible.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(before)).ok_or_else(|| {
        HostError::service(
            ErrorCode::RevisionConflict,
            "That message is no longer in this chat. Reload the newest window.",
            409,
        )
    })
}

/// What a chat read's `ETag` depends on besides the stored chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatReadInputs<'a> {
    /// The chat's title is still being written.
    pub title_pending: bool,
    /// The window's anchor and size; `None` reads the whole chat.
    pub window: Option<(Option<&'a str>, u32)>,
    /// The device reads structured chat panels.
    pub app_controls: bool,
    /// The device reads structured proposal cards.
    pub app_proposals: bool,
}

/// `chatReadEtag`: a weak `ETag` of the chat's revision and the read's inputs, so an unchanged
/// chat answers `304` without projecting or serializing its messages.
pub fn chat_read_etag(chat: &Object, revision: &str, inputs: ChatReadInputs<'_>) -> String {
    /// Bump when the projected shape changes without a contract revision bump.
    const CHAT_READ_PROJECTION_SCHEMA: &str = "chat:v2";
    let flag = |on: bool| if on { "1" } else { "0" };
    let messages = chat.get("messages").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    // The revision does not cover cards, which can change without a new message.
    let field = |message: &Value, name: &str| message.get(name).cloned().unwrap_or(Value::Null);
    let cards: Vec<Value> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.get("appPanels").is_some() || message.get("appProposals").is_some())
        .map(|(index, message)| {
            aiden_json::json!([
                index as f64,
                field(message, "id"),
                field(message, "appPanels"),
                field(message, "appProposals")
            ])
        })
        .collect();
    let cards = if cards.is_empty() {
        "0".to_owned()
    } else {
        b64url(&crate::util::sha256(aiden_json::to_string(&Value::Array(cards)).as_bytes()))
    };
    let (before, limit) = match inputs.window {
        None => ("", "all".to_owned()),
        Some((before, limit)) => (before.unwrap_or_default(), limit.to_string()),
    };
    let composite = [
        CHAT_READ_PROJECTION_SCHEMA,
        &format!("p{}", aiden_remote_proto::PROTOCOL_VERSION),
        &format!("r{}", aiden_remote_proto::CONTRACT_REVISION),
        revision,
        flag(inputs.title_pending),
        before,
        &limit,
        flag(inputs.app_controls),
        flag(inputs.app_proposals),
        &cards,
    ]
    .join(":");
    format!("W/\"{}\"", b64url(&crate::util::sha256(composite.as_bytes())))
}

/// [`project_messages_window_with`] at the end [`messages_window_end`] resolved, with the
/// [`chat_revision`] the caller already computed.
pub fn project_messages_window_at(
    chat: &Object,
    end: usize,
    limit: u32,
    title_pending: bool,
    revision: &str,
) -> HostResult<Value> {
    let visible = visible_messages(chat);
    let end = end.min(visible.len());
    let mut first = end.saturating_sub(limit as usize);
    let mut messages: Vec<Value> =
        visible[first..end].iter().map(|m| Value::Object(project_message(chat, m))).collect();
    let build = |messages: Vec<Value>, has_older: bool| -> Value {
        let mut out = Object::new();
        out.insert("chatId", chat.get("id").cloned().unwrap_or(Value::Null));
        out.insert("revision", revision.into());
        out.insert("messages", Value::Array(messages));
        out.insert("hasOlder", has_older.into());
        insert_header(&mut out, chat, None, None, title_pending);
        Value::Object(out)
    };
    let mut bytes = json_len(&build(messages.clone(), first > 0));
    let mut dropped = 0usize;
    let has_older = first > 0;
    while bytes > MAX_JSON && dropped + 1 < messages.len() {
        bytes -= json_len(&messages[dropped]) + 1;
        if dropped == 0 && !has_older {
            bytes -= 1;
        }
        dropped += 1;
    }
    if dropped > 0 {
        messages.drain(..dropped);
        first += dropped;
    }
    let mut window = build(messages, first > 0);
    if json_len(&window) > MAX_JSON
        && let Some(first_message) = window
            .as_object_mut()
            .and_then(|w| w.get_mut("messages"))
            .and_then(Value::as_array_mut)
            .and_then(|m| m.first_mut())
    {
        without_reasoning(first_message);
    }
    if json_len(&window) > MAX_JSON {
        return Err(HostError::service(
            ErrorCode::PayloadTooLarge,
            "This message exceeds the Aiden Remote JSON limit.",
            413,
        ));
    }
    if let Some(object) = window.as_object_mut() {
        object.insert("hasOlder", (first > 0).into());
    }
    Ok(window)
}
