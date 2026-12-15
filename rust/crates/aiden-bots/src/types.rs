//! Shared Bot definition and validation types.
//!
//! Ports `renderer/shared/bots.ts` and the parts of `renderer/shared/bot-routine-models.ts`
//! (thinking levels) that the Bot stores depend on.

use aiden_json::{JsString, Object, Value};
use serde::{Deserialize, Serialize};

/// `BOT_AVATAR_SHAPES`.
pub const BOT_AVATAR_SHAPES: [&str; 8] = ["wisp", "orb", "drop", "hex", "cloud", "peak", "squircle", "capsule"];

/// `BOT_AVATAR_COLORS`.
pub const BOT_AVATAR_COLORS: [&str; 12] =
    ["lilac", "sky", "mint", "sun", "periwinkle", "coral", "peach", "aqua", "rose", "lime", "plum", "graphite"];

/// `BOT_AVATAR_COLOR_HEX`.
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

/// `BOT_AVATAR_FACE_HEX`.
pub const BOT_AVATAR_FACE_HEX: &str = "#292735";

/// `BOT_LIMITS`.
pub const BOT_ID_CHARS: usize = 160;
/// `BOT_LIMITS.nameChars`.
pub const BOT_NAME_CHARS: usize = 80;
/// `BOT_LIMITS.descriptionChars`.
pub const BOT_DESCRIPTION_CHARS: usize = 280;
/// `BOT_LIMITS.instructionsChars`.
pub const BOT_INSTRUCTIONS_CHARS: usize = 32_000;

/// `BOT_INTERRUPTIONS_MAX_DAILY_LIMIT`.
pub const BOT_INTERRUPTIONS_MAX_DAILY_LIMIT: u32 = 20;

/// `BOT_ROUTINE_THINKING_LEVELS`.
pub const BOT_ROUTINE_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// One of the eight curated avatar shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotAvatarShape {
    /// Wisp.
    Wisp,
    /// Orb.
    Orb,
    /// Drop.
    Drop,
    /// Hex.
    Hex,
    /// Cloud.
    Cloud,
    /// Peak.
    Peak,
    /// Squircle.
    Squircle,
    /// Capsule.
    Capsule,
}

impl BotAvatarShape {
    /// The TS string value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wisp => "wisp",
            Self::Orb => "orb",
            Self::Drop => "drop",
            Self::Hex => "hex",
            Self::Cloud => "cloud",
            Self::Peak => "peak",
            Self::Squircle => "squircle",
            Self::Capsule => "capsule",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "wisp" => Self::Wisp,
            "orb" => Self::Orb,
            "drop" => Self::Drop,
            "hex" => Self::Hex,
            "cloud" => Self::Cloud,
            "peak" => Self::Peak,
            "squircle" => Self::Squircle,
            "capsule" => Self::Capsule,
            _ => return None,
        })
    }
}

/// One of the twelve avatar tints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotAvatarColor {
    /// Lilac.
    Lilac,
    /// Sky.
    Sky,
    /// Mint.
    Mint,
    /// Sun.
    Sun,
    /// Periwinkle.
    Periwinkle,
    /// Coral.
    Coral,
    /// Peach.
    Peach,
    /// Aqua.
    Aqua,
    /// Rose.
    Rose,
    /// Lime.
    Lime,
    /// Plum.
    Plum,
    /// Graphite.
    Graphite,
}

impl BotAvatarColor {
    /// The TS string value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lilac => "lilac",
            Self::Sky => "sky",
            Self::Mint => "mint",
            Self::Sun => "sun",
            Self::Periwinkle => "periwinkle",
            Self::Coral => "coral",
            Self::Peach => "peach",
            Self::Aqua => "aqua",
            Self::Rose => "rose",
            Self::Lime => "lime",
            Self::Plum => "plum",
            Self::Graphite => "graphite",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "lilac" => Self::Lilac,
            "sky" => Self::Sky,
            "mint" => Self::Mint,
            "sun" => Self::Sun,
            "periwinkle" => Self::Periwinkle,
            "coral" => Self::Coral,
            "peach" => Self::Peach,
            "aqua" => Self::Aqua,
            "rose" => Self::Rose,
            "lime" => Self::Lime,
            "plum" => Self::Plum,
            "graphite" => Self::Graphite,
            _ => return None,
        })
    }
}

