//! Strict IPC parameter parsers for Bot handlers.
//! Port of `main/handlers/bot-params.ts`.

use aiden_bots::capability::shared::{BotAccessUpdate, is_bounded_bot_text, parse_bot_access_update};
use aiden_bots::memory::types::{BotMemoryEdit, BotMemoryEditInput, BotMemoryTarget};
use aiden_bots::rules::types::{BotRuleBehavior, BotRuleChange, BotRulesUpdateInput};
use aiden_bots::types::{
    BOT_DESCRIPTION_CHARS, BOT_ID_CHARS, BOT_INSTRUCTIONS_CHARS, BOT_NAME_CHARS, BotCreateInput,
    BotRoutineThinkingLevel, BotUpdateInput, is_path_safe_bot_capability_id, parse_bot_avatar_appearance,
    parse_bot_chat_activity, parse_bot_interruptions,
};
use aiden_core::utf16_len;
use aiden_json::{Object, Value};
use aiden_shared::bots::access_requests::{BotAccessChoice, parse_bot_access_choice};
use aiden_shared::bots::handoffs::{BOT_HANDOFF_NOTE_MAX_CHARS, BotHandoffOutcome};
use aiden_shared::bots::util::js_trim;
use serde::{Deserialize, Serialize};

use crate::ipc::to_serde_value;

const CREATE_KEYS: &[&str] = &["avatar", "description", "instructions", "name"];
const CREATE_WITH_ACCESS_KEYS: &[&str] = &["access", "bot"];
const UPDATE_KEYS: &[&str] = &[
    "avatar",
    "description",
    "instructions",
    "name",
    "chatActivity",
    "interruptions",
    "selfWakeUps",
    "acceptsBotMessages",
    "messagesOtherBots",
    "thinkingLevel",
    "expectedRevision",
    "id",
];
const CHAT_KEYS: &[&str] = &["botId", "model", "providerId", "workspaceId"];
const ACCESS_UPDATE_KEYS: &[&str] = &["access", "botId", "expectedRevision"];
const FROM_PRESET_KEYS: &[&str] = &["access", "presetId", "version"];
const MODEL_THINKING_KEYS: &[&str] = &["botId", "providerId", "modelId"];
const BOT_SEND_KEYS: &[&str] = &["botId", "text", "requestId", "whenBusy", "attachments"];
const ANSWER_KEYS: &[&str] = &["botId", "waitId", "answer"];
const RESPONSE_KEYS: &[&str] = &["version", "promptId", "cancelled", "answers"];
const TEXT_ANSWER_KEYS: &[&str] = &["questionIndex", "kind", "answer"];
const MULTI_ANSWER_KEYS: &[&str] = &["questionIndex", "kind", "selected"];
const HANDOFF_ANSWER_KEYS: &[&str] = &["botId", "waitId", "outcome", "note"];
const HANDOFF_OPEN_KEYS: &[&str] = &["botId", "waitId"];
const ACCESS_ANSWER_KEYS: &[&str] = &["botId", "waitId", "choice"];
const MEMORY_EDIT_INPUT_KEYS: &[&str] = &["botId", "edit"];
const MEMORY_REPLACE_KEYS: &[&str] = &["kind", "target", "entryId", "text"];
const MEMORY_REMOVE_KEYS: &[&str] = &["kind", "target", "entryId"];
const MEMORY_CLEAR_KEYS: &[&str] = &["kind"];
const RULES_UPDATE_KEYS: &[&str] = &["botId", "revision", "change"];
const RULE_SET_BEHAVIOR_KEYS: &[&str] = &["type", "ruleId", "behavior"];
const RULE_ADD_CUSTOM_KEYS: &[&str] = &["type", "text", "behavior"];
const RULE_EDIT_CUSTOM_KEYS: &[&str] = &["type", "ruleId", "text", "behavior"];
const RULE_REMOVE_CUSTOM_KEYS: &[&str] = &["type", "ruleId"];

const BOT_SEND_TEXT_CHARS: usize = 100_000;
const BOT_SEND_ATTACHMENTS: usize = 20;
const BOT_SEND_IMAGE_BASE64_CHARS: usize = (8usize * 1024 * 1024 * 4).div_ceil(3) + 4;
const MEMORY_EDIT_TEXT_CHARS: usize = 4_000;
const RULE_TEXT_CHARS: usize = 1_000;

/// Ask-user-question schema constants matching `renderer/shared/ask-user-question.ts`.
pub const ASK_USER_QUESTION_VERSION: u32 = 1;
pub const ASK_USER_MAX_QUESTIONS: usize = 4;
pub const ASK_USER_MAX_OPTIONS: usize = 5;
pub const ASK_USER_MAX_LABEL_LENGTH: usize = 60;
pub const ASK_USER_MAX_CUSTOM_ANSWER_LENGTH: usize = 4_000;

