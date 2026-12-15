//! Port of `main/services/aiden-remote-bot-ux.ts` (contract revision 61).
//!
//! Projects Bot transcript settings-change, skill-proposal, lesson, and memory-tidy entries
//! onto the wire, filters approval card buttons by `bot:allowed` audience, and formats template
//! fields.

use aiden_bots::settings_changes::model::{
    BotInstructionsDiffKind, BotSettingsField, bot_instructions_diff, bot_settings_held_title,
    bot_settings_receipt_label,
};
use aiden_json::{Object, Value, json};
use aiden_remote_proto::bot::ux::{BOT_INSTRUCTIONS_MAX, BOT_SKILL_PREVIEW_MAX};
use aiden_shared::js::trim;

const DIFF_LINES_MAX: usize = 2_000;

fn clip_chars(value: &str, max: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max {
        value.to_owned()
    } else {
        let mut s: String = chars[..max.saturating_sub(1)].iter().collect();
        s.push('…');
        s
    }
}

/// `botApprovalCardForAudience(card, allowed)`: strips `scope == "always"` buttons when `!allowed`.
#[must_use]
pub fn bot_approval_card_for_audience(card: &Value, allowed: bool) -> Value {
    if allowed {
        return card.clone();
    }
    let Some(obj) = card.as_object() else {
        return card.clone();
    };
    let mut out = obj.clone();
    if let Some(buttons) = out.get_mut("buttons").and_then(Value::as_array_mut) {
        buttons.retain(|b| b.get("scope").and_then(Value::as_str) != Some("always"));
    }
    Value::Object(out)
}

/// `botTemplateFields(preset, existingBotId)`.
#[must_use]
pub fn bot_template_fields(
    version: u64,
    instructions: &str,
    sample: &[String],
    existing_bot_id: Option<&str>,
) -> Object {
    let mut out = Object::new();
    out.insert("version", Value::from(version as f64));
    out.insert("instructions", clip_chars(instructions, BOT_INSTRUCTIONS_MAX).into());
    let sample_vals: Vec<Value> = sample.iter().take(8).map(|s| clip_chars(s, 280).into()).collect();
    out.insert("sample", Value::Array(sample_vals));
    if let Some(id) = existing_bot_id
        && !id.is_empty()
    {
        out.insert("existingBotId", id.into());
    }
    out
}

