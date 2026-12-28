//! The headless half of in-chat app controls (`main/services/app-controls-core.ts` and
//! `renderer/shared/app-controls.ts`): the policy, each control's current value, the revision a
//! stale card is refused by, and the operation parser. `ConfigStore::update_app_control` applies
//! an operation inside the settings lease.

use aiden_json::{Object, Value};

/// What a control takes, as `parseAppControlOperation` checks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    /// On or off.
    Switch,
    /// One of these values.
    Choice(&'static [&'static str]),
    /// A whole number in this range, as text.
    Number(u32, u32),
    /// `#rrggbb`.
    Color,
    /// A theme preset.
    Theme,
    /// `<providerId>::<model>`.
    Model,
}

use ControlKind::{Choice, Color, Model, Number, Switch, Theme};

const UI_FONTS: ControlKind = Choice(&["system", "rounded", "humanist"]);
const CODE_FONTS: ControlKind = Choice(&["sf-mono", "menlo", "monaco"]);

/// Every control a card can show (`AppControlId`) and what it takes.
pub const APP_CONTROLS: [(&str, ControlKind); 37] = [
    ("appearance.mode", Choice(&["light", "dark", "system"])),
    ("appearance.chatWidth", Choice(&["narrow", "default", "wide", "full"])),
    ("appearance.reduceMotion", Choice(&["on", "off", "system"])),
    ("memory.enabled", Switch),
    ("memory.workspace", Switch),
    ("webSearch.enabled", Switch),
    ("skills.enabled", Switch),
    ("appearance.theme", Theme),
    ("models.newChat", Model),
    ("appearance.uiFontSize", Number(12, 18)),
    ("appearance.codeFontSize", Number(10, 18)),
    ("appearance.light.accent", Color),
    ("appearance.light.background", Color),
    ("appearance.light.foreground", Color),
    ("appearance.dark.accent", Color),
    ("appearance.dark.background", Color),
    ("appearance.dark.foreground", Color),
    ("appearance.light.uiFont", UI_FONTS),
    ("appearance.dark.uiFont", UI_FONTS),
    ("appearance.light.codeFont", CODE_FONTS),
    ("appearance.dark.codeFont", CODE_FONTS),
    ("appearance.light.contrast", Number(0, 100)),
    ("appearance.dark.contrast", Number(0, 100)),
    ("appearance.light.translucentSidebar", Switch),
    ("appearance.dark.translucentSidebar", Switch),
    ("appearance.dockIcon", Choice(&["aiden", "monochrome"])),
    ("appearance.diffMarkers", Choice(&["color", "symbols"])),
    ("appearance.inlineVisuals", Choice(&["automatic", "on_request", "off"])),
    ("appearance.workDetails", Choice(&["compact", "standard", "detailed", "verbose"])),
    ("appearance.workDetailsCollapseTiming", Choice(&["completion", "next-input"])),
    ("appearance.workspacePathFormat", Choice(&["middle", "end", "start"])),
    ("appearance.busySendBehavior", Choice(&["queue", "steer"])),
    ("appearance.pointerCursors", Switch),
    ("appearance.fontSmoothing", Switch),
    ("appearance.showWorkspacePaths", Switch),
    ("appearance.autoHideComposerContext", Switch),
    ("appearance.showComposerContextUsage", Switch),
];

/// What `control` takes, or `None` for an unknown one.
#[must_use]
pub fn control_kind(control: &str) -> Option<ControlKind> {
    APP_CONTROLS.iter().find(|(id, _)| *id == control).map(|(_, kind)| *kind)
}

/// Whether the agent needs the person's click to make this change under the "safe" policy: turning
/// a capability on. How Aiden looks is not a capability.
#[must_use]
pub fn turns_a_capability_on(control: &str, value: &Value) -> bool {
    !control.starts_with("appearance.") && *value == Value::Bool(true)
}