/// A bounded, theme-safe avatar recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAvatarAppearance {
    /// Always `1`.
    pub version: u8,
    /// The body shape.
    pub shape: BotAvatarShape,
    /// The tint.
    pub color: BotAvatarColor,
}

impl Default for BotAvatarAppearance {
    fn default() -> Self {
        DEFAULT_BOT_AVATAR
    }
}

/// `DEFAULT_BOT_AVATAR`.
pub const DEFAULT_BOT_AVATAR: BotAvatarAppearance =
    BotAvatarAppearance { version: 1, shape: BotAvatarShape::Wisp, color: BotAvatarColor::Lilac };

/// `BotChatActivityLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotChatActivityLevel {
    /// Quiet.
    Quiet,
    /// Summary.
    Summary,
    /// Detailed.
    Detailed,
}

/// `BotChatActivityWording`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotChatActivityWording {
    /// Follows.
    Follows,
    /// Thinking.
    Thinking,
}

/// How much a Bot chat shows while the Bot works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotChatActivity {
    /// The level.
    pub level: BotChatActivityLevel,
    /// The status-line wording.
    pub wording: BotChatActivityWording,
}

impl Default for BotChatActivity {
    fn default() -> Self {
        Self { level: BotChatActivityLevel::Quiet, wording: BotChatActivityWording::Follows }
    }
}

/// Quiet hours in the Mac's time zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotQuietHours {
    /// Whether quiet hours are enabled.
    pub enabled: bool,
    /// `HH:MM` start time.
    pub start: String,
    /// `HH:MM` end time.
    pub end: String,
}

/// How much a Bot may interrupt the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInterruptions {
    /// Quiet hours.
    pub quiet_hours: BotQuietHours,
    /// Per-day notification cap.
    pub daily_limit: u32,
}

/// `DEFAULT_BOT_INTERRUPTIONS`.
pub fn default_bot_interruptions() -> BotInterruptions {
    BotInterruptions {
        quiet_hours: BotQuietHours { enabled: true, start: "22:00".to_owned(), end: "07:00".to_owned() },
        daily_limit: 5,
    }
}

/// `BotRoutineThinkingLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotRoutineThinkingLevel {
    /// Off.
    Off,
    /// Minimal.
    Minimal,
    /// Low.
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
    /// Extra high.
    Xhigh,
    /// Max.
    Max,
}

impl BotRoutineThinkingLevel {
    /// The TS string value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "off" => Self::Off,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            _ => return None,
        })
    }
}

/// `BotDefinition` returned to callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDefinition {
    /// The Bot's identity.
    pub id: String,
    /// Main-owned optimistic concurrency token for identity/archive mutations.
    pub revision: String,
    /// Display name.
    pub name: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Person-authored instructions.
    pub instructions: String,
    /// The avatar recipe.
    pub avatar: BotAvatarAppearance,
    /// Absent: Quiet, Follows the work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_activity: Option<BotChatActivity>,
    /// Absent: the defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interruptions: Option<BotInterruptions>,
    /// `Some(false)` when the person turned off self wake-ups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_wake_ups: Option<bool>,
    /// `Some(false)` when the Bot refuses Bot messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts_bot_messages: Option<bool>,
    /// `Some(false)` when the Bot cannot message other Bots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages_other_bots: Option<bool>,
    /// Thinking level; absent means off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<BotRoutineThinkingLevel>,
    /// Creation timestamp (epoch ms).
    pub created_at: i64,
    /// Last update timestamp (epoch ms).
    pub updated_at: i64,
}

/// `BotCreateInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCreateInput {
    /// Display name.
    pub name: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Instructions.
    pub instructions: String,
    /// Avatar recipe.
    pub avatar: BotAvatarAppearance,
}