/// `projectBotUxEntry(entry, id, createdAt)`.
#[must_use]
pub fn project_bot_ux_entry(entry: &Value, id: &str, created_at: Option<&str>) -> Option<Value> {
    let obj = entry.as_object()?;
    let ty = obj.get("type").and_then(Value::as_str)?;
    let mut out = Object::new();
    match ty {
        "settings_change" => {
            let change = obj.get("change")?.as_object()?;
            let mode = change.get("mode")?.as_str()?;
            let held = mode == "held";
            let fields: Vec<BotSettingsField> = change
                .get("fields")
                .and_then(Value::as_array)
                .map(|fields| {
                    let field = |name: &str| BotSettingsField::ALL.into_iter().find(|field| field.as_str() == name);
                    fields.iter().filter_map(Value::as_str).filter_map(field).collect()
                })
                .unwrap_or_default();
            let lines: Vec<Value> = change
                .get("lines")
                .and_then(Value::as_array)
                .map(|a| a.iter().take(10).filter_map(Value::as_str).map(|l| clip_chars(l, 400).into()).collect())
                .unwrap_or_default();
            let prev_raw = change.get("previousInstructions").and_then(Value::as_str);
            let prop_raw = change.get("instructions").and_then(Value::as_str);
            out.insert("type", "settings_change".into());
            out.insert("id", id.into());
            out.insert(
                "changeId",
                clip_chars(change.get("changeId").and_then(Value::as_str).unwrap_or(""), 160).into(),
            );
            out.insert("mode", mode.into());
            out.insert("status", obj.get("status").and_then(Value::as_str).unwrap_or("pending").into());
            out.insert(
                "title",
                (if held { bot_settings_held_title(&fields) } else { bot_settings_receipt_label(&fields) }).into(),
            );
            out.insert("fields", Value::Array(fields.iter().map(|field| Value::from(field.as_str())).collect()));
            out.insert("lines", Value::Array(lines));
            if held {
                let reason = change.get("heldReason").and_then(Value::as_str).unwrap_or("not_owner");
                out.insert("heldReason", reason.into());
                if let Some(p) = prop_raw {
                    out.insert("instructions", clip_chars(p, BOT_INSTRUCTIONS_MAX).into());
                }
                if let Some(prev) = prev_raw {
                    out.insert("previousInstructions", clip_chars(prev, BOT_INSTRUCTIONS_MAX).into());
                }
                if let (Some(prev), Some(prop)) = (prev_raw, prop_raw) {
                    let diff = bot_instructions_diff(prev, prop);
                    if diff.len() <= DIFF_LINES_MAX && diff.iter().all(|(_, text)| text.chars().count() <= 4_000) {
                        let line = |(kind, text): &(BotInstructionsDiffKind, String)| {
                            let kind = match kind {
                                BotInstructionsDiffKind::Same => "same",
                                BotInstructionsDiffKind::Added => "added",
                                BotInstructionsDiffKind::Removed => "removed",
                            };
                            json!({ "kind": kind, "text": text.as_str() })
                        };
                        out.insert("instructionsDiff", Value::Array(diff.iter().map(line).collect()));
                    }
                }
            }
            let undoable = change.get("undoable").and_then(Value::as_bool) != Some(false);
            out.insert("undoable", undoable.into());
        }
        "skill_proposal" => {
            let p = obj.get("proposal")?.as_object()?;
            let name_raw = clip_chars(p.get("name").and_then(Value::as_str).unwrap_or(""), 120);
            let name = Some(trim(&name_raw)).filter(|name| !name.is_empty()).unwrap_or("Skill");
            let preview_raw = p.get("preview").and_then(Value::as_str).unwrap_or("");
            out.insert("type", "skill_proposal".into());
            out.insert("id", id.into());
            out.insert("proposalId", p.get("proposalId").and_then(Value::as_str).unwrap_or("").into());
            out.insert("name", name.into());
            out.insert(
                "description",
                clip_chars(p.get("description").and_then(Value::as_str).unwrap_or(""), 400).into(),
            );
            if let Some(r) = p.get("reason").and_then(Value::as_str).map(trim).filter(|s| !s.is_empty()) {
                out.insert("reason", clip_chars(r, 400).into());
            }
            out.insert("update", (p.get("update").and_then(Value::as_bool) == Some(true)).into());
            out.insert("preview", clip_chars(preview_raw, BOT_SKILL_PREVIEW_MAX).into());
            if preview_raw.chars().count() > BOT_SKILL_PREVIEW_MAX {
                out.insert("previewTruncated", true.into());
            }
            out.insert("status", obj.get("status").and_then(Value::as_str).unwrap_or("pending").into());
        }
        "lesson_proposal" | "lesson_learned" => {
            let l = obj.get("lesson")?.as_object()?;
            let text_raw = clip_chars(l.get("lesson").and_then(Value::as_str).unwrap_or(""), 400);
            let text = Some(trim(&text_raw)).filter(|text| !text.is_empty()).unwrap_or("Lesson");
            out.insert("type", "lesson".into());
            out.insert("id", id.into());
            out.insert("lessonId", l.get("lessonId").and_then(Value::as_str).unwrap_or("").into());
            out.insert("kind", if ty == "lesson_proposal" { "proposal" } else { "learned" }.into());
            out.insert("text", text.into());
            if let Some(rn) = l.get("routineName").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                out.insert("routineName", clip_chars(rn, 200).into());
            }
            if let Some(runs) = l.get("runs").and_then(Value::as_f64).filter(|&r| r >= 0.0) {
                out.insert("runs", Value::from(runs));
            }
            out.insert("status", obj.get("status").and_then(Value::as_str).unwrap_or("pending").into());
        }
        "memory_tidy" => {
            out.insert("type", "memory_tidy".into());
            out.insert("id", id.into());
            if let Some(cid) = obj.get("changeId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                out.insert("changeId", cid.into());
            }
        }
        _ => return None,
    }
    if let Some(at) = created_at
        && !at.is_empty()
    {
        out.insert("createdAt", at.into());
    }
    Some(Value::Object(out))
}
