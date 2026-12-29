//! The allow-list a new message is rebuilt from before it is stored
//! (`main/services/stored-message-fields.ts`, `main/services/attachment-contract.ts`,
//! `main/services/pi-message-storage.ts`, `renderer/shared/agent-notices.ts`).
//!
//! TS rebuilds every appended message from its known fields only, so a caller can never write
//! a key the store does not understand. This module is that rebuild. Fields whose features are
//! not in v0.1 (`grabbedElements`, `appPanels`, `htmlArtifacts`, `htmlArtifactPlacements`,
//! `visualSnapshots`, `uiVisuals`) are dropped until their parsers are ported.
//! `imagePlacements` is parsed with `parseChatImagePlacements` on append and read. `subagents` is
//! parsed with a stricter stand-in for TS's identifier privacy check (see
//! [`parse_subagent_message_reference_v1`]). Both choices drop more than TS, never less.

use aiden_generation_core::recaps::InstalledRecaps;
use aiden_generation_core::timeline::parse_generation_timeline_value;
use aiden_json::{JsString, Object, Value};
use aiden_shared::assistant_turn_stats::parse_assistant_turn_stats_v1;
use aiden_shared::attachment_contract::{
    MAX_ATTACHMENTS_PER_MESSAGE, MAX_INLINE_IMAGE_BYTES, MAX_INLINE_PDF_BYTES, is_canonical_document_mime_type,
};
use aiden_shared::js::{is_safe_integer, slice_to, trim};
use aiden_shared::provider_failure::parse_provider_failure_v1;
use aiden_shared::skill_provenance::parse_skill_provenance_v1;
use aiden_shared::turn_checkpoints::parse_turn_checkpoint_summary_v1;

use crate::images::is_image_sha256;

/// `MAX_IMAGE_BYTES`.
const MAX_IMAGE_BYTES: u64 = MAX_INLINE_IMAGE_BYTES;
/// `MAX_TEXT_CHARS`.
const MAX_TEXT_CHARS: usize = 100_000;
const MAX_ATTACHMENT_ID_CHARS: usize = 256;
const MAX_ATTACHMENT_NAME_CHARS: usize = 512;
const MAX_MIME_TYPE_CHARS: usize = 128;
/// `MAX_TEXT_CHARS + "\n… [truncated]".length`.
const MAX_LEGACY_TEXT_CHARS: usize = MAX_TEXT_CHARS + 14;
/// `Math.ceil(MAX_IMAGE_BYTES / 3) * 4`.
const MAX_IMAGE_BASE64_CHARS: u64 = MAX_IMAGE_BYTES.div_ceil(3) * 4;
/// `MAX_ATTACHMENTS_PER_MESSAGE * MAX_IMAGE_BYTES`.
pub(crate) const MAX_LEGACY_ATTACHMENT_INLINE_BYTES: u64 = MAX_ATTACHMENTS_PER_MESSAGE as u64 * MAX_IMAGE_BYTES;
const MAX_IMAGE_SIDE: f64 = 65_535.0;
/// `Math.ceil(MAX_PDF_BYTES / 3) * 4`.
const MAX_PDF_BASE64_CHARS: u64 = MAX_INLINE_PDF_BYTES.div_ceil(3) * 4;

fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn base64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// `base64DecodedBytes`: the decoded length of canonical padded base64, or `None`.
fn base64_decoded_bytes(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = bytes.iter().rev().take(2).take_while(|b| **b == b'=').count();
    let body_end = bytes.len() - padding;
    if bytes[..body_end].iter().any(|b| base64_value(*b).is_none()) {
        return None;
    }
    let last = base64_value(*bytes.get(body_end.checked_sub(1)?)?)?;
    if (padding == 2 && last & 15 != 0) || (padding == 1 && last & 3 != 0) {
        return None;
    }
    Some((bytes.len() / 4 * 3 - padding) as u64)
}