/// `BotUpdateInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotUpdateInput {
    /// The Bot id.
    pub id: String,
    /// The revision the edit is based on.
    pub expected_revision: String,
    /// Display name.
    pub name: String,
    /// Description; absent clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Instructions.
    pub instructions: String,
    /// Avatar recipe.
    pub avatar: BotAvatarAppearance,
    /// Absent keeps the stored choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_activity: Option<BotChatActivity>,
    /// Absent keeps the stored setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interruptions: Option<BotInterruptions>,
    /// Absent keeps the stored setting; `Some(true)` clears the off flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_wake_ups: Option<bool>,
    /// Absent keeps the stored setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts_bot_messages: Option<bool>,
    /// Absent keeps the stored setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages_other_bots: Option<bool>,
    /// Absent keeps the stored level; `Some(Off)` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<BotRoutineThinkingLevel>,
}

impl BotCreateInput {
    /// A create input with the default avatar and no description.
    pub fn new(name: impl Into<String>, instructions: impl Into<String>) -> Self {
        Self { name: name.into(), description: None, instructions: instructions.into(), avatar: DEFAULT_BOT_AVATAR }
    }

    /// Set the description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Set the avatar.
    pub fn avatar(mut self, avatar: BotAvatarAppearance) -> Self {
        self.avatar = avatar;
        self
    }
}

impl BotUpdateInput {
    /// A basic identity edit keeping every optional setting.
    pub fn identity(id: impl Into<String>, expected_revision: impl Into<String>, input: &BotCreateInput) -> Self {
        Self {
            id: id.into(),
            expected_revision: expected_revision.into(),
            name: input.name.clone(),
            description: input.description.clone(),
            instructions: input.instructions.clone(),
            avatar: input.avatar,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        }
    }

    /// A minimal edit of a stored Bot's name/instructions/avatar.
    pub fn new(
        id: impl Into<String>,
        expected_revision: impl Into<String>,
        name: impl Into<String>,
        instructions: impl Into<String>,
        avatar: BotAvatarAppearance,
    ) -> Self {
        Self {
            id: id.into(),
            expected_revision: expected_revision.into(),
            name: name.into(),
            description: None,
            instructions: instructions.into(),
            avatar,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        }
    }
}

/// Exact `BotAvatarAppearance` check for new input.
pub fn parse_bot_avatar_appearance(value: &Value) -> Option<BotAvatarAppearance> {
    let avatar = value.as_object()?;
    if avatar.len() != 3 {
        return None;
    }
    for key in avatar.keys() {
        if !matches!(key.as_str(), "version" | "shape" | "color") {
            return None;
        }
    }
    if avatar.get("version")?.as_i64() != Some(1) {
        return None;
    }
    let shape = BotAvatarShape::parse(avatar.get("shape")?.as_str()?)?;
    let color = BotAvatarColor::parse(avatar.get("color")?.as_str()?)?;
    Some(BotAvatarAppearance { version: 1, shape, color })
}

/// `BotAvatarAppearance` to a JS object in declaration order.
pub fn bot_avatar_value(avatar: &BotAvatarAppearance) -> Value {
    let mut o = Object::new();
    o.insert("version", Value::Number(1.0));
    o.insert("shape", Value::String(JsString::from(avatar.shape.as_str())));
    o.insert("color", Value::String(JsString::from(avatar.color.as_str())));
    Value::Object(o)
}

/// `parseBotChatActivity`.
pub fn parse_bot_chat_activity(value: &Value) -> Option<BotChatActivity> {
    let record = value.as_object()?;
    if record.len() != 2 {
        return None;
    }
    if !record.keys().all(|k| k == "level" || k == "wording") {
        return None;
    }
    let level = match record.get("level")?.as_str()? {
        "quiet" => BotChatActivityLevel::Quiet,
        "summary" => BotChatActivityLevel::Summary,
        "detailed" => BotChatActivityLevel::Detailed,
        _ => return None,
    };
    let wording = match record.get("wording")?.as_str()? {
        "follows" => BotChatActivityWording::Follows,
        "thinking" => BotChatActivityWording::Thinking,
        _ => return None,
    };
    Some(BotChatActivity { level, wording })
}

