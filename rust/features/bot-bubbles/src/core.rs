//! Bot bubbles: the pure list logic behind the bubble service.
//! Mirrors `main/services/bot-bubbles/bot-bubbles-core.ts`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{
    BOT_BUBBLE_LIMIT, BOT_BUBBLE_RECENT_LIMIT, BotBubble, BotBubbleHost, BotBubblePlacement, BotBubbleSettings,
    BotBubbleSide, BotBubbleState, is_bot_bubble_bot_id, parse_bot_bubble_placement,
};

/// What the service owns; settings and host are derived from app settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BotBubbleList {
    /// Oldest first.
    pub bubbles: Vec<BotBubble>,
    pub open_bot_id: Option<String>,
    /// Most recent first; never a bubbled Bot.
    pub recents: Vec<String>,
}

impl BotBubbleList {
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Where the first head on an empty side sits (a share of the free height).
pub const BOT_BUBBLE_FIRST_SHARE: f64 = 0.2;
/// The share between a new head and the one above it.
pub const BOT_BUBBLE_SHARE_STEP: f64 = 0.12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BubbleOptions {
    pub side: Option<BotBubbleSide>,
    pub display_id: Option<i64>,
}

fn is_bubbled(list: &BotBubbleList, bot_id: &str) -> bool {
    list.bubbles.iter().any(|bubble| bubble.bot_id == bot_id)
}

fn with_recent(recents: &[String], bot_id: &str) -> Vec<String> {
    let mut next = Vec::with_capacity(BOT_BUBBLE_RECENT_LIMIT);
    next.push(bot_id.to_owned());
    for id in recents {
        if id != bot_id {
            next.push(id.clone());
            if next.len() == BOT_BUBBLE_RECENT_LIMIT {
                break;
            }
        }
    }
    next
}

fn round_share(share: f64) -> f64 {
    (share * 1000.0).round() / 1000.0
}

/// A y share on `side` that does not sit on a head already there.
pub fn free_bubble_share(bubbles: &[BotBubble], side: BotBubbleSide, display_id: Option<i64>) -> f64 {
    let taken: Vec<f64> = bubbles
        .iter()
        .filter(|bubble| bubble.placement.side == side && bubble.placement.display_id == display_id)
        .map(|bubble| bubble.placement.y)
        .collect();
    if taken.is_empty() {
        return BOT_BUBBLE_FIRST_SHARE;
    }
    let max_taken = taken.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let below = max_taken + BOT_BUBBLE_SHARE_STEP;
    if below <= 1.0 {
        return round_share(below);
    }
    // The side is full to the bottom: wrap to the first gap from the top.
    let mut share = 0.0;
    while share <= 1.0 {
        if taken.iter().all(|&y| (y - share).abs() >= BOT_BUBBLE_SHARE_STEP / 2.0) {
            return round_share(share);
        }
        share += BOT_BUBBLE_SHARE_STEP;
    }
    0.0
}

/// Add a head at the end. A Bot already out keeps its place. Past the limit the
/// oldest head goes back to recents.
pub fn bubble_bot(list: &BotBubbleList, bot_id: &str, options: BubbleOptions) -> BotBubbleList {
    if is_bubbled(list, bot_id) {
        return list.clone();
    }
    let side = options.side.unwrap_or(BotBubbleSide::Right);
    let display_id = options.display_id;
    let placement = BotBubblePlacement { side, y: free_bubble_share(&list.bubbles, side, display_id), display_id };
    let mut bubbles = list.bubbles.clone();
    bubbles.push(BotBubble { bot_id: bot_id.to_owned(), placement });
    let mut recents: Vec<String> = list.recents.iter().filter(|id| id.as_str() != bot_id).cloned().collect();
    let mut open_bot_id = list.open_bot_id.clone();
    while bubbles.len() > BOT_BUBBLE_LIMIT {
        let oldest = bubbles.remove(0);
        recents = with_recent(&recents, &oldest.bot_id);
        if open_bot_id.as_deref() == Some(oldest.bot_id.as_str()) {
            open_bot_id = None;
        }
    }
    BotBubbleList { bubbles, open_bot_id, recents }
}

/// Put a head away; it becomes the most recent entry.
pub fn close_bubble(list: &BotBubbleList, bot_id: &str) -> BotBubbleList {
    if !is_bubbled(list, bot_id) {
        return list.clone();
    }
    BotBubbleList {
        bubbles: list.bubbles.iter().filter(|b| b.bot_id != bot_id).cloned().collect(),
        open_bot_id: if list.open_bot_id.as_deref() == Some(bot_id) { None } else { list.open_bot_id.clone() },
        recents: with_recent(&list.recents, bot_id),
    }
}

/// Which head's mini chat is open. Only a bubbled Bot can open; `None` tucks it
/// away. With `if_open`, nothing changes unless that head's chat is the open one.
pub fn open_bubble(list: &BotBubbleList, bot_id: Option<&str>, if_open: Option<&str>) -> BotBubbleList {
    if let Some(required) = if_open
        && list.open_bot_id.as_deref() != Some(required)
    {
        return list.clone();
    }
    if let Some(id) = bot_id
        && !is_bubbled(list, id)
    {
        return list.clone();
    }
    if list.open_bot_id.as_deref() == bot_id {
        return list.clone();
    }
    BotBubbleList { open_bot_id: bot_id.map(str::to_owned), ..list.clone() }
}

pub fn move_bubble(list: &BotBubbleList, bot_id: &str, placement: BotBubblePlacement) -> BotBubbleList {
    if !is_bubbled(list, bot_id) {
        return list.clone();
    }
    BotBubbleList {
        bubbles: list
            .bubbles
            .iter()
            .map(|bubble| {
                if bubble.bot_id == bot_id {
                    BotBubble { bot_id: bot_id.to_owned(), placement }
                } else {
                    bubble.clone()
                }
            })
            .collect(),
        ..list.clone()
    }
}

pub fn forget_recent_bubble(list: &BotBubbleList, bot_id: &str) -> BotBubbleList {
    if !list.recents.iter().any(|id| id == bot_id) {
        return list.clone();
    }
    BotBubbleList { recents: list.recents.iter().filter(|id| id.as_str() != bot_id).cloned().collect(), ..list.clone() }
}

/// Drop heads and recents for Bots that no longer exist.
pub fn prune_bubbles(list: &BotBubbleList, existing_bot_ids: &HashSet<String>) -> BotBubbleList {
    let bubbles: Vec<BotBubble> =
        list.bubbles.iter().filter(|b| existing_bot_ids.contains(&b.bot_id)).cloned().collect();
    let recents: Vec<String> = list.recents.iter().filter(|id| existing_bot_ids.contains(*id)).cloned().collect();
    if bubbles.len() == list.bubbles.len() && recents.len() == list.recents.len() {
        return list.clone();
    }
    let open_bot_id = list.open_bot_id.as_ref().filter(|id| existing_bot_ids.contains(*id)).cloned();
    BotBubbleList { bubbles, open_bot_id, recents }
}

/// Heads on a display that went away (or with no display yet) move to the
/// primary display, keeping their side and height share.
pub fn move_bubbles_off_missing_displays(
    list: &BotBubbleList,
    live_display_ids: &HashSet<i64>,
    primary_display_id: i64,
) -> BotBubbleList {
    let mut changed = false;
    let bubbles: Vec<BotBubble> = list
        .bubbles
        .iter()
        .map(|bubble| {
            if let Some(display_id) = bubble.placement.display_id
                && live_display_ids.contains(&display_id)
            {
                return bubble.clone();
            }
            changed = true;
            BotBubble {
                bot_id: bubble.bot_id.clone(),
                placement: BotBubblePlacement { display_id: Some(primary_display_id), ..bubble.placement },
            }
        })
        .collect();
    if changed { BotBubbleList { bubbles, ..list.clone() } } else { list.clone() }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleAppSettings {
    pub bot_bubbles_enabled: Option<bool>,
    pub bot_bubbles_float_over_apps: Option<bool>,
}

/// `None` means on for both switches.
pub fn bot_bubble_settings_from(settings: BotBubbleAppSettings) -> BotBubbleSettings {
    BotBubbleSettings {
        enabled: settings.bot_bubbles_enabled != Some(false),
        float_over_apps: settings.bot_bubbles_float_over_apps != Some(false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotBubblePlatform {
    Darwin,
    Linux,
    Win32,
}

impl BotBubblePlatform {
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Darwin
        }
        #[cfg(target_os = "windows")]
        {
            Self::Win32
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

/// Electron passes clicks through a see-through window only on macOS (and Windows, which Aiden doesn't ship).
pub fn can_float_bot_bubbles_over_apps(platform: BotBubblePlatform) -> bool {
    platform == BotBubblePlatform::Darwin
}

pub fn resolve_bot_bubble_host(settings: BotBubbleSettings, platform: BotBubblePlatform) -> BotBubbleHost {
    if !settings.enabled {
        return BotBubbleHost::Off;
    }
    if settings.float_over_apps && can_float_bot_bubbles_over_apps(platform) {
        BotBubbleHost::Overlay
    } else {
        BotBubbleHost::Window
    }
}

pub fn bot_bubble_state_from(
    list: &BotBubbleList,
    settings: BotBubbleSettings,
    platform: BotBubblePlatform,
) -> BotBubbleState {
    BotBubbleState {
        bubbles: list.bubbles.clone(),
        open_bot_id: list.open_bot_id.clone(),
        recents: list.recents.clone(),
        settings,
        host: resolve_bot_bubble_host(settings, platform),
        float_over_apps_available: can_float_bot_bubbles_over_apps(platform),
    }
}

// ---- The saved file: `<userData>/bot-bubbles.json` ----

pub const BOT_BUBBLE_FILE_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleFileEntry {
    pub bot_id: String,
    pub side: BotBubbleSide,
    pub y: f64,
    pub display_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotBubbleFile {
    pub version: u32,
    pub bubbles: Vec<BotBubbleFileEntry>,
    pub recents: Vec<String>,
}

/// Read a saved list. Anything malformed, or another version, starts empty.
/// The open mini chat is never saved.
pub fn parse_bot_bubble_file(raw: &Value) -> BotBubbleList {
    let Some(map) = raw.as_object() else {
        return BotBubbleList::empty();
    };
    let version_ok =
        map.get("version").and_then(Value::as_u64).is_some_and(|v| v == u64::from(BOT_BUBBLE_FILE_VERSION));
    if !version_ok {
        return BotBubbleList::empty();
    }
    let Some(raw_bubbles) = map.get("bubbles").and_then(Value::as_array) else {
        return BotBubbleList::empty();
    };
    let Some(raw_recents) = map.get("recents").and_then(Value::as_array) else {
        return BotBubbleList::empty();
    };
    if raw_bubbles.len() > BOT_BUBBLE_LIMIT || raw_recents.len() > BOT_BUBBLE_RECENT_LIMIT {
        return BotBubbleList::empty();
    }

    let mut bubbles = Vec::with_capacity(raw_bubbles.len());
    let mut seen = HashSet::new();
    for item in raw_bubbles {
        let Some(entry) = item.as_object() else {
            return BotBubbleList::empty();
        };
        let Some(bot_id) = entry.get("botId").and_then(Value::as_str) else {
            return BotBubbleList::empty();
        };
        if !is_bot_bubble_bot_id(bot_id) || seen.contains(bot_id) {
            return BotBubbleList::empty();
        }
        let Some(y) = entry.get("y").and_then(Value::as_f64) else {
            return BotBubbleList::empty();
        };
        if !y.is_finite() || !(0.0..=1.0).contains(&y) {
            return BotBubbleList::empty();
        }
        if !entry.contains_key("displayId") {
            return BotBubbleList::empty();
        }
        let Some(placement) = parse_bot_bubble_placement(item) else {
            return BotBubbleList::empty();
        };
        seen.insert(bot_id.to_owned());
        bubbles.push(BotBubble { bot_id: bot_id.to_owned(), placement });
    }

    let mut recents = Vec::with_capacity(raw_recents.len());
    for item in raw_recents {
        let Some(id) = item.as_str() else {
            return BotBubbleList::empty();
        };
        if !is_bot_bubble_bot_id(id) || seen.contains(id) || recents.iter().any(|r| r == id) {
            return BotBubbleList::empty();
        }
        recents.push(id.to_owned());
    }

    BotBubbleList { bubbles, open_bot_id: None, recents }
}

pub fn serialize_bot_bubble_file(list: &BotBubbleList) -> BotBubbleFile {
    BotBubbleFile {
        version: BOT_BUBBLE_FILE_VERSION,
        bubbles: list
            .bubbles
            .iter()
            .map(|bubble| BotBubbleFileEntry {
                bot_id: bubble.bot_id.clone(),
                side: bubble.placement.side,
                y: bubble.placement.y,
                display_id: bubble.placement.display_id,
            })
            .collect(),
        recents: list.recents.clone(),
    }
}