/// `Buffer.from(value, "base64")`: Node's decoder skips characters outside the (standard or
/// URL-safe) alphabet, stops at the first `=`, decodes a trailing partial group, and ignores
/// non-zero trailing bits. It never fails.
pub(crate) fn node_base64_decode(value: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() / 4 * 3 + 2);
    let mut acc: u32 = 0;
    let mut n = 0u8;
    for c in value.bytes() {
        let sextet = match c {
            b'=' => break,
            b'-' => 62,
            b'_' => 63,
            c => match base64_value(c) {
                Some(v) => v,
                None => continue,
            },
        };
        acc = (acc << 6) | u32::from(sextet);
        n += 1;
        if n == 4 {
            out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]);
            acc = 0;
            n = 0;
        }
    }
    match n {
        2 => out.push((acc >> 4) as u8),
        3 => out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]),
        _ => {}
    }
    out
}

fn bounded_string(value: Option<&Value>, max: usize, allow_empty: bool) -> Option<String> {
    let s = value?.as_str()?;
    let len = js_len(s);
    if (!allow_empty && len == 0) || len > max {
        return None;
    }
    Some(s.to_owned())
}

/// `storedImageReference`.
fn stored_image_reference(attachment: &Object, size: f64) -> Option<Object> {
    let sha256 = attachment.get("sha256").and_then(Value::as_str).filter(|s| is_image_sha256(s))?;
    if size <= 0.0 {
        return None;
    }
    let side = |key: &str| {
        attachment.get(key).and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n > 0.0 && *n <= MAX_IMAGE_SIDE)
    };
    let mut out = Object::new();
    out.insert("sha256", sha256.into());
    if let (Some(width), Some(height)) = (side("width"), side("height")) {
        out.insert("width", width.into());
        out.insert("height", height.into());
    }
    Some(out)
}

/// `parseAttachment(value, index, "stored")`.
fn parse_stored_attachment(value: &Value) -> Option<Object> {
    let attachment = value.as_object()?;
    let id = bounded_string(attachment.get("id"), MAX_ATTACHMENT_ID_CHARS, false)?;
    let name = bounded_string(attachment.get("name"), MAX_ATTACHMENT_NAME_CHARS, false)?;
    let mime_type = bounded_string(attachment.get("mimeType"), MAX_MIME_TYPE_CHARS, false)?;
    let size = attachment.get("size").and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0)?;
    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("name", name.into());
    out.insert("mimeType", mime_type.clone().into());
    match attachment.get("kind").and_then(Value::as_str) {
        Some("text") => {
            let text = bounded_string(attachment.get("text"), MAX_LEGACY_TEXT_CHARS, true)?;
            out.insert("kind", "text".into());
            out.insert("size", size.into());
            out.insert("text", text.into());
            Some(out)
        }
        Some("image") => {
            out.insert("kind", "image".into());
            out.insert("size", size.into());
            let data = attachment.get("data");
            let stored = stored_image_reference(attachment, size);
            if let Some(stored) = &stored
                && data.is_none()
            {
                if !mime_type.starts_with("image/") || size > MAX_IMAGE_BYTES as f64 {
                    return None;
                }
                for (key, value) in stored.iter() {
                    out.insert(key.clone(), value.clone());
                }
                return Some(out);
            }
            let data = data?.as_str()?;
            let decoded = (data.len() as u64 <= MAX_IMAGE_BASE64_CHARS).then(|| base64_decoded_bytes(data)).flatten();
            let decoded = decoded.filter(|_| mime_type.starts_with("image/"))?;
            if decoded > MAX_IMAGE_BYTES || decoded as f64 != size {
                return None;
            }
            out.insert("data", data.into());
            if let Some(stored) = stored {
                for (key, value) in stored.iter() {
                    out.insert(key.clone(), value.clone());
                }
            }
            Some(out)
        }
        Some("document") => {
            out.insert("kind", "document".into());
            out.insert("size", size.into());
            let stored = stored_image_reference(attachment, size);
            if !is_canonical_document_mime_type(&mime_type) || size > MAX_INLINE_PDF_BYTES as f64 {
                return None;
            }
            match attachment.get("data") {
                None => {
                    stored.as_ref()?;
                }
                Some(data) => {
                    let data = data.as_str().filter(|data| data.len() as u64 <= MAX_PDF_BASE64_CHARS)?;
                    if base64_decoded_bytes(data)? as f64 != size {
                        return None;
                    }
                    out.insert("data", data.into());
                }
            }
            if let Some(sha256) = stored.as_ref().and_then(|stored| stored.get("sha256")) {
                out.insert("sha256", sha256.clone());
            }
            Some(out)
        }
        _ => None,
    }
}

