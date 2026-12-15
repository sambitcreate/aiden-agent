//! Revision 61 Bot UX parsers (`main/services/aiden-remote-bot-ux.ts`).

use aiden_json::{Object, Value};

use crate::bot::{has_own, parse_bot_preset_list};
use crate::error::{ProtoError, fail};

/// `BOT_SETTINGS_FIELDS`.
pub const BOT_SETTINGS_FIELDS: [&str; 4] = ["name", "purpose", "instructions", "avatar"];
/// `BOT_SETTINGS_CHANGE_STATUSES`.
pub const BOT_SETTINGS_CHANGE_STATUSES: [&str; 6] =
    ["pending", "restored", "undo_refused", "applied", "edited", "dismissed"];
/// `BOT_SETTINGS_HELD_REASONS`.
pub const BOT_SETTINGS_HELD_REASONS: [&str; 3] = ["not_owner", "outside_content", "widens"];
/// `BOT_INSTRUCTIONS_MAX`.
pub const BOT_INSTRUCTIONS_MAX: usize = 32_000;
/// `AIDEN_REMOTE_BOT_SKILL_PREVIEW_MAX`.
pub const BOT_SKILL_PREVIEW_MAX: usize = 16_000;
/// `BOT_SKILL_ADD_ON_MAC_MESSAGE`.
pub const BOT_SKILL_ADD_ON_MAC_MESSAGE: &str = "This skill is too long to review here. Add it on your Mac.";
/// `AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES`.
pub const BOT_SETTINGS_CHANGE_ENTRY_TYPES: [&str; 1] = ["settings_change"];
/// `AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES`.
pub const BOT_SUGGESTION_ENTRY_TYPES: [&str; 3] = ["skill_proposal", "lesson", "memory_tidy"];
/// `BOT_SETTINGS_CHANGE_REMOTE_DECISIONS`.
pub const BOT_SETTINGS_CHANGE_REMOTE_DECISIONS: [&str; 3] = ["apply", "dismiss", "undo"];
/// `BOT_SKILL_PROPOSAL_REMOTE_DECISIONS`.
pub const BOT_SKILL_PROPOSAL_REMOTE_DECISIONS: [&str; 2] = ["add", "dismiss"];
/// `BOT_LESSON_REMOTE_DECISIONS`.
pub const BOT_LESSON_REMOTE_DECISIONS: [&str; 2] = ["keep", "dismiss"];
/// `APPROVAL_MODES`.
pub const APPROVAL_MODES: [&str; 3] = ["ask", "auto", "never"];

const DIFF_LINES_MAX: usize = 2_000;
const TEMPLATE_VERSION_MESSAGE: &str = "Template version must be a positive integer.";

// The TS module's own strict-parse helpers: `text` refuses blank words, not just empty ones.

/// `assertAllowedKeys`.
fn assert_exact_keys(obj: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match obj.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} has an unknown field: {key}.")),
        None => Ok(()),
    }
}

/// `text`.
fn bounded_text(value: Option<&Value>, label: &str, max: usize, blank: bool) -> Result<String, ProtoError> {
    let Some(text) = value.and_then(Value::as_str) else {
        return fail(format!("{label} must be a string."));
    };
    if text.chars().count() > max {
        return fail(format!("{label} is too long."));
    }
    if !blank && aiden_shared::js::trim(text).is_empty() {
        return fail(format!("{label} must not be blank."));
    }
    Ok(text.to_owned())
}

/// `member`.
fn enum_member<'a>(value: Option<&'a Value>, values: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(text) if values.contains(&text) => Ok(text),
        _ => fail(format!("{label} is not a known value.")),
    }
}

/// `bool`.
fn required_bool(value: Option<&Value>, label: &str) -> Result<bool, ProtoError> {
    value.and_then(Value::as_bool).ok_or_else(|| ProtoError::new(format!("{label} must be a boolean.")))
}

/// `list`, as its raw items.
fn list<'a>(value: Option<&'a Value>, label: &str, max: usize) -> Result<&'a [Value], ProtoError> {
    match value.and_then(Value::as_array) {
        Some(items) if items.len() <= max => Ok(items),
        _ => fail(format!("{label} must be a list of at most {max}.")),
    }
}