/// Result type for parameter parsing.
pub type ParamResult<T> = Result<T, String>;

fn exact<'a>(value: &'a Value, keys: &[&str], label: &str) -> ParamResult<&'a Object> {
    let Some(record) = value.as_object() else {
        return Err(format!("Invalid {label}."));
    };
    if record.len() > keys.len() || !record.keys().all(|key| keys.contains(&key.as_str())) {
        return Err(format!("Invalid {label}."));
    }
    Ok(record)
}

fn text(value: Option<&Value>, label: &str, maximum: usize, optional: bool) -> ParamResult<Option<String>> {
    match value {
        None => {
            if optional {
                Ok(None)
            } else {
                Err(format!("Invalid {label}."))
            }
        }
        Some(raw) => {
            let Some(s) = raw.as_str() else {
                return Err(format!("Invalid {label}."));
            };
            if js_trim(s).is_empty() || !is_bounded_bot_text(s, maximum, false) {
                return Err(format!("Invalid {label}."));
            }
            Ok(Some(s.to_owned()))
        }
    }
}

fn is_preset_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_session_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_send_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_submission_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 15 && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_wait_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_resume_source_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    matches!(bytes[0], b'1'..=b'9') && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn is_resume_cost_receipt_id(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("cost_") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_memory_entry_id(value: &str) -> bool {
    value.len() == 16 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_rule_id(value: &str) -> bool {
    let Some((prefix, suffix)) = value.split_once('.') else {
        return false;
    };
    !prefix.is_empty()
        && prefix.len() <= 16
        && prefix.bytes().all(|b| b.is_ascii_lowercase())
        && !suffix.is_empty()
        && suffix.len() <= 64
        && suffix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_uuid_like_change_id(value: &str) -> bool {
    value.len() == 36 && value.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn is_safe_integer(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        const MAX_SAFE: i64 = 9_007_199_254_740_991;
        if (-MAX_SAFE..=MAX_SAFE).contains(&i) {
            return Some(i);
        }
    }
    None
}

fn required_text(value: Option<&Value>, label: &str, maximum: usize) -> ParamResult<String> {
    text(value, label, maximum, false)?.ok_or_else(|| format!("Invalid {label}."))
}

fn create_fields(record: &Object) -> ParamResult<BotCreateInput> {
    let avatar =
        record.get("avatar").and_then(parse_bot_avatar_appearance).ok_or_else(|| "Invalid bot avatar.".to_owned())?;
    let name = required_text(record.get("name"), "bot name", BOT_NAME_CHARS)?;
    let description = text(record.get("description"), "bot description", BOT_DESCRIPTION_CHARS, true)?;
    let instructions = required_text(record.get("instructions"), "bot instructions", BOT_INSTRUCTIONS_CHARS)?;
    Ok(BotCreateInput { name, description, instructions, avatar })
}

/// `parseBotCreate`.
pub fn parse_bot_create(value: &Value) -> ParamResult<BotCreateInput> {
    create_fields(exact(value, CREATE_KEYS, "bot creation fields")?)
}

/// Parsed input for `bots:createWithAccess`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCreateWithAccessInput {
    pub bot: BotCreateInput,
    pub access: BotAccessUpdate,
}

/// `parseBotCreateWithAccess`.
pub fn parse_bot_create_with_access(value: &Value) -> ParamResult<BotCreateWithAccessInput> {
    let record = exact(value, CREATE_WITH_ACCESS_KEYS, "bot creation fields")?;
    let bot = parse_bot_create(record.get("bot").unwrap_or(&Value::Null))?;
    let access = parse_bot_access_update(&to_serde_value(record.get("access").unwrap_or(&Value::Null)))
        .map_err(|e| e.to_string())?;
    Ok(BotCreateWithAccessInput { bot, access })
}

/// Parsed input for `bots:createFromPreset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCreateFromPresetInput {
    pub preset_id: String,
    pub version: Option<i64>,
    pub access: Option<BotAccessUpdate>,
}

/// `parseBotCreateFromPreset`.
pub fn parse_bot_create_from_preset(value: &Value) -> ParamResult<BotCreateFromPresetInput> {
    let Some(record) = value.as_object() else {
        return Err("Invalid starter Bot fields.".to_owned());
    };
    if !record.keys().all(|k| FROM_PRESET_KEYS.contains(&k.as_str())) {
        return Err("Invalid starter Bot fields.".to_owned());
    }
    let Some(preset_id) = record.get("presetId").and_then(Value::as_str).filter(|s| is_preset_id(s)) else {
        return Err("Invalid starter Bot id.".to_owned());
    };
    let version = match record.get("version") {
        None => None,
        Some(raw) => match is_safe_integer(raw) {
            Some(v) if v >= 1 => Some(v),
            _ => return Err("Invalid template version.".to_owned()),
        },
    };
    let access = match record.get("access") {
        None => None,
        Some(raw) => Some(parse_bot_access_update(&to_serde_value(raw)).map_err(|e| e.to_string())?),
    };
    Ok(BotCreateFromPresetInput { preset_id: preset_id.to_owned(), version, access })
}

/// `parseConnectionPluginId`.
pub fn parse_connection_plugin_id(value: &Value) -> ParamResult<String> {
    value.as_str().filter(|s| is_preset_id(s)).map(str::to_owned).ok_or_else(|| "Invalid connection id.".to_owned())
}

fn parse_bot_thinking_level(value: &Value) -> ParamResult<BotRoutineThinkingLevel> {
    value.as_str().and_then(BotRoutineThinkingLevel::parse).ok_or_else(|| "Invalid Bot thinking level.".to_owned())
}

fn parse_messaging_switch(value: &Value) -> ParamResult<bool> {
    value.as_bool().ok_or_else(|| "Invalid Bot messaging setting.".to_owned())
}

fn parse_self_wake_ups(value: &Value) -> ParamResult<bool> {
    value.as_bool().ok_or_else(|| "Invalid bot wake-up setting.".to_owned())
}

/// `parseBotUpdate`.
pub fn parse_bot_update(value: &Value) -> ParamResult<BotUpdateInput> {
    let record = exact(value, UPDATE_KEYS, "bot update fields")?;
    let chat_activity = match record.get("chatActivity") {
        None => None,
        Some(raw) => {
            let parsed = parse_bot_chat_activity(raw).ok_or_else(|| "Invalid bot chat activity.".to_owned())?;
            Some(parsed)
        }
    };
    let id = parse_bot_id(record.get("id").unwrap_or(&Value::Null))?;
    let expected_revision = parse_bot_revision(record.get("expectedRevision").unwrap_or(&Value::Null))?;
    let base = create_fields(record)?;
    let interruptions = match record.get("interruptions") {
        None => None,
        Some(raw) => Some(parse_bot_interruptions(raw).map_err(str::to_owned)?),
    };
    let accepts_bot_messages = match record.get("acceptsBotMessages") {
        None => None,
        Some(raw) => Some(parse_messaging_switch(raw)?),
    };
    let messages_other_bots = match record.get("messagesOtherBots") {
        None => None,
        Some(raw) => Some(parse_messaging_switch(raw)?),
    };
    let self_wake_ups = match record.get("selfWakeUps") {
        None => None,
        Some(raw) => Some(parse_self_wake_ups(raw)?),
    };
    let thinking_level = match record.get("thinkingLevel") {
        None => None,
        Some(raw) => Some(parse_bot_thinking_level(raw)?),
    };
    Ok(BotUpdateInput {
        id,
        expected_revision,
        name: base.name,
        description: base.description,
        instructions: base.instructions,
        avatar: base.avatar,
        chat_activity,
        interruptions,
        self_wake_ups,
        accepts_bot_messages,
        messages_other_bots,
        thinking_level,
    })
}

/// Parsed input for `parseBotModelThinkingLevelsInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotModelThinkingLevelsInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
}