/// Whether this build cannot read an attachment because a newer Aiden wrote it: a kind it does
/// not know, or a document that is not a PDF of the size it knows. It is kept in the chat file
/// ([`crate::unknown_parts`]), shown nowhere, and takes none of its neighbours with it.
pub(crate) fn is_unknown_attachment(value: &Value) -> bool {
    match value.get("kind").and_then(Value::as_str) {
        Some("image" | "text") | None => false,
        Some("document") => parse_stored_attachment(value).is_none(),
        Some(_) => true,
    }
}

/// `safeStoredAttachments`: the parsed list, or `None` when the value is absent or any part of
/// it is invalid (TS drops the whole list rather than one entry). An attachment from a newer
/// Aiden ([`is_unknown_attachment`]) is passed over.
pub fn safe_stored_attachments(value: Option<&Value>) -> Option<Vec<Value>> {
    let all = value?.as_array()?;
    let list: Vec<&Value> = all.iter().filter(|attachment| !is_unknown_attachment(attachment)).collect();
    if list.is_empty() && !all.is_empty() {
        return None;
    }
    if list.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return None;
    }
    let limit = MAX_LEGACY_ATTACHMENT_INLINE_BYTES as f64;
    let mut declared = 0.0;
    for record in list.iter().filter_map(|attachment| attachment.as_object()) {
        if !matches!(record.get("kind").and_then(Value::as_str), Some("image" | "document")) {
            continue;
        }
        let Some(size) = record.get("size").and_then(Value::as_f64).filter(|n| is_safe_integer(*n)) else {
            continue;
        };
        declared += size.max(0.0);
        if declared > limit {
            return None;
        }
    }
    let mut parsed = Vec::with_capacity(list.len());
    let mut inline = 0.0;
    for value in list {
        let attachment = parse_stored_attachment(value)?;
        inline += match attachment.get("kind").and_then(Value::as_str) {
            Some("image" | "document") => attachment.get("size").and_then(Value::as_f64).unwrap_or(0.0),
            _ => attachment.get("text").and_then(Value::as_str).map_or(0, str::len) as f64,
        };
        if inline > limit {
            return None;
        }
        parsed.push(Value::Object(attachment));
    }
    Some(parsed)
}

fn nonempty_string(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|s| !trim(s).is_empty())
}

fn optional_string(value: Option<&Value>) -> bool {
    value.is_none_or(|v| v.as_str().is_some())
}

fn finite_nonnegative(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0)
}

fn valid_json_value(value: &Value, nodes: &mut usize, depth: usize) -> bool {
    *nodes += 1;
    if *nodes > 100_000 || depth > 64 {
        return false;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => true,
        Value::Number(n) => n.is_finite(),
        Value::Array(items) => items.iter().all(|item| valid_json_value(item, nodes, depth + 1)),
        Value::Object(object) => object.values().all(|item| valid_json_value(item, nodes, depth + 1)),
    }
}

fn valid_content_block(value: &Value) -> bool {
    let Some(block) = value.as_object() else { return false };
    match block.get("type").and_then(Value::as_str) {
        Some("text") => {
            block.get("text").and_then(Value::as_str).is_some() && optional_string(block.get("textSignature"))
        }
        Some("thinking") => {
            block.get("thinking").and_then(Value::as_str).is_some()
                && optional_string(block.get("thinkingSignature"))
                && block.get("redacted").is_none_or(|r| r.as_bool().is_some())
        }
        Some("toolCall") => {
            nonempty_string(block.get("id"))
                && nonempty_string(block.get("name"))
                && block.get("arguments").is_some_and(|a| a.is_object() && valid_json_value(a, &mut 0, 0))
                && optional_string(block.get("thoughtSignature"))
        }
        _ => false,
    }
}

