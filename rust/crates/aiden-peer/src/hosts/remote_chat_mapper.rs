//! 1:1 Rust port of `renderer/lib/hosts/remote-chat-mapper.ts`.

use std::collections::BTreeSet;

use aiden_generation_core::recaps::InstalledRecaps;
use aiden_generation_core::timeline::parse_generation_timeline;
use aiden_json::Value as AidenValue;
use aiden_protocol::{AgentStep, Attachment, AttachmentKind, ChatMessage, ChatRole, Extra, GenerationTimeline};
use aiden_shared::provider_failure::{PROVIDER_FAILURE_VERSION, ProviderFailureV1, parse_provider_failure_v1};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hosts::host_chat_adapter::HostTurnModel;

/// One `GET /chats/{chatId}/messages` page, mapped. Messages are oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteMessagesWindow {
    pub chat_id: String,
    pub revision: String,
    pub messages: Vec<ChatMessage>,
    pub has_older: bool,
    pub model: Option<HostTurnModel>,
}

/// The paged transcript of one open remote chat.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTranscript {
    pub chat_id: String,
    pub revision: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub has_older: bool,
    pub model: Option<HostTurnModel>,
}

/// Mapped remote chat shell metadata (without transcript messages).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteMappedChat {
    pub id: String,
    pub title: String,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub messages: Vec<ChatMessage>,
}

const MAX_REMOTE_VISUAL_LINES: usize = 400;
const MAX_HTML_ARTIFACT_TITLE_CHARS: usize = 120;
const AIDEN_UI_FALLBACK_CHARS: usize = 4_000;
const AIDEN_UI_PER_CHAT: usize = 12;
const AIDEN_UI_CATALOG_VERSION: &str = "1";

fn parse_rfc3339_millis(s: &str) -> Option<f64> {
    let dt = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    let ms = dt.unix_timestamp_nanos() / 1_000_000;
    Some(ms as f64)
}

fn is_hidden_visual_char(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x0000..=0x0008
            | 0x000B..=0x001F
            | 0x007F..=0x009F
            | 0x061C
            | 0x200B
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x2069
            | 0xFEFF
            | 0xFFF9..=0xFFFB
    )
}

fn clean_prefix(raw: &str, max_utf16_units: usize, collapse_ws: bool) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    let mut in_ws = false;
    for ch in raw.chars() {
        if is_hidden_visual_char(ch) {
            continue;
        }
        if collapse_ws && ch.is_whitespace() {
            if !in_ws {
                if units + 1 > max_utf16_units {
                    break;
                }
                out.push(' ');
                units += 1;
                in_ws = true;
            }
            continue;
        }
        in_ws = false;
        let ch_units = ch.len_utf16();
        if units + ch_units > max_utf16_units {
            break;
        }
        out.push(ch);
        units += ch_units;
    }
    out
}