/// `iso`.
fn date_time_value(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let raw = bounded_text(value, label, 40, false)?;
    if !crate::time::is_js_date(&raw) {
        return fail(format!("{label} must be a date."));
    }
    Ok(raw)
}

/// `Number.isSafeInteger(value) && value >= minimum`.
fn count(value: Option<&Value>, minimum: f64, message: &str) -> Result<f64, ProtoError> {
    aiden_shared::js::safe_integer(value).filter(|n| *n >= minimum).ok_or_else(|| ProtoError::new(message))
}

fn is_entry_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_opaque_id(s: &str) -> bool {
    (1..=160).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn opaque_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    let raw = bounded_text(value, label, 160, false)?;
    if !is_opaque_id(&raw) {
        return fail(format!("{label} is invalid."));
    }
    Ok(raw)
}

/// `parseAidenRemoteBotUxEntry`.
pub fn parse_bot_ux_entry(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Bot session entry must be an object.");
    };
    let id = bounded_text(obj.get("id"), "Bot session entry id", 128, false)?;
    if !is_entry_id(&id) {
        return fail("Bot session entry id is invalid.");
    }
    let created_at = if has_own(obj, "createdAt") {
        Some(date_time_value(obj.get("createdAt"), "Bot session entry createdAt")?)
    } else {
        None
    };

    let mut out = Object::new();
    match obj.get("type").and_then(Value::as_str) {
        Some("settings_change") => {
            assert_exact_keys(
                obj,
                &[
                    "type",
                    "id",
                    "changeId",
                    "mode",
                    "status",
                    "title",
                    "fields",
                    "lines",
                    "heldReason",
                    "instructions",
                    "previousInstructions",
                    "instructionsDiff",
                    "undoable",
                    "createdAt",
                ],
                "Settings change entry",
            )?;
            let mode = enum_member(obj.get("mode"), &["applied", "held"], "Settings change mode")?;
            if mode == "applied"
                && (has_own(obj, "heldReason") || has_own(obj, "instructions") || has_own(obj, "previousInstructions"))
            {
                return fail("Only a held change carries a reason and proposed instructions.");
            }
            let fields_raw = list(obj.get("fields"), "Settings change fields", BOT_SETTINGS_FIELDS.len())?;
            let mut fields = Vec::with_capacity(fields_raw.len());
            for f in fields_raw {
                fields.push(Value::from(enum_member(Some(f), &BOT_SETTINGS_FIELDS, "Settings change field")?));
            }
            let lines_raw = list(obj.get("lines"), "Settings change lines", 10)?;
            let mut lines = Vec::with_capacity(lines_raw.len());
            for l in lines_raw {
                lines.push(Value::from(bounded_text(Some(l), "Settings change line", 400, false)?));
            }
            out.insert("type", "settings_change".into());
            out.insert("id", id.into());
            out.insert("changeId", opaque_id(obj.get("changeId"), "Settings change changeId")?.into());
            out.insert("mode", mode.into());
            out.insert(
                "status",
                enum_member(obj.get("status"), &BOT_SETTINGS_CHANGE_STATUSES, "Settings change status")?.into(),
            );
            out.insert("title", bounded_text(obj.get("title"), "Settings change title", 80, false)?.into());
            out.insert("fields", Value::Array(fields));
            out.insert("lines", Value::Array(lines));
            if has_own(obj, "heldReason") {
                out.insert(
                    "heldReason",
                    enum_member(obj.get("heldReason"), &BOT_SETTINGS_HELD_REASONS, "Settings change heldReason")?
                        .into(),
                );
            }
            if has_own(obj, "instructions") {
                out.insert(
                    "instructions",
                    bounded_text(obj.get("instructions"), "Settings change instructions", BOT_INSTRUCTIONS_MAX, true)?
                        .into(),
                );
            }
            if has_own(obj, "previousInstructions") {
                out.insert(
                    "previousInstructions",
                    bounded_text(
                        obj.get("previousInstructions"),
                        "Settings change previousInstructions",
                        BOT_INSTRUCTIONS_MAX,
                        true,
                    )?
                    .into(),
                );
            }
            if let Some(diff) = obj.get("instructionsDiff") {
                let diff_arr = list(Some(diff), "Settings change instructionsDiff", DIFF_LINES_MAX)?;
                let mut diff_out = Vec::with_capacity(diff_arr.len());
                for line in diff_arr {
                    let Some(lo) = line.as_object() else {
                        return fail("Instructions diff line must be an object.");
                    };
                    assert_exact_keys(lo, &["kind", "text"], "Instructions diff line")?;
                    let kind = enum_member(lo.get("kind"), &["same", "added", "removed"], "Instructions diff kind")?;
                    let text = bounded_text(lo.get("text"), "Instructions diff text", 4_000, true)?;
                    diff_out.push(aiden_json::json!({ "kind": kind, "text": text }));
                }
                out.insert("instructionsDiff", Value::Array(diff_out));
            }
            out.insert("undoable", required_bool(obj.get("undoable"), "Settings change undoable")?.into());
        }
        Some("skill_proposal") => {
            assert_exact_keys(
                obj,
                &[
                    "type",
                    "id",
                    "proposalId",
                    "name",
                    "description",
                    "reason",
                    "update",
                    "preview",
                    "previewTruncated",
                    "status",
                    "createdAt",
                ],
                "Skill proposal entry",
            )?;
            if has_own(obj, "previewTruncated") && obj.get("previewTruncated").and_then(Value::as_bool) != Some(true) {
                return fail("Skill proposal previewTruncated must be true when present.");
            }
            out.insert("type", "skill_proposal".into());
            out.insert("id", id.into());
            out.insert("proposalId", opaque_id(obj.get("proposalId"), "Skill proposal proposalId")?.into());
            out.insert("name", bounded_text(obj.get("name"), "Skill proposal name", 120, false)?.into());
            out.insert(
                "description",
                bounded_text(obj.get("description"), "Skill proposal description", 400, true)?.into(),
            );
            if has_own(obj, "reason") {
                out.insert("reason", bounded_text(obj.get("reason"), "Skill proposal reason", 400, false)?.into());
            }
            out.insert("update", required_bool(obj.get("update"), "Skill proposal update")?.into());
            out.insert(
                "preview",
                bounded_text(obj.get("preview"), "Skill proposal preview", BOT_SKILL_PREVIEW_MAX, true)?.into(),
            );
            if obj.get("previewTruncated").and_then(Value::as_bool) == Some(true) {
                out.insert("previewTruncated", true.into());
            }
            out.insert(
                "status",
                enum_member(obj.get("status"), &["pending", "added", "dismissed"], "Skill proposal status")?.into(),
            );
        }
        Some("lesson") => {
            assert_exact_keys(
                obj,
                &["type", "id", "lessonId", "kind", "text", "routineName", "runs", "status", "createdAt"],
                "Lesson entry",
            )?;
            out.insert("type", "lesson".into());
            out.insert("id", id.into());
            out.insert("lessonId", opaque_id(obj.get("lessonId"), "Lesson lessonId")?.into());
            out.insert("kind", enum_member(obj.get("kind"), &["proposal", "learned"], "Lesson kind")?.into());
            out.insert("text", bounded_text(obj.get("text"), "Lesson text", 400, false)?.into());
            if has_own(obj, "routineName") {
                out.insert(
                    "routineName",
                    bounded_text(obj.get("routineName"), "Lesson routineName", 200, false)?.into(),
                );
            }
            if has_own(obj, "runs") {
                out.insert("runs", count(obj.get("runs"), 0.0, "Lesson runs must be a count.")?.into());
            }
            out.insert(
                "status",
                enum_member(obj.get("status"), &["pending", "active", "dismissed", "retired"], "Lesson status")?.into(),
            );
        }
        Some("memory_tidy") => {
            assert_exact_keys(obj, &["type", "id", "changeId", "createdAt"], "Memory tidy entry")?;
            out.insert("type", "memory_tidy".into());
            out.insert("id", id.into());
            if has_own(obj, "changeId") {
                out.insert("changeId", opaque_id(obj.get("changeId"), "Memory tidy changeId")?.into());
            }
        }
        _ => return fail("Bot session entry type is not a revision-61 type."),
    }
    if let Some(at) = created_at {
        out.insert("createdAt", at.into());
    }
    Ok(Value::Object(out))
}