fn valid_usage(value: Option<&Value>) -> bool {
    let Some(usage) = value.and_then(Value::as_object) else { return false };
    let counts = ["input", "output", "cacheRead", "cacheWrite", "totalTokens"];
    if !counts.iter().all(|key| finite_nonnegative(usage.get(key)))
        || ["cacheWrite1h", "reasoning", "imageOutput"]
            .iter()
            .any(|key| usage.get(key).is_some_and(|v| !finite_nonnegative(Some(v))))
    {
        return false;
    }
    let Some(cost) = usage.get("cost").and_then(Value::as_object) else { return false };
    ["input", "output", "cacheRead", "cacheWrite", "total"].iter().all(|key| finite_nonnegative(cost.get(key)))
        && cost.get("totalFromProvider").is_none_or(|v| v.as_bool().is_some())
}

/// `parseStoredPiAssistantMessage`: Pi provenance without diagnostics or provider-authored errors.
pub fn parse_stored_pi_assistant_message(value: Option<&Value>) -> Option<Value> {
    let candidate = value?.as_object()?;
    const STOP_REASONS: [&str; 5] = ["stop", "length", "toolUse", "error", "aborted"];
    let valid = candidate.get("role").and_then(Value::as_str) == Some("assistant")
        && candidate.get("content").and_then(Value::as_array).is_some_and(|c| c.iter().all(valid_content_block))
        && nonempty_string(candidate.get("api"))
        && nonempty_string(candidate.get("provider"))
        && nonempty_string(candidate.get("model"))
        && valid_usage(candidate.get("usage"))
        && candidate.get("stopReason").and_then(Value::as_str).is_some_and(|r| STOP_REASONS.contains(&r))
        && candidate.get("timestamp").and_then(Value::as_f64).is_some_and(|t| is_safe_integer(t) && t >= 0.0)
        && optional_string(candidate.get("responseModel"))
        && optional_string(candidate.get("responseId"))
        && optional_string(candidate.get("errorMessage"));
    if !valid {
        return None;
    }
    let mut stored = candidate.clone();
    stored.remove("diagnostics");
    stored.remove("errorMessage");
    Some(Value::Object(stored))
}

/// `parseAgentNoticeV1`: the shared port (`aiden_shared::follow_through::parse_agent_notice_v1`),
/// answered as the stored JSON shape.
pub fn parse_agent_notice_v1(value: Option<&Value>) -> Option<Value> {
    aiden_shared::follow_through::parse_agent_notice_v1(value?).map(|notice| notice.to_value())
}

/// `MAX_SUBAGENT_RUNS_PER_GENERATION`.
const MAX_SUBAGENT_RUNS_PER_GENERATION: usize = 8;
/// Leading segments of well-known credential formats.
const SECRET_PREFIXES: [&str; 14] =
    ["sk", "pk", "rk", "ghp", "gho", "ghu", "ghs", "ghr", "xoxb", "xoxp", "xoxa", "akia", "aiza", "glpat"];

/// Stand-in for `isSafeSubagentIdentifier` until `sanitizeSubagentSnapshotText` (about 2,000
/// lines of secret detection) is ported with subagents in v0.4. TS refuses identifiers whose
/// separator-delimited slices look like credentials or encoded credentials. This check is
/// stricter: `[A-Za-z0-9._:-]`, at most 160 characters, no slice longer than 12 characters (a
/// UUID's longest group), and no credential prefix as the first slice.
fn is_safe_subagent_identifier(value: Option<&Value>) -> bool {
    let Some(value) = value.and_then(Value::as_str) else { return false };
    if value.is_empty() || value.len() > 160 {
        return false;
    }
    if !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')) {
        return false;
    }
    let mut slices = value.split(['.', '_', ':', '-']);
    if slices.clone().any(|slice| slice.len() > 12) {
        return false;
    }
    !slices.next().is_some_and(|first| SECRET_PREFIXES.contains(&first.to_ascii_lowercase().as_str()))
}

fn non_negative_integer(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0)
}