fn clip_utf16_units(s: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in s.chars() {
        let u = ch.len_utf16();
        if units + u > max_units {
            break;
        }
        out.push(ch);
        units += u;
    }
    out
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn remote_visual_title(value: Option<&Value>) -> String {
    let raw = value.and_then(Value::as_str).unwrap_or("");
    let cleaned = clean_prefix(raw, MAX_HTML_ARTIFACT_TITLE_CHARS + 2, true);
    let title = cleaned.trim();
    if title.is_empty() {
        return "Visual".to_owned();
    }
    if utf16_len(title) > MAX_HTML_ARTIFACT_TITLE_CHARS {
        let clipped = clip_utf16_units(title, MAX_HTML_ARTIFACT_TITLE_CHARS - 1);
        format!("{}…", clipped.trim_end())
    } else {
        title.to_owned()
    }
}

fn is_valid_call_id(id: &str, max_digits: usize) -> bool {
    let Some(rest) = id.strip_prefix("call-") else { return false };
    !rest.is_empty()
        && rest.len() <= max_digits
        && rest.as_bytes()[0] != b'0'
        && rest.bytes().all(|b| b.is_ascii_digit())
}

fn map_remote_text_visual(value: &Value) -> Option<AidenValue> {
    let input = value.as_object()?;
    if input.get("kind").and_then(Value::as_str) != Some("ui") || input.get("snapshotAttachmentId").is_some() {
        return None;
    }
    let id = input.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    let raw = input.get("fallbackText").and_then(Value::as_str)?;
    let cleaned = clean_prefix(raw, AIDEN_UI_FALLBACK_CHARS, false).replace(['\u{2028}', '\u{2029}'], " ");
    let clipped = clip_utf16_units(&cleaned, AIDEN_UI_FALLBACK_CHARS);
    let fallback_text = clipped.trim();
    if fallback_text.is_empty() {
        return None;
    }
    let lines: Vec<&str> = fallback_text.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let shown: Vec<String> = if lines.len() > MAX_REMOTE_VISUAL_LINES {
        let mut head: Vec<String> = lines[..MAX_REMOTE_VISUAL_LINES - 1].iter().map(|s| (*s).to_owned()).collect();
        head.push(lines[MAX_REMOTE_VISUAL_LINES - 1..].join(" "));
        head
    } else {
        lines.into_iter().map(str::to_owned).collect()
    };
    let title = remote_visual_title(input.get("title"));
    let children: Vec<Value> = shown
        .iter()
        .enumerate()
        .map(|(idx, line)| {
            serde_json::json!({
                "t": "Text",
                "k": format!("0.{idx}"),
                "c": [{ "t": "#text", "k": format!("0.{idx}.0"), "s": line }]
            })
        })
        .collect();
    let tree = serde_json::json!({
        "t": "Visual",
        "k": "0",
        "p": { "title": { "op": "lit", "v": title } },
        "c": children
    });
    let mut visual = Map::new();
    visual.insert("version".into(), Value::from(1));
    visual.insert("kind".into(), Value::from("ui"));
    visual.insert("id".into(), Value::from(id));
    if let Some(tool_call_id) = input.get("toolCallId").and_then(Value::as_str)
        && is_valid_call_id(tool_call_id, 9)
    {
        visual.insert("toolCallId".into(), Value::from(tool_call_id));
    }
    visual.insert("title".into(), Value::from(title));
    visual.insert("catalogVersion".into(), Value::from(AIDEN_UI_CATALOG_VERSION));
    visual.insert("tree".into(), tree);
    visual.insert("fallbackText".into(), Value::from(fallback_text));
    if input.get("layout").and_then(Value::as_str) == Some("wide") {
        visual.insert("layout".into(), Value::from("wide"));
    }
    serde_to_aiden_value(&Value::Object(visual))
}

fn serde_to_aiden_value(v: &Value) -> Option<AidenValue> {
    let s = serde_json::to_string(v).ok()?;
    aiden_json::parse(&s).ok()
}

fn map_attachment(value: &Value) -> Option<Attachment> {
    let input = value.as_object()?;
    let id = input.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let name = input.get("name")?.as_str()?;
    let mime_type = input.get("mimeType")?.as_str()?;
    if mime_type.is_empty() {
        return None;
    }
    let kind = match input.get("kind")?.as_str()? {
        "image" => AttachmentKind::Image,
        "text" => AttachmentKind::Text,
        _ => return None,
    };
    let size = input.get("size")?.as_f64()?;
    if !size.is_finite() || size < 0.0 || size.fract() != 0.0 || size > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(Attachment {
        id: id.to_owned(),
        name: name.into(),
        mime_type: mime_type.to_owned(),
        kind,
        size,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: None,
        extra: Extra::default(),
    })
}

fn map_outcome(value: Option<&Value>) -> Option<ProviderFailureV1> {
    let outcome = value?.as_object()?;
    if outcome.get("status").and_then(Value::as_str) != Some("failed") {
        return None;
    }
    let candidate = serde_json::json!({
        "version": PROVIDER_FAILURE_VERSION,
        "category": outcome.get("category").cloned().unwrap_or(Value::Null),
        "attempts": outcome.get("attempts").cloned().unwrap_or(Value::Null),
        "retryExhausted": outcome.get("retryExhausted").cloned().unwrap_or(Value::Null),
    });
    let aiden_val = serde_to_aiden_value(&candidate)?;
    parse_provider_failure_v1(Some(&aiden_val))
}

/// Drops browser recording recaps that live only on the host computer (`withoutHostLocalRecaps`).
pub fn without_host_local_recaps(mut timeline: GenerationTimeline) -> GenerationTimeline {
    for step in &mut timeline.steps {
        if let AgentStep::Tool(tool) = step {
            tool.extra.shift_remove("recording");
        }
    }
    timeline
}

/// Maps one projected message (`mapRemoteMessage`); returns `None` for unreadable rows.
pub fn map_remote_message(value: &Value) -> Option<ChatMessage> {
    let input = value.as_object()?;
    let id = input.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let role = match input.get("role")?.as_str()? {
        "user" => ChatRole::User,
        "assistant" => ChatRole::Assistant,
        _ => return None,
    };
    let content = input.get("text")?.as_str()?;
    let created_at = parse_rfc3339_millis(input.get("createdAt")?.as_str()?)?;

    let mut message = ChatMessage {
        id: id.to_owned(),
        role,
        content: content.into(),
        created_at,
        model: None,
        reasoning: None,
        provider_failure: None,
        attachments: None,
        skill: None,
        hook_blocked: None,
        timeline: None,
        turn_stats: None,
        extra: Extra::default(),
    };

    let reasoning = input.get("reasoning").and_then(Value::as_str).filter(|s| !s.is_empty());
    if role == ChatRole::Assistant
        && let Some(r) = reasoning
    {
        message.reasoning = Some(r.into());
    }

    if let Some(arr) = input.get("attachments").and_then(Value::as_array) {
        let mut attachments = Vec::new();
        let mut placements = Vec::new();
        for item in arr {
            let Some(att) = map_attachment(item) else { continue };
            if role == ChatRole::Assistant
                && att.kind == AttachmentKind::Image
                && let Some(tc) = item.as_object().and_then(|o| o.get("toolCallId")).and_then(Value::as_str)
                && tc.len() <= 128
                && is_valid_call_id(tc, 123)
            {
                placements.push(serde_json::json!({ "attachmentId": att.id, "toolCallId": tc }));
            }
            attachments.push(att);
        }
        if !attachments.is_empty() {
            message.attachments = Some(attachments);
        }
        if !placements.is_empty()
            && let Some(v) = serde_to_aiden_value(&Value::Array(placements))
        {
            message.extra.insert("imagePlacements".to_owned(), v);
        }
    }

    if role == ChatRole::User && input.get("inputSource").and_then(Value::as_str) == Some("voice") {
        message.extra.insert("inputSource".to_owned(), AidenValue::from("voice"));
    }

    if let Some(failure) = map_outcome(input.get("outcome")) {
        message.provider_failure = Some(failure.to_value());
    }

    if role == ChatRole::Assistant {
        if let Some(tl_raw) = input.get("timeline")
            && let Some(tl_aiden) = serde_to_aiden_value(tl_raw)
            && let Some(tl) = parse_generation_timeline(
                &tl_aiden,
                Some(utf16_len(content) as f64),
                Some(reasoning.map(utf16_len).unwrap_or(0) as f64),
                &InstalledRecaps,
            )
        {
            message.timeline = Some(without_host_local_recaps(tl));
        }

        if let Some(arr) = input.get("visuals").and_then(Value::as_array) {
            let mut visuals = Vec::new();
            let mut seen = BTreeSet::new();
            for item in arr.iter().take(AIDEN_UI_PER_CHAT) {
                let Some(vis) = map_remote_text_visual(item) else { continue };
                let Some(vis_id) = vis.get("id").and_then(AidenValue::as_str) else { continue };
                if seen.insert(vis_id.to_owned()) {
                    visuals.push(vis);
                }
            }
            if !visuals.is_empty() {
                message.extra.insert("uiVisuals".to_owned(), AidenValue::Array(visuals));
            }
        }
    }

    Some(message)
}

/// Validates and maps a messages window (`mapRemoteMessagesWindow`).
pub fn map_remote_messages_window(value: &Value) -> Result<RemoteMessagesWindow, String> {
    let input = value.as_object().ok_or_else(|| "That computer returned an unreadable transcript page.".to_owned())?;
    let chat_id = input
        .get("chatId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "That computer returned an unreadable transcript page.".to_owned())?;
    let revision = input
        .get("revision")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "That computer returned an unreadable transcript page.".to_owned())?;
    let raw_messages = input
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "That computer returned an unreadable transcript page.".to_owned())?;
    let has_older = input
        .get("hasOlder")
        .and_then(Value::as_bool)
        .ok_or_else(|| "That computer returned an unreadable transcript page.".to_owned())?;
    let provider_id = input.get("providerId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let model_id = input.get("modelId").and_then(Value::as_str).filter(|s| !s.is_empty());
    let model = match (provider_id, model_id) {
        (Some(p), Some(m)) => Some(HostTurnModel { provider_id: p.to_owned(), model_id: m.to_owned() }),
        _ => None,
    };
    Ok(RemoteMessagesWindow {
        chat_id: chat_id.to_owned(),
        revision: revision.to_owned(),
        messages: raw_messages.iter().filter_map(map_remote_message).collect(),
        has_older,
        model,
    })
}

/// Maps a remote chat projection or summary row (`mapRemoteChat`).
pub fn map_remote_chat(value: &Value) -> Option<RemoteMappedChat> {
    let input = value.as_object()?;
    let id = input.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let created_at = input.get("createdAt").and_then(Value::as_str).and_then(parse_rfc3339_millis).unwrap_or(0.0);
    let updated_at =
        input.get("updatedAt").and_then(Value::as_str).and_then(parse_rfc3339_millis).unwrap_or(created_at);
    let title = input
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Remote chat")
        .to_owned();
    let workspace_id = input.get("workspaceId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let bot_id = input.get("botId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(RemoteMappedChat {
        id: id.to_owned(),
        title,
        created_at,
        updated_at,
        workspace_id,
        bot_id,
        messages: Vec::new(),
    })
}

pub fn empty_remote_transcript(chat_id: impl Into<String>) -> RemoteTranscript {
    RemoteTranscript { chat_id: chat_id.into(), revision: None, messages: Vec::new(), has_older: false, model: None }
}

/// Applies a fresh newest window (`mergeNewestWindow`).
pub fn merge_newest_window(current: &RemoteTranscript, window: RemoteMessagesWindow) -> RemoteTranscript {
    let Some(first) = window.messages.first() else {
        return RemoteTranscript {
            chat_id: window.chat_id,
            revision: Some(window.revision),
            messages: Vec::new(),
            has_older: false,
            model: window.model,
        };
    };
    let overlap = current.messages.iter().position(|m| m.id == first.id);
    match overlap {
        Some(idx) if idx > 0 && window.has_older => {
            let latest_ids: BTreeSet<&str> = window.messages.iter().map(|m| m.id.as_str()).collect();
            let mut combined: Vec<ChatMessage> =
                current.messages[..idx].iter().filter(|m| !latest_ids.contains(m.id.as_str())).cloned().collect();
            combined.extend(window.messages);
            RemoteTranscript {
                chat_id: window.chat_id,
                revision: Some(window.revision),
                messages: combined,
                has_older: current.has_older,
                model: window.model,
            }
        }
        _ => RemoteTranscript {
            chat_id: window.chat_id,
            revision: Some(window.revision),
            messages: window.messages,
            has_older: window.has_older,
            model: window.model,
        },
    }
}

/// Prepends an older page (`mergeOlderWindow`).
pub fn merge_older_window(current: &RemoteTranscript, window: RemoteMessagesWindow) -> RemoteTranscript {
    let known: BTreeSet<&str> = current.messages.iter().map(|m| m.id.as_str()).collect();
    let mut combined: Vec<ChatMessage> =
        window.messages.into_iter().filter(|m| !known.contains(m.id.as_str())).collect();
    combined.extend(current.messages.iter().cloned());
    RemoteTranscript {
        chat_id: current.chat_id.clone(),
        revision: current.revision.clone().or(Some(window.revision)),
        messages: combined,
        has_older: window.has_older,
        model: current.model.clone().or(window.model),
    }
}
