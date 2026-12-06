//! The headless half of in-chat app controls (`main/services/app-controls-core.ts` and
//! `renderer/shared/app-controls.ts`): the policy, each control's current value, the revision a
//! stale card is refused by, and the operation parser. `ConfigStore::update_app_control` applies
//! an operation inside the settings lease.

use aiden_json::{Object, Value};

/// Every control a card can show (`AppControlId`).
pub const APP_CONTROL_IDS: [&str; 9] = [
    "appearance.mode",
    "appearance.theme",
    "appearance.chatWidth",
    "appearance.reduceMotion",
    "memory.enabled",
    "memory.workspace",
    "webSearch.enabled",
    "skills.enabled",
    "models.newChat",
];

/// `AppControlOperation`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppControlOperation {
    /// `control`.
    pub control: String,
    /// `value` (a boolean or a string).
    pub value: Value,
    /// `expectedRevision`.
    pub expected_revision: String,
    /// `operationId`.
    pub operation_id: String,
}

/// `resolveAppControlPolicy`: preserve explicit legacy denial and fail closed for unsupported
/// policy values.
#[must_use]
pub fn app_control_policy(settings: &Object) -> &'static str {
    let policy = settings.get("appControlPolicy");
    let legacy_denied =
        settings.get("assistant").and_then(|assistant| assistant.get("settingsPermission")).and_then(Value::as_str)
            == Some("none");
    match policy {
        None if legacy_denied => "disabled",
        None => "safe",
        Some(value) => match value.as_str() {
            Some("safe") => "safe",
            Some("ask") => "ask",
            _ => "disabled",
        },
    }
}

fn normalized_appearance(settings: &Object) -> Value {
    aiden_theme::normalize(settings.get("appearance").unwrap_or(&Value::Null)).to_value()
}

/// `appControlValue(state, control)`.
#[must_use]
pub fn app_control_value(settings: &Object, workspace: Option<&Object>, control: &str) -> Value {
    let appearance = normalized_appearance(settings);
    let field = |key: &str| appearance.get(key).cloned().unwrap_or(Value::Null);
    match control {
        "appearance.mode" => field("mode"),
        "appearance.chatWidth" => field("chatWidth"),
        "appearance.reduceMotion" => field("reduceMotion"),
        "memory.enabled" => Value::Bool(settings.get("memoryEnabled") != Some(&Value::Bool(false))),
        "memory.workspace" => Value::Bool(workspace.and_then(|w| w.get("memoryEnabled")) != Some(&Value::Bool(false))),
        "webSearch.enabled" => {
            Value::Bool(settings.get("webSearch").and_then(|w| w.get("enabled")) == Some(&Value::Bool(true)))
        }
        "skills.enabled" => Value::Bool(settings.get("skillsEnabled") != Some(&Value::Bool(false))),
        "appearance.theme" => {
            // The shared preset when light and dark use the same one; otherwise custom.
            let light = appearance.get("light").and_then(|v| v.get("preset")).and_then(Value::as_str);
            let dark = appearance.get("dark").and_then(|v| v.get("preset")).and_then(Value::as_str);
            match (light, dark) {
                (Some(light), Some(dark)) if light != "custom" && light == dark => Value::from(light),
                _ => Value::from("custom"),
            }
        }
        "models.newChat" => {
            let provider = settings.get("lastProviderId").and_then(Value::as_str).filter(|s| !s.is_empty());
            let model = settings.get("lastModel").and_then(Value::as_str).filter(|s| !s.is_empty());
            match (provider, model) {
                (Some(provider), Some(model)) => Value::from(format!("{provider}::{model}").as_str()),
                _ => Value::from(""),
            }
        }
        _ => Value::Null,
    }
}

/// `appControlRevision(state, control)`: base64url SHA-256 of the control, its value, the
/// policy and its scope.
#[must_use]
pub fn app_control_revision(settings: &Object, workspace: Option<&Object>, control: &str) -> String {
    let scope = if control == "memory.workspace" {
        workspace.and_then(|w| w.get("id")).cloned().unwrap_or(Value::Null)
    } else {
        Value::from("host")
    };
    let payload = Value::Array(vec![
        Value::from(control),
        app_control_value(settings, workspace, control),
        Value::from(app_control_policy(settings)),
        scope,
    ]);
    let digest = aiden_fs::sha256::sha256(aiden_json::to_string(&payload).as_bytes());
    base64url(&digest)
}

fn base64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b[2] & 0x3f) as usize] as char);
        }
    }
    out
}

/// `parseNewChatModelValue`: `<providerId>::<model>`, both non-empty.
#[must_use]
pub fn parse_new_chat_model_value(value: &str) -> Option<(String, String)> {
    let split = value.find("::")?;
    if split == 0 || split + 2 >= value.len() {
        return None;
    }
    Some((value[..split].to_owned(), value[split + 2..].to_owned()))
}

fn token(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    (!text.is_empty() && text.len() <= 128 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .then(|| text.to_owned())
}

/// `parseAppControlOperation`.
///
/// # Errors
/// The message the TS parser throws.
pub fn parse_app_control_operation(value: &Value) -> Result<AppControlOperation, String> {
    let invalid = || "Invalid control operation.".to_owned();
    let record = value.as_object().ok_or_else(invalid)?;
    let control = record.get("control").and_then(Value::as_str).filter(|c| APP_CONTROL_IDS.contains(c));
    let raw = record.get("value").filter(|v| matches!(v, Value::Bool(_) | Value::String(_)));
    let (Some(control), Some(raw), Some(expected_revision), Some(operation_id)) =
        (control, raw, token(record.get("expectedRevision")), token(record.get("operationId")))
    else {
        return Err(invalid());
    };
    if record.len() != 4 {
        return Err(invalid());
    }
    if control == "models.newChat" {
        let ok = raw.as_str().is_some_and(|v| {
            v.encode_utf16().count() <= 300
                && !v.chars().any(|c| (c as u32) < 0x20)
                && parse_new_chat_model_value(v).is_some()
        });
        if !ok {
            return Err("Unsupported model.".into());
        }
    } else if control == "appearance.theme" {
        if !raw.as_str().is_some_and(|v| aiden_theme::PresetId::parse(v).is_some()) {
            return Err("Unsupported color theme.".into());
        }
    } else if control.starts_with("appearance.") {
        let options: &[&str] = match control {
            "appearance.mode" => &["light", "dark", "system"],
            "appearance.chatWidth" => &["narrow", "default", "wide", "full"],
            _ => &["on", "off", "system"],
        };
        if !raw.as_str().is_some_and(|v| options.contains(&v)) {
            return Err("Unsupported preference value.".into());
        }
    } else if raw.as_bool().is_none() {
        return Err("A switch requires a boolean value.".into());
    }
    Ok(AppControlOperation { control: control.to_owned(), value: raw.clone(), expected_revision, operation_id })
}