/// `topicForAppControl`: the card that shows `control`.
#[must_use]
pub fn topic_for_app_control(control: &str) -> &'static str {
    match control {
        "models.newChat" => "models",
        "memory.enabled" | "memory.workspace" => "memory",
        "webSearch.enabled" => "web-search",
        "skills.enabled" => "skills",
        "appearance.mode"
        | "appearance.theme"
        | "appearance.chatWidth"
        | "appearance.reduceMotion"
        | "appearance.uiFontSize"
        | "appearance.codeFontSize" => "appearance",
        _ if control_kind(control) == Some(Color) => "appearance",
        _ => "appearance-details",
    }
}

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
    match control {
        "memory.enabled" => Value::Bool(settings.get("memoryEnabled") != Some(&Value::Bool(false))),
        "memory.workspace" => Value::Bool(workspace.and_then(|w| w.get("memoryEnabled")) != Some(&Value::Bool(false))),
        "webSearch.enabled" => {
            Value::Bool(settings.get("webSearch").and_then(|w| w.get("enabled")) == Some(&Value::Bool(true)))
        }
        "skills.enabled" => Value::Bool(settings.get("skillsEnabled") != Some(&Value::Bool(false))),
        "models.newChat" => {
            let provider = settings.get("lastProviderId").and_then(Value::as_str).filter(|s| !s.is_empty());
            let model = settings.get("lastModel").and_then(Value::as_str).filter(|s| !s.is_empty());
            match (provider, model) {
                (Some(provider), Some(model)) => Value::from(format!("{provider}::{model}").as_str()),
                _ => Value::from(""),
            }
        }
        _ => control
            .strip_prefix("appearance.")
            .map_or(Value::Null, |field| appearance_value(&normalized_appearance(settings), field)),
    }
}

/// An `appearance.*` control's value; numbers are text, as the operation carries them.
fn appearance_value(appearance: &Value, field: &str) -> Value {
    if field == "theme" {
        // The shared preset when light and dark use the same one; otherwise custom.
        let preset = |scheme: &str| appearance.get(scheme)?.get("preset")?.as_str();
        return match (preset("light"), preset("dark")) {
            (Some(light), Some(dark)) if light != "custom" && light == dark => Value::from(light),
            _ => Value::from("custom"),
        };
    }
    let value = match field.split_once('.') {
        Some((scheme, field)) => appearance.get(scheme).and_then(|variant| variant.get(field)),
        None => appearance.get(field),
    };
    match (value, value.and_then(Value::as_f64)) {
        (_, Some(number)) => Value::from(aiden_json::js_number_to_string(number).as_str()),
        (Some(Value::String(text)), _) if text.starts_with('#') => Value::from(text.to_ascii_lowercase().as_str()),
        (value, _) => value.cloned().unwrap_or(Value::Null),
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

/// The value `kind` saves for what was asked, or why not.
fn normalized_value(kind: ControlKind, raw: &Value) -> Result<Value, String> {
    let text = raw.as_str();
    match kind {
        Switch => match raw {
            Value::Bool(_) => Ok(raw.clone()),
            _ => Err("A switch requires a boolean value.".to_owned()),
        },
        Choice(options) => match text.filter(|text| options.contains(text)) {
            Some(_) => Ok(raw.clone()),
            None => Err("Unsupported preference value.".to_owned()),
        },
        Theme => match text.and_then(aiden_theme::PresetId::parse) {
            Some(_) => Ok(raw.clone()),
            None => Err("Unsupported color theme.".to_owned()),
        },
        Number(min, max) => text
            .map(str::trim)
            .filter(|text| (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|text| text.parse::<u32>().ok())
            .filter(|number| (min..=max).contains(number))
            .map(|number| Value::from(number.to_string().as_str()))
            .ok_or_else(|| format!("Unsupported numeric value. Expected an integer from {min} to {max}.")),
        Color => text
            .map(str::trim)
            .filter(|text| {
                text.strip_prefix('#').is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            })
            .map(|text| Value::from(text.to_ascii_lowercase().as_str()))
            .ok_or_else(|| "Unsupported color value. Use a 6-digit hex color like #3b82f6.".to_owned()),
        Model => match text.filter(|text| {
            text.encode_utf16().count() <= 300
                && !text.chars().any(|c| (c as u32) < 0x20)
                && parse_new_chat_model_value(text).is_some()
        }) {
            Some(_) => Ok(raw.clone()),
            None => Err("Unsupported model.".to_owned()),
        },
    }
}

/// `parseAppControlOperation`; the value comes back as it is saved.
///
/// # Errors
/// The message the TS parser throws.
pub fn parse_app_control_operation(value: &Value) -> Result<AppControlOperation, String> {
    let invalid = || "Invalid control operation.".to_owned();
    let record = value.as_object().filter(|record| record.len() == 4).ok_or_else(invalid)?;
    let control = record.get("control").and_then(Value::as_str).and_then(|c| Some((c, control_kind(c)?)));
    let raw = record.get("value").filter(|v| matches!(v, Value::Bool(_) | Value::String(_)));
    let (Some((control, kind)), Some(raw), Some(expected_revision), Some(operation_id)) =
        (control, raw, token(record.get("expectedRevision")), token(record.get("operationId")))
    else {
        return Err(invalid());
    };
    let value = normalized_value(kind, raw)?;
    Ok(AppControlOperation { control: control.to_owned(), value, expected_revision, operation_id })
}