/// `parseBotModelThinkingLevelsInput`.
pub fn parse_bot_model_thinking_levels_input(value: &Value) -> ParamResult<BotModelThinkingLevelsInput> {
    let record = exact(value, MODEL_THINKING_KEYS, "model thinking level fields")?;
    let parse_model_id = |raw: Option<&Value>| -> ParamResult<String> {
        let Some(s) = raw.and_then(Value::as_str) else {
            return Err("Invalid model id.".to_owned());
        };
        if s.is_empty() || utf16_len(s) > 256 {
            return Err("Invalid model id.".to_owned());
        }
        Ok(s.to_owned())
    };
    let bot_id = match record.get("botId") {
        None => None,
        Some(raw) => Some(parse_bot_id(raw)?),
    };
    Ok(BotModelThinkingLevelsInput {
        bot_id,
        provider_id: parse_model_id(record.get("providerId"))?,
        model_id: parse_model_id(record.get("modelId"))?,
    })
}

/// `parseBotRevision`.
pub fn parse_bot_revision(value: &Value) -> ParamResult<String> {
    value
        .as_str()
        .filter(|s| is_path_safe_bot_capability_id(s, 128))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot revision.".to_owned())
}

/// `parseBotId`.
pub fn parse_bot_id(value: &Value) -> ParamResult<String> {
    value
        .as_str()
        .filter(|s| is_path_safe_bot_capability_id(s, BOT_ID_CHARS))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot id.".to_owned())
}

/// Busy delivery mode for desktop Bot messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotSendWhenBusy {
    Steer,
    FollowUp,
}

/// Image attachment on a desktop Bot message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSendImageAttachment {
    #[serde(rename = "type")]
    pub kind: String,
    pub mime_type: String,
    pub data: String,
}