/// `parseSubagentMessageReferenceV1`. The enriched form (with `items`, whose labels need the
/// same privacy sanitizer) is dropped until v0.4.
pub fn parse_subagent_message_reference_v1(value: Option<&Value>) -> Option<Value> {
    let record = value?.as_object()?;
    const KEYS: [&str; 8] =
        ["version", "generationId", "runIds", "total", "completed", "failed", "timedOut", "interrupted"];
    if record.len() != KEYS.len() || !KEYS.iter().all(|key| record.contains_key(key)) {
        return None;
    }
    if record.get("version").and_then(Value::as_f64) != Some(1.0)
        || !is_safe_subagent_identifier(record.get("generationId"))
    {
        return None;
    }
    let run_ids = record.get("runIds").and_then(Value::as_array)?;
    if run_ids.is_empty()
        || run_ids.len() > MAX_SUBAGENT_RUNS_PER_GENERATION
        || !run_ids.iter().all(|id| is_safe_subagent_identifier(Some(id)))
    {
        return None;
    }
    let unique: std::collections::HashSet<&str> = run_ids.iter().filter_map(Value::as_str).collect();
    if unique.len() != run_ids.len() {
        return None;
    }
    let total = non_negative_integer(record.get("total"))?;
    let counts = ["completed", "failed", "timedOut", "interrupted"].map(|key| non_negative_integer(record.get(key)));
    let [Some(completed), Some(failed), Some(timed_out), Some(interrupted)] = counts else { return None };
    if total != run_ids.len() as f64 || completed + failed + timed_out + interrupted != total {
        return None;
    }
    let mut out = Object::new();
    out.insert("version", 1.0.into());
    for key in ["generationId", "runIds", "total", "completed", "failed", "timedOut", "interrupted"] {
        if let Some(v) = record.get(key) {
            out.insert(key, v.clone());
        }
    }
    Some(Value::Object(out))
}

/// `parseStoredAssistantProtocol(message)` plus `providerFailure`, then
/// `parseStoredMessageFields(message, { includeFromLeadChat: true })`, in TS key order, into
/// `full`.
pub fn insert_stored_message_fields(full: &mut Object, source: &Object) {
    let role = source.get("role").and_then(Value::as_str);
    let assistant = role == Some("assistant");
    let user = role == Some("user");
    let content_len = source.get("content").and_then(Value::as_str).map_or(0, js_len) as f64;
    if assistant {
        if let Some(panels) = aiden_shared::app_controls::stored_app_control_panels(source.get("appPanels")) {
            full.insert("appPanels", Value::Array(panels));
        }
        if let Some(proposals) = app_proposal_refs(source) {
            full.insert("appProposals", proposals);
        }
        if let Some(reasoning) = source.get("reasoning").filter(|r| r.as_str().is_some_and(|s| !trim(s).is_empty())) {
            full.insert("reasoning", reasoning.clone());
        }
        if let Some(pi) = parse_stored_pi_assistant_message(source.get("pi")) {
            full.insert("pi", pi);
        }
        if let Some(timeline) = source
            .get("timeline")
            .and_then(|t| parse_generation_timeline_value(t, Some(content_len), None, &InstalledRecaps))
        {
            full.insert("timeline", timeline);
        }
        if let Some(stats) = source.get("turnStats").and_then(parse_assistant_turn_stats_v1) {
            full.insert("turnStats", stats.to_value());
        }
        if let Some(checkpoint) = source.get("turnCheckpoint").and_then(parse_turn_checkpoint_summary_v1) {
            full.insert("turnCheckpoint", checkpoint);
        }
        if let Some(subagents) = parse_subagent_message_reference_v1(source.get("subagents")) {
            full.insert("subagents", subagents);
        }
        if let Some(failure) = parse_provider_failure_v1(source.get("providerFailure")) {
            full.insert("providerFailure", failure.to_value());
        }
    }
    if let Some(attachments) = safe_stored_attachments(source.get("attachments")) {
        full.insert("attachments", Value::Array(attachments));
    }
    if assistant
        && let Some(placements) = crate::image_placements::parse_chat_image_placements(source.get("imagePlacements"))
    {
        full.insert("imagePlacements", Value::Array(placements));
    }
    if assistant {
        if let Some(artifacts) = crate::generative_ui_store::parse_chat_html_artifacts(source.get("htmlArtifacts")) {
            full.insert("htmlArtifacts", Value::Array(artifacts));
            if let Some(placements) = source
                .get("htmlArtifactPlacements")
                .and_then(aiden_genui_core::placements::parse_html_artifact_placements)
            {
                full.insert(
                    "htmlArtifactPlacements",
                    Value::Array(placements.into_iter().map(|p| p.to_value()).collect()),
                );
            }
        }
        if let Some(snapshots) =
            source.get("visualSnapshots").and_then(aiden_genui_core::visual_snapshots::parse_visual_snapshots)
        {
            full.insert("visualSnapshots", Value::Array(snapshots.into_iter().map(|s| s.to_value()).collect()));
        }
        if let Some(visuals) = source.get("uiVisuals").and_then(aiden_genui_core::aiden_ui::parse_chat_ui_visuals) {
            full.insert("uiVisuals", Value::Array(visuals.into_iter().map(|v| v.to_aiden_value()).collect()));
        }
    }
    if user {
        if let Some(skill) = source.get("skill").and_then(parse_skill_provenance_v1) {
            full.insert("skill", aiden_json::json!({ "version": 1, "name": skill.name, "source": skill.source }));
        }
        let notice = parse_agent_notice_v1(source.get("notice"));
        if let Some(notice) = notice {
            full.insert("notice", notice);
        }
        if source.get("inputSource").and_then(Value::as_str) == Some("voice") {
            full.insert("inputSource", "voice".into());
        }
        // `!message.notice`: the raw value, so even a rejected notice blocks the marker.
        let raw_notice = source.get("notice").is_some_and(|n| match n {
            Value::Null | Value::Bool(false) => false,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::String(s) => s.utf16_len() > 0,
            _ => true,
        });
        if source.get("fromLeadChat") == Some(&Value::Bool(true)) && !raw_notice {
            full.insert("fromLeadChat", true.into());
        }
        if let Ok(Some(elements)) = aiden_shared::browser_element_grab::parse_grabbed_elements(
            source.get("grabbedElements"),
            aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
        ) {
            full.insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
        }
    }
}

