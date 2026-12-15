//! Shared Bot definition types and avatar vocabulary (`renderer/shared/bots.ts`).

use aiden_json::{Object, Value};

use super::util::has_exact_keys;

/// `BOT_AVATAR_SHAPES`.
pub const BOT_AVATAR_SHAPES: [&str; 8] = ["wisp", "orb", "drop", "hex", "cloud", "peak", "squircle", "capsule"];

/// `BOT_AVATAR_SHAPE_LABELS`.
pub const BOT_AVATAR_SHAPE_LABELS: [(&str, &str); 8] = [
    ("wisp", "Wisp"),
    ("orb", "Orb"),
    ("drop", "Drop"),
    ("hex", "Hex"),
    ("cloud", "Cloud"),
    ("peak", "Peak"),
    ("squircle", "Squircle"),
    ("capsule", "Capsule"),
];

/// `BOT_AVATAR_COLORS`.
pub const BOT_AVATAR_COLORS: [&str; 12] =
    ["lilac", "sky", "mint", "sun", "periwinkle", "coral", "peach", "aqua", "rose", "lime", "plum", "graphite"];

/// `BOT_AVATAR_COLOR_LABELS`.
pub const BOT_AVATAR_COLOR_LABELS: [(&str, &str); 12] = [
    ("lilac", "Lilac"),
    ("sky", "Sky"),
    ("mint", "Mint"),
    ("sun", "Sun"),
    ("periwinkle", "Periwinkle"),
    ("coral", "Coral"),
    ("peach", "Peach"),
    ("aqua", "Aqua"),
    ("rose", "Rose"),
    ("lime", "Lime"),
    ("plum", "Plum"),
    ("graphite", "Graphite"),
];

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

/// `BotAvatarShape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotAvatarShape {
    /// `"wisp"`.
    Wisp,
    /// `"orb"`.
    Orb,
    /// `"drop"`.
    Drop,
    /// `"hex"`.
    Hex,
    /// `"cloud"`.
    Cloud,
    /// `"peak"`.
    Peak,
    /// `"squircle"`.
    Squircle,
    /// `"capsule"`.
    Capsule,
}

impl BotAvatarShape {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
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

/// `BotAvatarColor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotAvatarColor {
    /// `"lilac"`.
    Lilac,
    /// `"sky"`.
    Sky,
    /// `"mint"`.
    Mint,
    /// `"sun"`.
    Sun,
    /// `"periwinkle"`.
    Periwinkle,
    /// `"coral"`.
    Coral,
    /// `"peach"`.
    Peach,
    /// `"aqua"`.
    Aqua,
    /// `"rose"`.
    Rose,
    /// `"lime"`.
    Lime,
    /// `"plum"`.
    Plum,
    /// `"graphite"`.
    Graphite,
}

impl BotAvatarColor {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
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

/// `BotAvatarAppearance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotAvatarAppearance {
    /// Always 1.
    pub version: u8,
    /// Curated sprite body.
    pub shape: BotAvatarShape,
    /// Curated tint.
    pub color: BotAvatarColor,
}

impl BotAvatarAppearance {
    /// The TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", Value::from(f64::from(self.version)));
        out.insert("shape", Value::from(self.shape.as_str()));
        out.insert("color", Value::from(self.color.as_str()));
        Value::Object(out)
    }
}

/// `DEFAULT_BOT_AVATAR`.
pub const DEFAULT_BOT_AVATAR: BotAvatarAppearance =
    BotAvatarAppearance { version: 1, shape: BotAvatarShape::Wisp, color: BotAvatarColor::Lilac };

/// `BOT_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotLimits {
    /// Id characters.
    pub id_chars: usize,
    /// Name characters.
    pub name_chars: usize,
    /// Description characters.
    pub description_chars: usize,
    /// Instructions characters.
    pub instructions_chars: usize,
}

/// `BOT_LIMITS`.
pub const BOT_LIMITS: BotLimits =
    BotLimits { id_chars: 160, name_chars: 80, description_chars: 280, instructions_chars: 32_000 };

/// `BotCreateInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCreateInput {
    /// Name.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Instructions.
    pub instructions: String,
    /// Avatar.
    pub avatar: BotAvatarAppearance,
}

/// `BotDefinition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDefinition {
    /// Bot id.
    pub id: String,
    /// Optimistic concurrency token.
    pub revision: String,
    /// Name.
    pub name: String,
    /// Description.
    pub description: Option<String>,
    /// Instructions.
    pub instructions: String,
    /// Avatar.
    pub avatar: BotAvatarAppearance,
    /// Created timestamp.
    pub created_at: i64,
    /// Updated timestamp.
    pub updated_at: i64,
}

/// `isBotAvatarAppearance`: exact recipe check.
pub fn is_bot_avatar_appearance(avatar: &BotAvatarAppearance) -> bool {
    avatar.version == 1
        && BOT_AVATAR_SHAPES.contains(&avatar.shape.as_str())
        && BOT_AVATAR_COLORS.contains(&avatar.color.as_str())
}

/// `isBotAvatarAppearance` for an untrusted JSON value.
pub fn is_bot_avatar_appearance_value(value: &Value) -> bool {
    let Some(avatar) = value.as_object() else { return false };
    if !has_exact_keys(avatar, &["version", "shape", "color"], &[]) || avatar.len() != 3 {
        return false;
    }
    if avatar.get("version").and_then(Value::as_f64) != Some(1.0) {
        return false;
    }
    let shape = avatar.get("shape").and_then(Value::as_str);
    let color = avatar.get("color").and_then(Value::as_str);
    shape.is_some_and(|shape| BOT_AVATAR_SHAPES.contains(&shape))
        && color.is_some_and(|color| BOT_AVATAR_COLORS.contains(&color))
}

/// `isBotAvatar` (alias of the appearance check).
pub fn is_bot_avatar(avatar: &BotAvatarAppearance) -> bool {
    is_bot_avatar_appearance(avatar)
}

/// `resolveBotAvatar`.
pub fn resolve_bot_avatar(avatar: &BotAvatarAppearance) -> BotAvatarAppearance {
    BotAvatarAppearance { version: 1, shape: avatar.shape, color: avatar.color }
}

/// `BotAvatarActivityInput` (`renderer/shared/bot-sprite.ts`) lives here with its avatar input.
#[derive(Debug, Clone, Default)]
pub struct BotAvatarActivityInput {
    /// The session's state kind; absent while it loads.
    pub session: Option<String>,
    /// The running turn's live phase.
    pub phase: Option<String>,
    /// An approval, question, hand-off, access request or pending plan waits on the person.
    pub awaiting_person: bool,
    /// The newest turn failed.
    pub failed: bool,
    /// The person stopped the newest turn.
    pub stopped: bool,
}