/// Parsed input for `parseBotSend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSendInput {
    pub bot_id: String,
    pub text: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_busy: Option<BotSendWhenBusy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<BotSendImageAttachment>>,
}

/// `parseBotSend`.
pub fn parse_bot_send(input: &Value) -> ParamResult<BotSendInput> {
    let Some(fields) = input.as_object() else {
        return Err("Invalid bot message fields.".to_owned());
    };
    if !fields.keys().all(|k| BOT_SEND_KEYS.contains(&k.as_str())) {
        return Err("Invalid bot message fields.".to_owned());
    }
    let Some(msg_text) = fields.get("text").and_then(Value::as_str).filter(|s| utf16_len(s) <= BOT_SEND_TEXT_CHARS)
    else {
        return Err("Invalid bot message text.".to_owned());
    };
    let Some(request_id) = fields.get("requestId").and_then(Value::as_str).filter(|s| is_send_request_id(s)) else {
        return Err("Invalid bot message request id.".to_owned());
    };
    let when_busy = match fields.get("whenBusy") {
        None => None,
        Some(raw) => match raw.as_str() {
            Some("steer") => Some(BotSendWhenBusy::Steer),
            Some("followUp") => Some(BotSendWhenBusy::FollowUp),
            _ => return Err("Invalid bot message busy mode.".to_owned()),
        },
    };
    let attachments = match fields.get("attachments") {
        None => None,
        Some(raw) => {
            let Some(list) = raw.as_array() else {
                return Err("Invalid bot message attachments.".to_owned());
            };
            if list.len() > BOT_SEND_ATTACHMENTS {
                return Err("Invalid bot message attachments.".to_owned());
            }
            let mut parsed = Vec::with_capacity(list.len());
            for item in list {
                let Some(obj) = item.as_object() else {
                    return Err("Invalid bot message attachments.".to_owned());
                };
                if !obj.keys().all(|k| matches!(k.as_str(), "type" | "mimeType" | "data")) {
                    return Err("Invalid bot message attachments.".to_owned());
                }
                let valid_type = obj.get("type").and_then(Value::as_str) == Some("image");
                let mime = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .filter(|m| matches!(*m, "image/png" | "image/jpeg" | "image/gif" | "image/webp"));
                let data = obj
                    .get("data")
                    .and_then(Value::as_str)
                    .filter(|d| !d.is_empty() && d.len() <= BOT_SEND_IMAGE_BASE64_CHARS);
                match (valid_type, mime, data) {
                    (true, Some(mime_type), Some(data)) => parsed.push(BotSendImageAttachment {
                        kind: "image".to_owned(),
                        mime_type: mime_type.to_owned(),
                        data: data.to_owned(),
                    }),
                    _ => return Err("Invalid bot message attachments.".to_owned()),
                }
            }
            Some(parsed)
        }
    };
    if js_trim(msg_text).is_empty() && attachments.as_ref().is_none_or(Vec::is_empty) {
        return Err("A bot message needs text or an image.".to_owned());
    }
    Ok(BotSendInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        text: msg_text.to_owned(),
        request_id: request_id.to_owned(),
        when_busy,
        attachments,
    })
}

/// Session action kind (`resume` or `dismiss`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSessionActionKind {
    Resume,
    Dismiss,
}

impl BotSessionActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resume => "resume",
            Self::Dismiss => "dismiss",
        }
    }
}

/// Parsed input for `parseBotSessionAction`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSessionActionInput {
    pub bot_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledge_unknown_cost: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_submission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cost_receipt_id: Option<String>,
}

/// `parseBotResumeAcknowledgement` (from `renderer/shared/bot-execution-resume.ts`).
pub fn parse_bot_resume_acknowledgement(
    acknowledge_unknown_cost: Option<&Value>,
    expected_submission_id: Option<&Value>,
    expected_cost_receipt_id: Option<&Value>,
) -> ParamResult<(Option<bool>, Option<String>, Option<String>)> {
    if acknowledge_unknown_cost.is_none() && expected_submission_id.is_none() && expected_cost_receipt_id.is_none() {
        return Ok((None, None, None));
    }
    let ack = acknowledge_unknown_cost.and_then(Value::as_bool) == Some(true);
    let sub = expected_submission_id.and_then(Value::as_str).filter(|s| is_resume_source_id(s));
    let receipt = expected_cost_receipt_id.and_then(Value::as_str).filter(|s| is_resume_cost_receipt_id(s));
    match (ack, sub, receipt) {
        (true, Some(sub), Some(receipt)) => Ok((Some(true), Some(sub.to_owned()), Some(receipt.to_owned()))),
        _ => Err("Cost acknowledgement must name the interrupted work and exact unconfirmed cost.".to_owned()),
    }
}