/// `parseBotUxDecision`.
pub fn parse_bot_ux_decision<'a>(value: &'a Value, decisions: &[&str], label: &str) -> Result<&'a str, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    assert_exact_keys(obj, &["decision"], label)?;
    enum_member(obj.get("decision"), decisions, &format!("{label} decision"))
}

/// `parseEmptyBody`.
pub fn parse_empty_body(value: &Value, label: &str) -> Result<(), ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail(format!("{label} must be an empty object."));
    };
    if !obj.is_empty() {
        return fail(format!("{label} must be an empty object."));
    }
    Ok(())
}

/// `parseAidenRemoteBotTemplateList`.
pub fn parse_bot_template_list(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Template list must be an object.");
    };
    assert_exact_keys(obj, &["presets"], "Template list")?;
    let Some(arr) = obj.get("presets").and_then(Value::as_array) else {
        return fail("Template list presets must be an array.");
    };
    let mut bases = Vec::with_capacity(arr.len());
    let mut extras = Vec::with_capacity(arr.len());
    for row in arr {
        let Some(ro) = row.as_object() else {
            return fail("Template must be an object.");
        };
        let mut base = Object::new();
        let mut extra = Object::new();
        for (k, v) in ro {
            if matches!(k.as_str(), "version" | "instructions" | "sample" | "existingBotId") {
                extra.insert(k.clone(), v.clone());
            } else {
                base.insert(k.clone(), v.clone());
            }
        }
        bases.push(Value::Object(base));
        extras.push(extra);
    }
    let parsed_bases = parse_bot_preset_list(&aiden_json::json!({ "presets": bases }))?;
    let base_arr =
        parsed_bases.get("presets").and_then(Value::as_array).ok_or_else(|| ProtoError::new("Invalid presets."))?;
    let mut out = Vec::with_capacity(base_arr.len());
    for (base, extra) in base_arr.iter().zip(extras.iter()) {
        let version = count(extra.get("version"), 1.0, TEMPLATE_VERSION_MESSAGE)?;
        let instructions =
            bounded_text(extra.get("instructions"), "Template instructions", BOT_INSTRUCTIONS_MAX, false)?;
        let sample_arr = list(extra.get("sample"), "Template sample", 8)?;
        let mut sample = Vec::with_capacity(sample_arr.len());
        for line in sample_arr {
            sample.push(Value::from(bounded_text(Some(line), "Template sample line", 280, false)?));
        }
        let mut merged = base.as_object().ok_or_else(|| ProtoError::new("Invalid preset."))?.clone();
        merged.insert("version", version.into());
        merged.insert("instructions", instructions.into());
        merged.insert("sample", Value::Array(sample));
        if has_own(extra, "existingBotId") {
            merged.insert("existingBotId", opaque_id(extra.get("existingBotId"), "Template existingBotId")?.into());
        }
        out.push(Value::Object(merged));
    }
    Ok(aiden_json::json!({ "presets": out }))
}