/// `BotChatActivity` to a JS object in declaration order.
pub fn bot_chat_activity_value(activity: &BotChatActivity) -> Value {
    let mut o = Object::new();
    o.insert(
        "level",
        Value::String(JsString::from(match activity.level {
            BotChatActivityLevel::Quiet => "quiet",
            BotChatActivityLevel::Summary => "summary",
            BotChatActivityLevel::Detailed => "detailed",
        })),
    );
    o.insert(
        "wording",
        Value::String(JsString::from(match activity.wording {
            BotChatActivityWording::Follows => "follows",
            BotChatActivityWording::Thinking => "thinking",
        })),
    );
    Value::Object(o)
}

/// `resolveBotChatActivity`.
pub fn resolve_bot_chat_activity(value: Option<BotChatActivity>) -> BotChatActivity {
    value.unwrap_or_default()
}

fn clock_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
        && {
            let hour = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
            let minute = (bytes[3] - b'0') * 10 + (bytes[4] - b'0');
            hour <= 23 && minute <= 59
        }
}

/// `parseBotInterruptions`: strict exact keys, HH:MM times, whole limit 0–20.
pub fn parse_bot_interruptions(value: &Value) -> Result<BotInterruptions, &'static str> {
    let record = value.as_object().ok_or("Invalid interruption settings.")?;
    if record.len() != 2 || !record.keys().all(|k| k == "quietHours" || k == "dailyLimit") {
        return Err("Invalid interruption settings.");
    }
    let quiet = record.get("quietHours").and_then(Value::as_object).ok_or("Invalid interruption settings.")?;
    if quiet.len() != 3 || !quiet.keys().all(|k| k == "enabled" || k == "start" || k == "end") {
        return Err("Invalid interruption settings.");
    }
    let enabled = quiet.get("enabled").and_then(Value::as_bool).ok_or("Invalid interruption settings.")?;
    let start = quiet.get("start").and_then(Value::as_str).ok_or("Invalid interruption settings.")?;
    let end = quiet.get("end").and_then(Value::as_str).ok_or("Invalid interruption settings.")?;
    if !clock_time(start) || !clock_time(end) {
        return Err("Invalid interruption settings.");
    }
    let limit = record.get("dailyLimit").and_then(Value::as_i64).ok_or("Invalid interruption settings.")?;
    if !(0..=i64::from(BOT_INTERRUPTIONS_MAX_DAILY_LIMIT)).contains(&limit) {
        return Err("Invalid interruption settings.");
    }
    Ok(BotInterruptions {
        quiet_hours: BotQuietHours { enabled, start: start.to_owned(), end: end.to_owned() },
        daily_limit: limit as u32,
    })
}

/// `BotInterruptions` to a JS object in declaration order.
pub fn bot_interruptions_value(value: &BotInterruptions) -> Value {
    let mut quiet = Object::new();
    quiet.insert("enabled", Value::Bool(value.quiet_hours.enabled));
    quiet.insert("start", Value::String(JsString::from(value.quiet_hours.start.as_str())));
    quiet.insert("end", Value::String(JsString::from(value.quiet_hours.end.as_str())));
    let mut o = Object::new();
    o.insert("quietHours", Value::Object(quiet));
    o.insert("dailyLimit", Value::Number(f64::from(value.daily_limit)));
    Value::Object(o)
}

/// `resolveBotInterruptions`.
pub fn resolve_bot_interruptions(value: Option<&Value>) -> BotInterruptions {
    match value {
        None => default_bot_interruptions(),
        Some(value) => parse_bot_interruptions(value).unwrap_or_else(|_| default_bot_interruptions()),
    }
}

/// `isBoundedBotText`: well-formed UTF-16, non-empty unless `allow_empty`, at most
/// `maximum_scalars` Unicode scalars.
pub fn is_bounded_bot_text(value: &str, maximum_scalars: usize, allow_empty: bool) -> bool {
    if !allow_empty && value.is_empty() {
        return false;
    }
    value.chars().count() <= maximum_scalars
}

/// The JsString-aware `isBoundedBotText` (rejects lone surrogates).
pub fn is_bounded_bot_js_string(value: &JsString, maximum_scalars: usize, allow_empty: bool) -> bool {
    if value.has_lone_surrogates() {
        return false;
    }
    is_bounded_bot_text(value.as_str(), maximum_scalars, allow_empty)
}