/// `parseBotSessionAction`.
pub fn parse_bot_session_action(input: &Value, action: BotSessionActionKind) -> ParamResult<BotSessionActionInput> {
    let action_str = action.as_str();
    let Some(fields) = input.as_object() else {
        return Err(format!("Invalid bot {action_str} fields."));
    };
    let allowed = fields.keys().all(|key| {
        key == "botId"
            || key == "requestId"
            || (action == BotSessionActionKind::Resume
                && matches!(key.as_str(), "acknowledgeUnknownCost" | "expectedSubmissionId" | "expectedCostReceiptId"))
    });
    if !allowed {
        return Err(format!("Invalid bot {action_str} fields."));
    }
    let Some(request_id) = fields.get("requestId").and_then(Value::as_str).filter(|s| is_session_request_id(s)) else {
        return Err(format!("Invalid bot {action_str} request id."));
    };
    let (acknowledge_unknown_cost, expected_submission_id, expected_cost_receipt_id) =
        parse_bot_resume_acknowledgement(
            fields.get("acknowledgeUnknownCost"),
            fields.get("expectedSubmissionId"),
            fields.get("expectedCostReceiptId"),
        )?;
    Ok(BotSessionActionInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        request_id: request_id.to_owned(),
        acknowledge_unknown_cost,
        expected_submission_id,
        expected_cost_receipt_id,
    })
}

/// Parsed input for `parseBotWithdraw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWithdrawInput {
    pub bot_id: String,
    pub submission_id: String,
}

/// `parseBotWithdraw`.
pub fn parse_bot_withdraw(input: &Value) -> ParamResult<BotWithdrawInput> {
    let Some(fields) = input.as_object() else {
        return Err("Invalid bot withdraw fields.".to_owned());
    };
    if !fields.keys().all(|k| matches!(k.as_str(), "botId" | "submissionId")) {
        return Err("Invalid bot withdraw fields.".to_owned());
    }
    let Some(submission_id) = fields.get("submissionId").and_then(Value::as_str).filter(|s| is_submission_id(s)) else {
        return Err("Invalid bot submission id.".to_owned());
    };
    Ok(BotWithdrawInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        submission_id: submission_id.to_owned(),
    })
}

/// Approval decision (`allow` or `deny`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotApprovalDecisionKind {
    Allow,
    Deny,
}

/// Approval scope (`always`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotApprovalScope {
    Always,
}

/// Parsed input for `parseBotApprovalDecision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotApprovalDecisionInput {
    pub wait_id: String,
    pub decision: BotApprovalDecisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<BotApprovalScope>,
}

/// `parseBotApprovalDecision`.
pub fn parse_bot_approval_decision(input: &Value) -> ParamResult<BotApprovalDecisionInput> {
    let Some(fields) = input.as_object() else {
        return Err("Invalid bot approval fields.".to_owned());
    };
    if !fields.keys().all(|k| matches!(k.as_str(), "waitId" | "decision" | "scope")) {
        return Err("Invalid bot approval fields.".to_owned());
    }
    if fields.contains_key("scope")
        && (fields.get("scope").and_then(Value::as_str) != Some("always")
            || fields.get("decision").and_then(Value::as_str) != Some("allow"))
    {
        return Err("Invalid bot approval fields.".to_owned());
    }
    let Some(wait_id) = fields.get("waitId").and_then(Value::as_str).filter(|s| is_wait_id(s)) else {
        return Err("Invalid bot approval id.".to_owned());
    };
    let decision = match fields.get("decision").and_then(Value::as_str) {
        Some("allow") => BotApprovalDecisionKind::Allow,
        Some("deny") => BotApprovalDecisionKind::Deny,
        _ => return Err("Invalid bot approval decision.".to_owned()),
    };
    let scope = (fields.get("scope").and_then(Value::as_str) == Some("always")).then_some(BotApprovalScope::Always);
    Ok(BotApprovalDecisionInput { wait_id: wait_id.to_owned(), decision, scope })
}

/// One parsed question answer item (`AskUserQuestionAnswerV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BotQuestionAnswerItem {
    Option {
        #[serde(rename = "questionIndex")]
        question_index: usize,
        answer: String,
    },
    Custom {
        #[serde(rename = "questionIndex")]
        question_index: usize,
        answer: String,
    },
    Multi {
        #[serde(rename = "questionIndex")]
        question_index: usize,
        selected: Vec<String>,
    },
}

/// Parsed question response (`AskUserQuestionResponseV1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotQuestionResponseInput {
    pub version: u32,
    pub prompt_id: String,
    pub cancelled: bool,
    pub answers: Vec<BotQuestionAnswerItem>,
}

/// Parsed input for `parseBotQuestionAnswer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotQuestionAnswerInput {
    pub bot_id: String,
    pub wait_id: String,
    pub answer: BotQuestionResponseInput,
}