/// `MAX_HOOK_BLOCKED_REASON_CHARS`.
const MAX_HOOK_BLOCKED_REASON_CHARS: usize = 500;

/// `parseHookBlockedPrompt(value)` (`main/services/hook-blocked-prompt.ts`): a stored mark,
/// or `None` when malformed.
pub fn parse_hook_blocked_prompt(value: Option<&Value>) -> Option<Value> {
    let reason = value?.as_object()?.get("reason")?.as_str()?;
    let trimmed = trim(reason);
    let trimmed = if trimmed.is_empty() { "A hook blocked this prompt." } else { trimmed };
    let text = JsString::from(trimmed);
    let bounded = if text.utf16_len() > MAX_HOOK_BLOCKED_REASON_CHARS {
        // `slice(0, max - 1)` in UTF-16 units, then the ellipsis.
        let mut units = slice_to(&text, MAX_HOOK_BLOCKED_REASON_CHARS - 1).to_utf16();
        units.push(0x2026);
        JsString::from_utf16(&units)
    } else {
        text
    };
    let mut mark = Object::new();
    mark.insert("reason", Value::String(bounded));
    Some(Value::Object(mark))
}

/// `parseAppProposalRefs(message.appProposals)`: the cards an assistant message shows.
fn app_proposal_refs(message: &Object) -> Option<Value> {
    let refs = aiden_app_proposals::parse_proposal_refs(message.get("appProposals")?)?;
    Some(Value::Array(refs.iter().map(aiden_app_proposals::ProposalRef::to_value).collect()))
}

/// Message fields whose TS parsers belong to features after v0.2 (the in-app browser's grabbed
/// elements; generative UI, artifacts and app panels). The read path keeps them, role-gated as
/// TS gates them, but unparsed: dropping them would destroy what the Electron app wrote into a
/// shared profile. `subagents` stays raw too, because its port is stricter than TS.
/// `imagePlacements` is parsed (`parseChatImagePlacements`), not passed through.
const ASSISTANT_PASSTHROUGH: [&str; 6] =
    ["appPanels", "htmlArtifacts", "htmlArtifactPlacements", "visualSnapshots", "imagePlacements", "uiVisuals"];