/// `parseAidenRemoteBotTemplateCreateRequest`.
pub fn parse_bot_template_create_request(value: &Value) -> Result<(String, u64), ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Template create request must be an object.");
    };
    assert_exact_keys(obj, &["presetId", "version"], "Template create request")?;
    let version = count(obj.get("version"), 1.0, TEMPLATE_VERSION_MESSAGE)? as u64;
    let preset_id = opaque_id(obj.get("presetId"), "Template presetId")?;
    Ok((preset_id, version))
}

/// `parseAidenRemoteApprovalModeView`.
pub fn parse_approval_mode_view(value: &Value) -> Result<Value, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Approval mode must be an object.");
    };
    assert_exact_keys(obj, &["mode", "autoAvailable"], "Approval mode")?;
    let mode = enum_member(obj.get("mode"), &APPROVAL_MODES, "Approval mode")?;
    let auto_available = required_bool(obj.get("autoAvailable"), "Approval mode autoAvailable")?;
    Ok(aiden_json::json!({ "mode": mode, "autoAvailable": auto_available }))
}

/// `parseAidenRemoteApprovalModeRequest`.
pub fn parse_approval_mode_request(value: &Value) -> Result<&str, ProtoError> {
    let Some(obj) = value.as_object() else {
        return fail("Approval mode request must be an object.");
    };
    assert_exact_keys(obj, &["mode"], "Approval mode request")?;
    enum_member(obj.get("mode"), &APPROVAL_MODES, "Approval mode")
}
