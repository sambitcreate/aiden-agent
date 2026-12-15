//! The Bots sidebar's per-device preferences (`renderer/lib/bot-sidebar-preferences.ts`):
//! which Bot is pinned, when each Bot's chat was last open on this Mac, and the newest reply
//! seen in it. Not part of BotDefinition, never synced to phones.

use std::collections::HashSet;

use aiden_json::{Object, Value};
use indexmap::IndexMap;

/// `BOT_LAST_VIEWED_LIMIT`.
pub const BOT_LAST_VIEWED_LIMIT: usize = 200;
/// `BOT_SIDEBAR_PREFERENCES_KEY`.
pub const BOT_SIDEBAR_PREFERENCES_KEY: &str = "aiden-agent.bots-sidebar.v1";

/// `BotSidebarPreferences`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotSidebarPreferences {
    /// When the record began.
    pub since: i64,
    /// Pinned Bot id.
    pub pinned_bot_id: Option<String>,
    /// When each Bot's chat was last open here.
    pub last_viewed: IndexMap<String, i64>,
    /// The newest reply each Bot's chat showed here.
    pub seen_reply_at: IndexMap<String, i64>,
}

fn fresh(now: i64) -> BotSidebarPreferences {
    BotSidebarPreferences {
        since: now,
        pinned_bot_id: None,
        last_viewed: IndexMap::new(),
        seen_reply_at: IndexMap::new(),
    }
}

fn valid_time(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n > 0.0 && *n <= 9_007_199_254_740_991.0 => Some(*n as i64),
        _ => None,
    }
}

fn newest(last_viewed: IndexMap<String, i64>) -> IndexMap<String, i64> {
    if last_viewed.len() <= BOT_LAST_VIEWED_LIMIT {
        return last_viewed;
    }
    let mut entries: Vec<(String, i64)> = last_viewed.into_iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    entries.truncate(BOT_LAST_VIEWED_LIMIT);
    entries.into_iter().collect()
}

fn parse_times(value: Option<&Value>, now: i64) -> IndexMap<String, i64> {
    let mut times = IndexMap::new();
    if let Some(Value::Object(object)) = value {
        for (bot_id, at) in object {
            if bot_id.is_empty() {
                continue;
            }
            if let Some(at) = valid_time(Some(at)) {
                times.insert(bot_id.clone(), at.min(now));
            }
        }
    }
    newest(times)
}