/// `readChat`'s per-message rebuild (`main/services/chat-store-core.ts`): `id`, `role`,
/// `content`, `createdAt`, `model`, then `parseStoredMessageFields(message, { includeFromLeadChat:
/// true })`, `parseStoredAssistantProtocol(message)`, `providerFailure` and `hookBlockedField`.
/// Every other key is dropped, so a field injected into a stored message never reaches a reader.
/// `provider_failure` is the already-resolved failure (with the legacy Pi fallback).
pub fn rebuild_stored_message(source: &Object, provider_failure: Option<Value>) -> Object {
    let role = source.get("role").and_then(Value::as_str);
    let assistant = role == Some("assistant");
    let user = role == Some("user");
    let mut out = Object::new();
    for key in ["id", "role", "content", "createdAt", "model"] {
        if let Some(value) = source.get(key) {
            out.insert(key, value.clone());
        }
    }
    if let Some(attachments) = safe_stored_attachments(source.get("attachments")) {
        out.insert("attachments", Value::Array(attachments));
    }
    if user
        && let Ok(Some(elements)) = aiden_shared::browser_element_grab::parse_grabbed_elements(
            source.get("grabbedElements"),
            aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
        )
    {
        out.insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
    }
    if assistant {
        for key in ASSISTANT_PASSTHROUGH {
            if key == "htmlArtifactPlacements" && !source.get("htmlArtifacts").is_some_and(js_truthy) {
                continue;
            }
            if key == "imagePlacements" {
                if let Some(placements) =
                    crate::image_placements::parse_chat_image_placements(source.get("imagePlacements"))
                {
                    out.insert(key, Value::Array(placements));
                }
                continue;
            }
            if key == "appPanels" {
                if let Some(panels) = aiden_shared::app_controls::stored_app_control_panels(source.get("appPanels")) {
                    out.insert(key, Value::Array(panels));
                }
                continue;
            }
            if key == "uiVisuals" {
                if let Some(visuals) =
                    source.get("uiVisuals").and_then(aiden_genui_core::aiden_ui::parse_chat_ui_visuals)
                {
                    out.insert(key, Value::Array(visuals.into_iter().map(|v| v.to_aiden_value()).collect()));
                }
                continue;
            }
            if key == "visualSnapshots" {
                if let Some(snapshots) =
                    source.get("visualSnapshots").and_then(aiden_genui_core::visual_snapshots::parse_visual_snapshots)
                {
                    out.insert(key, Value::Array(snapshots.into_iter().map(|s| s.to_value()).collect()));
                }
                continue;
            }
            if let Some(value) = source.get(key).filter(|v| !v.is_null()) {
                out.insert(key, value.clone());
            }
        }
        if let Some(proposals) = app_proposal_refs(source) {
            out.insert("appProposals", proposals);
        }
    }
    if user {
        if let Some(skill) = source.get("skill").and_then(parse_skill_provenance_v1) {
            out.insert("skill", aiden_json::json!({ "version": 1, "name": skill.name, "source": skill.source }));
        }
        if let Some(notice) = parse_agent_notice_v1(source.get("notice")) {
            out.insert("notice", notice);
        }
        if source.get("inputSource").and_then(Value::as_str) == Some("voice") {
            out.insert("inputSource", "voice".into());
        }
        if source.get("fromLeadChat") == Some(&Value::Bool(true)) && !source.get("notice").is_some_and(js_truthy) {
            out.insert("fromLeadChat", true.into());
        }
    }
    if assistant {
        let content_len = source.get("content").and_then(Value::as_str).map_or(0, js_len) as f64;
        if let Some(reasoning) = source.get("reasoning").filter(|r| r.as_str().is_some_and(|s| !trim(s).is_empty())) {
            out.insert("reasoning", reasoning.clone());
        }
        if let Some(pi) = parse_stored_pi_assistant_message(source.get("pi")) {
            out.insert("pi", pi);
        }
        if let Some(timeline) = source
            .get("timeline")
            .and_then(|t| parse_generation_timeline_value(t, Some(content_len), None, &InstalledRecaps))
        {
            out.insert("timeline", timeline);
        }
        if let Some(stats) = source.get("turnStats").and_then(parse_assistant_turn_stats_v1) {
            out.insert("turnStats", stats.to_value());
        }
        if let Some(checkpoint) = source.get("turnCheckpoint").and_then(parse_turn_checkpoint_summary_v1) {
            out.insert("turnCheckpoint", checkpoint);
        }
        if let Some(subagents) = source.get("subagents").filter(|v| !v.is_null()) {
            out.insert("subagents", subagents.clone());
        }
        if let Some(failure) = provider_failure {
            out.insert("providerFailure", failure);
        }
    }
    if user && let Some(mark) = parse_hook_blocked_prompt(source.get("hookBlocked")) {
        out.insert("hookBlocked", mark);
    }
    out
}

