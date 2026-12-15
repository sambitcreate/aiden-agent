//! Bot bubbles (Edge heads): the contract shared by the service, the main
//! window, and the bubble overlay window. Mirrors `renderer/shared/bot-bubbles.ts`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// At most this many heads are out at once; a sixth pushes the oldest to recents.
pub const BOT_BUBBLE_LIMIT: usize = 5;
/// Recently closed or pushed-out bubbles kept for "Bubble again".
pub const BOT_BUBBLE_RECENT_LIMIT: usize = 8;
/// A head's diameter in CSS pixels.
pub const BOT_BUBBLE_HEAD_SIZE: f64 = 52.0;

/// IPC channel names shared by main, the main window, and the bubble overlay.
pub mod channels {
    pub const STATE: &str = "bots:bubbles:state";
    pub const BUBBLE: &str = "bots:bubbles:bubble";
    pub const CLOSE: &str = "bots:bubbles:close";
    pub const OPEN: &str = "bots:bubbles:open";
    pub const MOVE: &str = "bots:bubbles:move";
    pub const BRING_BACK: &str = "bots:bubbles:bringBack";
    pub const FORGET_RECENT: &str = "bots:bubbles:forgetRecent";
    pub const SET_INTERACTIVE: &str = "bots:bubbles:setInteractive";
    pub const SET_DRAGGING: &str = "bots:bubbles:setDragging";
    pub const OVERLAY_INFO: &str = "bots:bubbles:overlayInfo";
    pub const TRANSITION_SHOWN: &str = "bots:bubbles:transitionShown";
    pub const CHANGED: &str = "bots:bubbles:changed";
    pub const TRANSITION: &str = "bots:bubbles:transition";
    pub const OVERLAY_INFO_CHANGED: &str = "bots:bubbles:overlayInfoChanged";
    pub const SHOW_CHAT: &str = "bots:bubbles:showChat";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotBubbleSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubblePlacement {
    pub side: BotBubbleSide,
    /// The head's top edge as a share (0..=1) of the free height of its area
    /// (area height minus one head). A share survives display and window resizes.
    pub y: f64,
    /// The display id the head sits on; `None` means the primary display.
    pub display_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubble {
    pub bot_id: String,
    pub placement: BotBubblePlacement,
}

/// Where heads draw now:
/// - `Overlay`: a see-through window over every app (macOS, switch on).
/// - `Window`: inside the Aiden main window (switch off, Linux, Wayland).
/// - `Off`: bubbles are turned off in Settings; no heads and no bubble button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotBubbleHost {
    Overlay,
    Window,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleSettings {
    /// Settings -> Bots -> Bubbles -> Allow bubbles.
    pub enabled: bool,
    /// Settings -> Bots -> Bubbles -> Float over other apps.
    pub float_over_apps: bool,
}

impl Default for BotBubbleSettings {
    fn default() -> Self {
        DEFAULT_BOT_BUBBLE_SETTINGS
    }
}

pub const DEFAULT_BOT_BUBBLE_SETTINGS: BotBubbleSettings = BotBubbleSettings { enabled: true, float_over_apps: true };

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleState {
    /// Oldest first. At most `BOT_BUBBLE_LIMIT`.
    pub bubbles: Vec<BotBubble>,
    /// The head whose mini chat is open, if any. Always one of `bubbles`.
    pub open_bot_id: Option<String>,
    /// Most recent first; never a Bot that is bubbled now.
    pub recents: Vec<String>,
    pub settings: BotBubbleSettings,
    pub host: BotBubbleHost,
    /// Whether this desktop can float heads over other apps at all (macOS only).
    pub float_over_apps_available: bool,
}

impl Default for BotBubbleState {
    fn default() -> Self {
        Self::empty()
    }
}

impl BotBubbleState {
    pub fn empty() -> Self {
        Self {
            bubbles: Vec::new(),
            open_bot_id: None,
            recents: Vec::new(),
            settings: DEFAULT_BOT_BUBBLE_SETTINGS,
            host: BotBubbleHost::Off,
            float_over_apps_available: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotBubbleRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleOpenRequest {
    /// The head whose mini chat opens; `None` tucks the open one away.
    pub bot_id: Option<String>,
    /// Only if this head's chat is the open one; otherwise nothing changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub if_open: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleRequest {
    pub bot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_rect: Option<BotBubbleRect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<BotBubbleSide>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotBubbleTransitionKind {
    Shrink,
    Grow,
}

/// Sent to an overlay so it can play the shrink into a head or the grow out of one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleTransition {
    pub bot_id: String,
    pub kind: BotBubbleTransitionKind,
    /// Overlay-local CSS pixels of the big end of the animation (the main window's chat area).
    pub rect: BotBubbleRect,
    /// A PNG data URL of the chat area, when main could capture one.
    pub image: Option<String>,
    /// On a shrink sent before its head exists: the overlay shows the picture
    /// over the chat, answers `transitionShown` with this number, and plays the
    /// shrink once the head arrives.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleOverlayInfo {
    pub display_id: i64,
    /// The overlay's area in its own CSS pixels (the display's work area, from 0,0).
    pub width: f64,
    pub height: f64,
    /// Whether this overlay is on the primary display, where heads with a `None`
    /// `display_id` sit. When `None`, the overlay treats itself as primary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary: Option<bool>,
}

/// The same shape main's `parseBotId` accepts (path-safe, at most 160 characters).
pub fn is_bot_bubble_bot_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 160 || value == "." || value == ".." {
        return false;
    }
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn clamp_bubble_share(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

fn json_finite_f64(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    if n.is_finite() { Some(n) } else { None }
}

fn json_integer_i64(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return Some(i);
    }
    if let Some(u) = value.as_u64() {
        return i64::try_from(u).ok();
    }
    let f = value.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
        Some(f as i64)
    } else {
        None
    }
}

pub fn parse_bot_bubble_placement(raw: &Value) -> Option<BotBubblePlacement> {
    let map = raw.as_object()?;
    let side = match map.get("side")?.as_str()? {
        "left" => BotBubbleSide::Left,
        "right" => BotBubbleSide::Right,
        _ => return None,
    };
    let y = json_finite_f64(map.get("y"))?;
    let display_id = match map.get("displayId") {
        None | Some(Value::Null) => None,
        Some(other) => Some(json_integer_i64(other)?),
    };
    Some(BotBubblePlacement { side, y: clamp_bubble_share(y), display_id })
}

pub fn parse_bot_bubble_rect(raw: &Value) -> Option<BotBubbleRect> {
    let map = raw.as_object()?;
    let x = json_finite_f64(map.get("x"))?;
    let y = json_finite_f64(map.get("y"))?;
    let width = json_finite_f64(map.get("width"))?;
    let height = json_finite_f64(map.get("height"))?;
    if width <= 0.0 || height <= 0.0 || width > 20_000.0 || height > 20_000.0 {
        return None;
    }
    Some(BotBubbleRect { x, y, width, height })
}

/// A renderer-side guard for the state main sends; anything malformed is the empty state.
pub fn parse_bot_bubble_state(raw: &Value) -> BotBubbleState {
    let Some(map) = raw.as_object() else {
        return BotBubbleState::empty();
    };
    let mut bubbles = Vec::new();
    let mut seen = HashSet::new();
    if let Some(items) = map.get("bubbles").and_then(Value::as_array) {
        for item in items {
            let Some(obj) = item.as_object() else { continue };
            let Some(bot_id) = obj.get("botId").and_then(Value::as_str) else { continue };
            let Some(placement) = obj.get("placement").and_then(parse_bot_bubble_placement) else {
                continue;
            };
            if !is_bot_bubble_bot_id(bot_id) || seen.contains(bot_id) {
                continue;
            }
            seen.insert(bot_id.to_owned());
            bubbles.push(BotBubble { bot_id: bot_id.to_owned(), placement });
            if bubbles.len() == BOT_BUBBLE_LIMIT {
                break;
            }
        }
    }
    let recents: Vec<String> = map
        .get("recents")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| is_bot_bubble_bot_id(id) && !seen.contains(*id))
                .take(BOT_BUBBLE_RECENT_LIMIT)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let open_bot_id = map
        .get("openBotId")
        .and_then(Value::as_str)
        .filter(|id| is_bot_bubble_bot_id(id) && seen.contains(*id))
        .map(str::to_owned);
    let raw_settings = map.get("settings").and_then(Value::as_object);
    let settings = BotBubbleSettings {
        enabled: raw_settings.and_then(|s| s.get("enabled")).and_then(Value::as_bool) != Some(false),
        float_over_apps: raw_settings.and_then(|s| s.get("floatOverApps")).and_then(Value::as_bool) != Some(false),
    };
    let host = match map.get("host").and_then(Value::as_str) {
        Some("overlay") => BotBubbleHost::Overlay,
        Some("window") => BotBubbleHost::Window,
        _ => BotBubbleHost::Off,
    };
    let float_over_apps_available = map.get("floatOverAppsAvailable").and_then(Value::as_bool) == Some(true);
    BotBubbleState { bubbles, open_bot_id, recents, settings, host, float_over_apps_available }
}

pub fn is_bot_bubbled(state: &BotBubbleState, bot_id: &str) -> bool {
    state.bubbles.iter().any(|bubble| bubble.bot_id == bot_id)
}