/// `parseBotSidebarPreferences`: a missing, malformed or newer record reads as fresh.
pub fn parse_bot_sidebar_preferences(raw: Option<&str>, now: i64) -> BotSidebarPreferences {
    let Some(raw) = raw else { return fresh(now) };
    let Ok(value) = aiden_json::parse(raw) else { return fresh(now) };
    let Some(record) = value.as_object() else { return fresh(now) };
    if record.get("version").and_then(Value::as_f64) != Some(1.0) {
        return fresh(now);
    }
    BotSidebarPreferences {
        since: valid_time(record.get("since")).map_or(now, |since| since.min(now)),
        pinned_bot_id: record.get("pinnedBotId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned),
        last_viewed: parse_times(record.get("lastViewed"), now),
        seen_reply_at: parse_times(record.get("seenReplyAt"), now),
    }
}

fn times_value(times: &IndexMap<String, i64>) -> Value {
    let mut object = Object::new();
    for (bot_id, at) in times {
        object.insert(bot_id.clone(), Value::from(*at));
    }
    Value::Object(object)
}

/// `serializeBotSidebarPreferences`.
pub fn serialize_bot_sidebar_preferences(preferences: &BotSidebarPreferences) -> String {
    let mut object = Object::new();
    object.insert("version", Value::from(1.0));
    object.insert("since", Value::from(preferences.since));
    object.insert(
        "pinnedBotId",
        match &preferences.pinned_bot_id {
            Some(id) => Value::from(id.as_str()),
            None => Value::Null,
        },
    );
    object.insert("lastViewed", times_value(&preferences.last_viewed));
    object.insert("seenReplyAt", times_value(&preferences.seen_reply_at));
    aiden_json::to_string(&Value::Object(object))
}

/// `withPinnedBot`.
pub fn with_pinned_bot(preferences: &BotSidebarPreferences, bot_id: Option<&str>) -> BotSidebarPreferences {
    let same = match (&preferences.pinned_bot_id, bot_id) {
        (None, None) => true,
        (Some(left), Some(right)) => left == right,
        _ => false,
    };
    if same {
        return preferences.clone();
    }
    let mut next = preferences.clone();
    next.pinned_bot_id = bot_id.map(str::to_owned);
    next
}

fn newest_entry(mut times: IndexMap<String, i64>, bot_id: &str, at: i64) -> IndexMap<String, i64> {
    times.insert(bot_id.to_owned(), at);
    newest(times)
}

/// `withBotViewed`: the chat was open at `at`, showing replies up to `reply_at`; both only move
/// forward.
pub fn with_bot_viewed(
    preferences: &BotSidebarPreferences,
    bot_id: &str,
    at: i64,
    reply_at: Option<i64>,
) -> BotSidebarPreferences {
    let viewed = at > preferences.last_viewed.get(bot_id).copied().unwrap_or(0);
    let seen = reply_at.is_some_and(|reply| reply > preferences.seen_reply_at.get(bot_id).copied().unwrap_or(0));
    if !viewed && !seen {
        return preferences.clone();
    }
    let mut next = preferences.clone();
    if viewed {
        next.last_viewed = newest_entry(std::mem::take(&mut next.last_viewed), bot_id, at);
    }
    if seen && let Some(reply_at) = reply_at {
        next.seen_reply_at = newest_entry(std::mem::take(&mut next.seen_reply_at), bot_id, reply_at);
    }
    next
}

/// `withBotReplySeen`: mark a reply read without opening its chat.
pub fn with_bot_reply_seen(
    preferences: &BotSidebarPreferences,
    bot_id: &str,
    reply_at: Option<i64>,
) -> BotSidebarPreferences {
    let Some(reply_at) = reply_at.filter(|reply| *reply > preferences.seen_reply_at.get(bot_id).copied().unwrap_or(0))
    else {
        return preferences.clone();
    };
    let mut next = preferences.clone();
    next.seen_reply_at = newest_entry(std::mem::take(&mut next.seen_reply_at), bot_id, reply_at);
    next
}

/// `withoutMissingBots`: an empty live set means the list is loading, not that every Bot was
/// deleted, so it never prunes.
pub fn without_missing_bots(preferences: &BotSidebarPreferences, live_ids: &HashSet<String>) -> BotSidebarPreferences {
    if live_ids.is_empty() {
        return preferences.clone();
    }
    let pin_gone = preferences.pinned_bot_id.as_ref().is_some_and(|pinned| !live_ids.contains(pinned));
    let kept: IndexMap<String, i64> = preferences
        .last_viewed
        .iter()
        .filter(|(bot_id, _)| live_ids.contains(*bot_id))
        .map(|(bot_id, at)| (bot_id.clone(), *at))
        .collect();
    let kept_seen: IndexMap<String, i64> = preferences
        .seen_reply_at
        .iter()
        .filter(|(bot_id, _)| live_ids.contains(*bot_id))
        .map(|(bot_id, at)| (bot_id.clone(), *at))
        .collect();
    if !pin_gone && kept.len() == preferences.last_viewed.len() && kept_seen.len() == preferences.seen_reply_at.len() {
        return preferences.clone();
    }
    let mut next = preferences.clone();
    if pin_gone {
        next.pinned_bot_id = None;
    }
    next.last_viewed = kept;
    next.seen_reply_at = kept_seen;
    next
}

/// `withoutBot`: a deleted Bot leaves no pin and no view behind.
pub fn without_bot(preferences: &BotSidebarPreferences, bot_id: &str) -> BotSidebarPreferences {
    let pinned = preferences.pinned_bot_id.as_deref() == Some(bot_id);
    if !pinned && !preferences.last_viewed.contains_key(bot_id) && !preferences.seen_reply_at.contains_key(bot_id) {
        return preferences.clone();
    }
    let mut next = preferences.clone();
    if pinned {
        next.pinned_bot_id = None;
    }
    next.last_viewed.shift_remove(bot_id);
    next.seen_reply_at.shift_remove(bot_id);
    next
}

/// `isBotUnread`: a reply newer than the newest one its chat showed here, or than the record's
/// start when it never showed one.
pub fn is_bot_unread(preferences: &BotSidebarPreferences, bot_id: &str, last_reply_at: Option<i64>) -> bool {
    last_reply_at.is_some_and(|last| last > preferences.seen_reply_at.get(bot_id).copied().unwrap_or(preferences.since))
}

/// `lastViewedBotId`: the newest view among Bots that still exist.
pub fn last_viewed_bot_id(preferences: &BotSidebarPreferences, live_ids: &HashSet<String>) -> Option<String> {
    let mut best: Option<String> = None;
    let mut best_at = i64::MIN;
    for (bot_id, at) in &preferences.last_viewed {
        if live_ids.contains(bot_id) && *at > best_at {
            best = Some(bot_id.clone());
            best_at = *at;
        }
    }
    best
}