/// JS truthiness of a JSON value.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::String(s) => s.utf16_len() > 0,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_base64_matches_buffer_from() {
        // Expected bytes recorded from Node's `Buffer.from(x, "base64")`.
        let hex = |b: Vec<u8>| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(node_base64_decode("YQ")), "61");
        assert_eq!(hex(node_base64_decode("YR")), "61");
        assert_eq!(hex(node_base64_decode("Y")), "");
        assert_eq!(hex(node_base64_decode("YWJj!!!ZA")), "61626364");
        assert_eq!(hex(node_base64_decode("YQ==YQ==")), "61");
        assert_eq!(hex(node_base64_decode("!!!not base64!!!")), "9e8b5b6ac7ba");
        assert_eq!(hex(node_base64_decode("YW Jj\nZA")), "61626364");
        assert_eq!(hex(node_base64_decode("a-_b")), "6befdb");
        assert_eq!(hex(node_base64_decode("YWJjZA=x")), "61626364");
    }

    /// Pi 1.8 adds `usage.imageOutput` and `cost.totalFromProvider`; a stored reply keeps both.
    #[test]
    fn stored_usage_keeps_image_tokens_and_the_providers_own_total() {
        let message = |usage_extra: &str, cost_extra: &str| {
            aiden_json::parse(&format!(
                r#"{{"role":"assistant","content":[],"api":"openai-completions","provider":"openrouter","model":"m",
                "usage":{{"input":1,"output":2,"cacheRead":0,"cacheWrite":0,"totalTokens":3{usage_extra},
                "cost":{{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0.5{cost_extra}}}}},
                "stopReason":"stop","timestamp":1}}"#
            ))
            .unwrap()
        };
        let billed = message(r#","imageOutput":2"#, r#","totalFromProvider":true"#);
        assert_eq!(parse_stored_pi_assistant_message(Some(&billed)), Some(billed.clone()));
        assert!(parse_stored_pi_assistant_message(Some(&message("", ""))).is_some());
        for (usage, cost) in [(r#","imageOutput":-1"#, ""), ("", r#","totalFromProvider":"yes""#)] {
            assert_eq!(parse_stored_pi_assistant_message(Some(&message(usage, cost))), None, "{usage}{cost}");
        }
    }

    #[test]
    fn canonical_base64_lengths() {
        assert_eq!(base64_decoded_bytes("YQ=="), Some(1));
        assert_eq!(base64_decoded_bytes("YWI="), Some(2));
        assert_eq!(base64_decoded_bytes("YR=="), None);
        assert_eq!(base64_decoded_bytes("YQ"), None);
        assert_eq!(base64_decoded_bytes("!!!!"), None);
    }

    #[test]
    fn notice_lines_collapse_and_cut() {
        assert_eq!(aiden_shared::follow_through::notice_line("  a\u{0007}b \n c\u{200b}d ", 80), "a b c d");
        assert_eq!(aiden_shared::follow_through::notice_line(&"x".repeat(90), 80), format!("{}…", "x".repeat(79)));
    }
}