fn question_answer_item(value: &Value) -> ParamResult<BotQuestionAnswerItem> {
    let kind = value.as_object().and_then(|o| o.get("kind")).and_then(Value::as_str);
    let record =
        exact(value, if kind == Some("multi") { MULTI_ANSWER_KEYS } else { TEXT_ANSWER_KEYS }, "bot question answer")?;
    let Some(idx_i64) = record.get("questionIndex").and_then(is_safe_integer) else {
        return Err("Invalid bot question answer.".to_owned());
    };
    if idx_i64 < 0 || (idx_i64 as usize) >= ASK_USER_MAX_QUESTIONS {
        return Err("Invalid bot question answer.".to_owned());
    }
    let question_index = idx_i64 as usize;
    match kind {
        Some("multi") => {
            let Some(selected_raw) = record.get("selected").and_then(Value::as_array) else {
                return Err("Invalid bot question answer.".to_owned());
            };
            if selected_raw.is_empty() || selected_raw.len() > ASK_USER_MAX_OPTIONS {
                return Err("Invalid bot question answer.".to_owned());
            }
            let mut selected = Vec::with_capacity(selected_raw.len());
            for item in selected_raw {
                selected.push(required_text(Some(item), "bot question answer", ASK_USER_MAX_LABEL_LENGTH)?);
            }
            Ok(BotQuestionAnswerItem::Multi { question_index, selected })
        }
        Some("option") => {
            let answer = required_text(record.get("answer"), "bot question answer", ASK_USER_MAX_LABEL_LENGTH)?;
            Ok(BotQuestionAnswerItem::Option { question_index, answer })
        }
        Some("custom") => {
            let answer = required_text(record.get("answer"), "bot question answer", ASK_USER_MAX_CUSTOM_ANSWER_LENGTH)?;
            Ok(BotQuestionAnswerItem::Custom { question_index, answer })
        }
        _ => Err("Invalid bot question answer.".to_owned()),
    }
}

/// `parseBotQuestionAnswer`.
pub fn parse_bot_question_answer(input: &Value) -> ParamResult<BotQuestionAnswerInput> {
    let fields = exact(input, ANSWER_KEYS, "bot question answer fields")?;
    let Some(wait_id) = fields.get("waitId").and_then(Value::as_str).filter(|s| is_wait_id(s)) else {
        return Err("Invalid bot question id.".to_owned());
    };
    let response = exact(fields.get("answer").unwrap_or(&Value::Null), RESPONSE_KEYS, "bot question answer")?;
    let valid_version = response.get("version").and_then(is_safe_integer) == Some(i64::from(ASK_USER_QUESTION_VERSION));
    let valid_prompt = response.get("promptId").and_then(Value::as_str) == Some(wait_id);
    let cancelled = response.get("cancelled").and_then(Value::as_bool);
    let answers_raw = response.get("answers").and_then(Value::as_array);
    let (Some(cancelled), Some(answers_raw)) = (cancelled, answers_raw) else {
        return Err("Invalid bot question answer.".to_owned());
    };
    if !valid_version || !valid_prompt || answers_raw.len() > ASK_USER_MAX_QUESTIONS {
        return Err("Invalid bot question answer.".to_owned());
    }
    let mut answers = Vec::with_capacity(answers_raw.len());
    for item in answers_raw {
        answers.push(question_answer_item(item)?);
    }
    Ok(BotQuestionAnswerInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        wait_id: wait_id.to_owned(),
        answer: BotQuestionResponseInput {
            version: ASK_USER_QUESTION_VERSION,
            prompt_id: wait_id.to_owned(),
            cancelled,
            answers,
        },
    })
}

fn handoff_wait_id(value: Option<&Value>) -> ParamResult<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| is_wait_id(s))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot hand-off id.".to_owned())
}

/// Parsed input for `parseBotHandoffAnswer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHandoffAnswerInput {
    pub bot_id: String,
    pub wait_id: String,
    pub outcome: BotHandoffOutcome,
    pub note: Option<String>,
}

/// `parseBotHandoffAnswer`.
pub fn parse_bot_handoff_answer(input: &Value) -> ParamResult<BotHandoffAnswerInput> {
    let fields = exact(input, HANDOFF_ANSWER_KEYS, "bot hand-off answer fields")?;
    let wait_id = handoff_wait_id(fields.get("waitId"))?;
    let outcome = match fields.get("outcome").and_then(Value::as_str) {
        Some("done") => BotHandoffOutcome::Done,
        Some("skipped") => BotHandoffOutcome::Skipped,
        _ => return Err("Invalid bot hand-off answer.".to_owned()),
    };
    let note = text(fields.get("note"), "bot hand-off note", BOT_HANDOFF_NOTE_MAX_CHARS, true)?;
    Ok(BotHandoffAnswerInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        wait_id,
        outcome,
        note,
    })
}