/// `BOT_STARTER_INSTRUCTIONS` from `renderer/shared/bot-presets.ts`.
pub const BOT_STARTER_INSTRUCTIONS: &str = "You don't have a job yet.\nAsk me what I'd like you to help with.\nOnce I tell you, write yourself a short description and first instructions with update_bot, then get started.";

/// `botHasNoJobYet` from `renderer/shared/bot-presets.ts`.
pub fn bot_has_no_job_yet(instructions: &str) -> bool {
    instructions.trim() == BOT_STARTER_INSTRUCTIONS
}

/// `BOT_ROUTINES_TOOL_NAME`.
pub const BOT_ROUTINES_TOOL_NAME: &str = "routines";
/// `UPDATE_BOT_TOOL_NAME`.
pub const UPDATE_BOT_TOOL_NAME: &str = "update_bot";

/// Convenience avatar recipe for Rust callers.
pub fn avatar(shape: &str, color: &str) -> BotAvatarAppearance {
    BotAvatarAppearance {
        version: 1,
        shape: BotAvatarShape::parse(shape).unwrap_or(BotAvatarShape::Wisp),
        color: BotAvatarColor::parse(color).unwrap_or(BotAvatarColor::Lilac),
    }
}

/// Convenience create input for Rust callers.
pub fn create_input(name: &str, instructions: &str, avatar: BotAvatarAppearance) -> BotCreateInput {
    BotCreateInput { name: name.to_owned(), description: None, instructions: instructions.to_owned(), avatar }
}

/// `BOT_CAPABILITY_LIMITS` (the parts shared across the headless Bot crates).
pub mod capability_limits {
    /// `botIdChars`.
    pub const BOT_ID_CHARS: usize = 160;
    /// `chatIdChars`.
    pub const CHAT_ID_CHARS: usize = 128;
    /// `revisionChars`.
    pub const REVISION_CHARS: usize = 128;
    /// `opaqueIdChars`.
    pub const OPAQUE_ID_CHARS: usize = 128;
    /// `providerIdChars`.
    pub const PROVIDER_ID_CHARS: usize = 256;
    /// `modelIdChars`.
    pub const MODEL_ID_CHARS: usize = 512;
    /// `labelChars`.
    pub const LABEL_CHARS: usize = 120;
    /// `descriptionChars`.
    pub const DESCRIPTION_CHARS: usize = 280;
    /// `bots`.
    pub const BOTS: usize = 256;
    /// `chats`.
    pub const CHATS: usize = 10_000;
    /// `fileScopes`.
    pub const FILE_SCOPES: usize = 64;
    /// `connections`.
    pub const CONNECTIONS: usize = 128;
    /// `skills`.
    pub const SKILLS: usize = 256;
    /// `otherCapabilities`.
    pub const OTHER_CAPABILITIES: usize = 128;
    /// `providers`.
    pub const PROVIDERS: usize = 64;
    /// `modelsPerProvider`.
    pub const MODELS_PER_PROVIDER: usize = 256;
    /// `modelsTotal`.
    pub const MODELS_TOTAL: usize = 512;
    /// `noticeAudiences`.
    pub const NOTICE_AUDIENCES: usize = 256;
}

/// `isPathSafeBotCapabilityId`: bounded text, NFKC-stable, path-safe token.
pub fn is_path_safe_bot_capability_id(value: &str, maximum_scalars: usize) -> bool {
    !value.is_empty()
        && value.chars().count() <= maximum_scalars
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        && value.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':'))
}

/// `assertBotIdentity`: validate a Bot or chat identity.
pub fn assert_bot_identity(value: &str, kind: &str) -> Result<String, String> {
    let maximum = if kind == "bot" { capability_limits::BOT_ID_CHARS } else { capability_limits::CHAT_ID_CHARS };
    if !is_path_safe_bot_capability_id(value, maximum) {
        return Err(format!("Invalid Bot {kind} identity."));
    }
    Ok(value.to_owned())
}

/// `assertBotRevision`.
pub fn assert_bot_revision(value: &str, label: &str) -> Result<String, String> {
    if !is_path_safe_bot_capability_id(value, capability_limits::REVISION_CHARS) {
        return Err(format!("Invalid Bot {label}."));
    }
    Ok(value.to_owned())
}