/// Parsed input for `parseBotAccessAnswer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessAnswerInput {
    pub bot_id: String,
    pub wait_id: String,
    pub choice: BotAccessChoice,
}

/// `parseBotAccessAnswer`.
pub fn parse_bot_access_answer(input: &Value) -> ParamResult<BotAccessAnswerInput> {
    let fields = exact(input, ACCESS_ANSWER_KEYS, "bot access answer fields")?;
    let Some(wait_id) = fields.get("waitId").and_then(Value::as_str).filter(|s| is_wait_id(s)) else {
        return Err("Invalid bot access request id.".to_owned());
    };
    let choice = fields
        .get("choice")
        .and_then(parse_bot_access_choice)
        .ok_or_else(|| "Invalid bot access answer.".to_owned())?;
    Ok(BotAccessAnswerInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        wait_id: wait_id.to_owned(),
        choice,
    })
}

/// Parsed input for `parseBotHandoffOpen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotHandoffOpenInput {
    pub bot_id: String,
    pub wait_id: String,
}

/// `parseBotHandoffOpen`.
pub fn parse_bot_handoff_open(input: &Value) -> ParamResult<BotHandoffOpenInput> {
    let fields = exact(input, HANDOFF_OPEN_KEYS, "bot hand-off fields")?;
    Ok(BotHandoffOpenInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        wait_id: handoff_wait_id(fields.get("waitId"))?,
    })
}

/// Parsed input for `parseBotChatCreate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatCreateInput {
    pub bot_id: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
}

/// `parseBotChatCreate`.
pub fn parse_bot_chat_create(value: &Value) -> ParamResult<BotChatCreateInput> {
    let record = exact(value, CHAT_KEYS, "bot chat creation fields")?;
    if let Some(workspace_id) = record.get("workspaceId") {
        text(Some(workspace_id), "workspace id", 256, false)?;
    }
    Ok(BotChatCreateInput {
        bot_id: parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?,
        provider_id: text(record.get("providerId"), "provider id", 256, true)?,
        model: text(record.get("model"), "model id", 512, true)?,
    })
}

/// Parsed input for `parseBotAccessUpdateInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAccessUpdateInput {
    pub bot_id: String,
    pub expected_revision: String,
    pub access: BotAccessUpdate,
}

/// `parseBotAccessUpdateInput`.
pub fn parse_bot_access_update_input(value: &Value) -> ParamResult<BotAccessUpdateInput> {
    let record = exact(value, ACCESS_UPDATE_KEYS, "bot access update fields")?;
    Ok(BotAccessUpdateInput {
        bot_id: parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?,
        expected_revision: parse_bot_revision(record.get("expectedRevision").unwrap_or(&Value::Null))?,
        access: parse_bot_access_update(&to_serde_value(record.get("access").unwrap_or(&Value::Null)))
            .map_err(|e| e.to_string())?,
    })
}

fn memory_target(value: Option<&Value>) -> ParamResult<BotMemoryTarget> {
    match value.and_then(Value::as_str) {
        Some("memory") => Ok(BotMemoryTarget::Memory),
        Some("user") => Ok(BotMemoryTarget::User),
        _ => Err("Invalid bot memory target.".to_owned()),
    }
}

fn memory_entry_id(value: Option<&Value>) -> ParamResult<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| is_memory_entry_id(s))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot memory entry id.".to_owned())
}

/// `parseBotMemoryEdit`.
pub fn parse_bot_memory_edit(value: &Value) -> ParamResult<BotMemoryEditInput> {
    let record = exact(value, MEMORY_EDIT_INPUT_KEYS, "bot memory edit")?;
    let bot_id = parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?;
    let edit_val = record.get("edit").unwrap_or(&Value::Null);
    let kind = edit_val.as_object().and_then(|o| o.get("kind")).and_then(Value::as_str);
    match kind {
        Some("clear") => {
            exact(edit_val, MEMORY_CLEAR_KEYS, "bot memory edit")?;
            Ok(BotMemoryEditInput { bot_id, edit: BotMemoryEdit::Clear })
        }
        Some("remove") => {
            let edit = exact(edit_val, MEMORY_REMOVE_KEYS, "bot memory edit")?;
            Ok(BotMemoryEditInput {
                bot_id,
                edit: BotMemoryEdit::Remove {
                    target: memory_target(edit.get("target"))?,
                    entry_id: memory_entry_id(edit.get("entryId"))?,
                },
            })
        }
        Some("replace") => {
            let edit = exact(edit_val, MEMORY_REPLACE_KEYS, "bot memory edit")?;
            let Some(new_text) =
                edit.get("text").and_then(Value::as_str).filter(|s| utf16_len(s) <= MEMORY_EDIT_TEXT_CHARS)
            else {
                return Err("Invalid bot memory text.".to_owned());
            };
            Ok(BotMemoryEditInput {
                bot_id,
                edit: BotMemoryEdit::Replace {
                    target: memory_target(edit.get("target"))?,
                    entry_id: memory_entry_id(edit.get("entryId"))?,
                    text: new_text.to_owned(),
                },
            })
        }
        _ => Err("Invalid bot memory edit.".to_owned()),
    }
}

fn rule_id(value: Option<&Value>) -> ParamResult<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| is_rule_id(s))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot rule id.".to_owned())
}

fn rule_behavior(value: Option<&Value>) -> ParamResult<BotRuleBehavior> {
    match value.and_then(Value::as_str) {
        Some("ask") => Ok(BotRuleBehavior::Ask),
        Some("hand_off") => Ok(BotRuleBehavior::HandOff),
        _ => Err("Invalid bot rule behavior.".to_owned()),
    }
}

fn rule_text(value: Option<&Value>) -> ParamResult<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| utf16_len(s) <= RULE_TEXT_CHARS)
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot rule text.".to_owned())
}

fn rule_change(value: &Value) -> ParamResult<BotRuleChange> {
    let kind = value.as_object().and_then(|o| o.get("type")).and_then(Value::as_str);
    match kind {
        Some("set_behavior") => {
            let change = exact(value, RULE_SET_BEHAVIOR_KEYS, "bot rule change")?;
            Ok(BotRuleChange::SetBehavior {
                rule_id: rule_id(change.get("ruleId"))?,
                behavior: rule_behavior(change.get("behavior"))?,
            })
        }
        Some("add_custom") => {
            let change = exact(value, RULE_ADD_CUSTOM_KEYS, "bot rule change")?;
            Ok(BotRuleChange::AddCustom {
                text: rule_text(change.get("text"))?,
                behavior: rule_behavior(change.get("behavior"))?,
            })
        }
        Some("edit_custom") => {
            let change = exact(value, RULE_EDIT_CUSTOM_KEYS, "bot rule change")?;
            if !change.contains_key("text") && !change.contains_key("behavior") {
                return Err("Invalid bot rule change.".to_owned());
            }
            let text_val = match change.get("text") {
                None => None,
                Some(raw) => Some(rule_text(Some(raw))?),
            };
            let behavior_val = match change.get("behavior") {
                None => None,
                Some(raw) => Some(rule_behavior(Some(raw))?),
            };
            Ok(BotRuleChange::EditCustom {
                rule_id: rule_id(change.get("ruleId"))?,
                text: text_val,
                behavior: behavior_val,
            })
        }
        Some("remove_custom") => {
            let change = exact(value, RULE_REMOVE_CUSTOM_KEYS, "bot rule change")?;
            Ok(BotRuleChange::RemoveCustom { rule_id: rule_id(change.get("ruleId"))? })
        }
        _ => Err("Invalid bot rule change.".to_owned()),
    }
}

/// `parseBotRulesUpdate`.
pub fn parse_bot_rules_update(value: &Value) -> ParamResult<BotRulesUpdateInput> {
    let record = exact(value, RULES_UPDATE_KEYS, "bot rules update")?;
    let Some(revision) = record.get("revision").and_then(is_safe_integer).filter(|r| *r >= 0) else {
        return Err("Invalid bot rules revision.".to_owned());
    };
    Ok(BotRulesUpdateInput {
        bot_id: parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?,
        revision,
        change: rule_change(record.get("change").unwrap_or(&Value::Null))?,
    })
}

/// Decision for a pending settings change from chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotSettingsChangeDecision {
    Undo,
    Apply,
    Edited,
    Dismiss,
}

/// Parsed input for `parseBotSettingsChangeResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSettingsChangeResponseInput {
    pub bot_id: String,
    pub change_id: String,
    pub decision: BotSettingsChangeDecision,
}

/// `parseBotSettingsChangeResponse`.
pub fn parse_bot_settings_change_response(input: &Value) -> ParamResult<BotSettingsChangeResponseInput> {
    let fail = || Err("Invalid settings response.".to_owned());
    let Some(fields) = input.as_object() else {
        return fail();
    };
    if fields.keys().any(|k| !matches!(k.as_str(), "botId" | "changeId" | "decision")) {
        return fail();
    }
    let decision = match fields.get("decision").and_then(Value::as_str) {
        Some("undo") => BotSettingsChangeDecision::Undo,
        Some("apply") => BotSettingsChangeDecision::Apply,
        Some("edited") => BotSettingsChangeDecision::Edited,
        Some("dismiss") => BotSettingsChangeDecision::Dismiss,
        _ => return fail(),
    };
    let Some(change_id) = fields.get("changeId").and_then(Value::as_str).filter(|s| is_uuid_like_change_id(s)) else {
        return fail();
    };
    Ok(BotSettingsChangeResponseInput {
        bot_id: parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))?,
        change_id: change_id.to_owned(),
        decision,
    })
}
