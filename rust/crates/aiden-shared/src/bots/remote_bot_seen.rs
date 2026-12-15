//! The newest reply of each paired Mac's Bot this Mac has shown
//! (`renderer/lib/remote-bot-seen.ts`), so a newer one reads as unread (the dot on its row).
//!
//! Times are always the host's (`lastReplyAt` on its feed rows, and its session entries'
//! `createdAt`), never this Mac's clock. `hostSince` is the newest reply a host's Bots had when
//! this Mac first listed them: those replies start read. A host first listed with Bots but no
//! replies gets 0, so its first reply is unread. Only a revision 66 host reports every Bot's
//! reply, so the baseline waits for a listing whose every row it marked `summarized`.

use aiden_json::{Object, Value};
use indexmap::IndexMap;

use super::bot_live::{BotTranscriptEntry, bot_last_reply_at};

/// `REMOTE_BOT_SEEN_KEY`.
pub const REMOTE_BOT_SEEN_KEY: &str = "aiden-agent.remote-bots-seen.v1";
/// `REMOTE_BOT_SEEN_LIMIT`.
pub const REMOTE_BOT_SEEN_LIMIT: usize = 200;

/// `RemoteBotSeen`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteBotSeen {
    /// Each host's newest reply when this Mac first listed its Bots (0 when none had replied).
    pub host_since: IndexMap<String, i64>,
    /// The newest reply each remote Bot's chat showed here, by `hostId/botId`.
    pub seen_reply_at: IndexMap<String, i64>,
}

/// `RemoteBotListedRow`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteBotListedRow {
    /// The host's last reply time.
    pub last_reply_at: Option<i64>,
    /// Preview text.
    pub preview: Option<String>,
    /// The host read the Bot's summary (revision 66), so no `lastReplyAt` means no reply yet.
    pub summarized: bool,
}

fn valid_time_value(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n > 0.0 && *n <= 9_007_199_254_740_991.0 => Some(*n as i64),
        _ => None,
    }
}

fn valid_time(at: i64) -> bool {
    at > 0
}

fn valid_baseline_value(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n == 0.0 => Some(0),
        _ => valid_time_value(value),
    }
}

fn newest(times: IndexMap<String, i64>) -> IndexMap<String, i64> {
    if times.len() <= REMOTE_BOT_SEEN_LIMIT {
        return times;
    }
    let mut entries: Vec<(String, i64)> = times.into_iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    entries.truncate(REMOTE_BOT_SEEN_LIMIT);
    entries.into_iter().collect()
}

fn parse_times(value: Option<&Value>, baseline: bool) -> IndexMap<String, i64> {
    let mut out = IndexMap::new();
    let Some(Value::Object(times)) = value else { return out };
    for (key, at) in times {
        if key.is_empty() {
            continue;
        }
        let parsed = if baseline { valid_baseline_value(Some(at)) } else { valid_time_value(Some(at)) };
        if let Some(parsed) = parsed {
            out.insert(key.clone(), parsed);
        }
    }
    newest(out)
}

/// `parseRemoteBotSeen`: refuses what it can't trust.
pub fn parse_remote_bot_seen(raw: Option<&str>) -> RemoteBotSeen {
    let fresh = RemoteBotSeen::default();
    let Some(raw) = raw else { return fresh };
    let Ok(value) = aiden_json::parse(raw) else { return fresh };
    let Some(record) = value.as_object() else { return fresh };
    if record.get("version").and_then(Value::as_f64) != Some(2.0) {
        return fresh;
    }
    RemoteBotSeen {
        host_since: parse_times(record.get("hostSince"), true),
        seen_reply_at: parse_times(record.get("seenReplyAt"), false),
    }
}

fn times_value(times: &IndexMap<String, i64>) -> Value {
    let mut object = Object::new();
    for (key, at) in times {
        object.insert(key.clone(), Value::from(*at));
    }
    Value::Object(object)
}

/// `serializeRemoteBotSeen`.
pub fn serialize_remote_bot_seen(seen: &RemoteBotSeen) -> String {
    let mut object = Object::new();
    object.insert("version", Value::from(2.0));
    object.insert("hostSince", times_value(&seen.host_since));
    object.insert("seenReplyAt", times_value(&seen.seen_reply_at));
    aiden_json::to_string(&Value::Object(object))
}

/// `withRemoteBotHostListed`: sets a host's baseline the first time its Bots are listed here.
pub fn with_remote_bot_host_listed(seen: &RemoteBotSeen, host_id: &str, rows: &[RemoteBotListedRow]) -> RemoteBotSeen {
    if seen.host_since.contains_key(host_id) {
        return seen.clone();
    }
    if rows.is_empty() || !rows.iter().all(|row| row.summarized) {
        return seen.clone();
    }
    let known: Vec<i64> = rows.iter().filter_map(|row| row.last_reply_at).filter(|at| valid_time(*at)).collect();
    let since = if known.is_empty() { 0 } else { known.into_iter().max().unwrap_or(0) };
    let mut host_since = seen.host_since.clone();
    host_since.insert(host_id.to_owned(), since);
    RemoteBotSeen { host_since: newest(host_since), seen_reply_at: seen.seen_reply_at.clone() }
}

/// `withRemoteBotSeen`: the remote Bot's chat showed the reply at `reply_at`; the seen time only
/// moves forward.
pub fn with_remote_bot_seen(seen: &RemoteBotSeen, key: &str, reply_at: Option<i64>) -> RemoteBotSeen {
    let Some(reply_at) = reply_at.filter(|at| valid_time(*at)) else { return seen.clone() };
    if reply_at <= seen.seen_reply_at.get(key).copied().unwrap_or(0) {
        return seen.clone();
    }
    let mut seen_reply_at = seen.seen_reply_at.clone();
    seen_reply_at.insert(key.to_owned(), reply_at);
    RemoteBotSeen { host_since: seen.host_since.clone(), seen_reply_at: newest(seen_reply_at) }
}

/// `isRemoteBotUnread`: a reply newer than the newest one its chat showed here, or than its
/// host's baseline when it never showed one.
pub fn is_remote_bot_unread(seen: &RemoteBotSeen, host_id: &str, bot_id: &str, last_reply_at: Option<i64>) -> bool {
    let key = format!("{host_id}/{bot_id}");
    let baseline = seen.seen_reply_at.get(&key).copied().or_else(|| seen.host_since.get(host_id).copied());
    match (last_reply_at, baseline) {
        (Some(last), Some(baseline)) => last > baseline,
        _ => false,
    }
}

/// `remoteBotShownReplyAt`: the newest reply a remote Bot's chat shows, in the host's clock.
pub fn remote_bot_shown_reply_at(
    entries: Option<&[BotTranscriptEntry]>,
    feed_last_reply_at: Option<i64>,
) -> Option<i64> {
    let entries = entries.filter(|entries| !entries.is_empty())?;
    let mut reached: Option<i64> = None;
    for entry in entries {
        if let Some(at) = entry.at()
            && reached.is_none_or(|current| at > current)
        {
            reached = Some(at);
        }
    }
    if let (Some(feed), Some(reached)) = (feed_last_reply_at.filter(|at| valid_time(*at)), reached)
        && reached >= feed
    {
        return Some(feed);
    }
    bot_last_reply_at(entries)
}

/// The storage port for the per-window record.
pub trait RemoteBotSeenStorage {
    /// Read the stored record, or `None`.
    fn read(&self) -> Option<String>;
    /// Write the serialized record.
    fn write(&self, value: &str);
}

/// This window's record of what each paired Mac's Bot has shown, kept in step with storage.
#[derive(Debug, Clone, Default)]
pub struct RemoteBotSeenStore {
    current: RemoteBotSeen,
}

impl RemoteBotSeenStore {
    /// Load from storage.
    pub fn load(storage: &dyn RemoteBotSeenStorage) -> Self {
        Self { current: parse_remote_bot_seen(storage.read().as_deref()) }
    }

    /// The current record.
    pub fn seen(&self) -> &RemoteBotSeen {
        &self.current
    }

    fn set(&mut self, next: RemoteBotSeen, storage: &dyn RemoteBotSeenStorage) {
        self.current = next;
        storage.write(&serialize_remote_bot_seen(&self.current));
    }

    /// Sets a host's baseline the first time its Bots are listed here.
    pub fn mark_host_listed(&mut self, host_id: &str, rows: &[RemoteBotListedRow], storage: &dyn RemoteBotSeenStorage) {
        let next = with_remote_bot_host_listed(&self.current, host_id, rows);
        if next != self.current {
            self.set(next, storage);
        }
    }

    /// Records that the remote Bot's chat shows its reply at `reply_at`.
    pub fn mark_seen(&mut self, key: &str, reply_at: Option<i64>, storage: &dyn RemoteBotSeenStorage) {
        let next = with_remote_bot_seen(&self.current, key, reply_at);
        if next != self.current {
            self.set(next, storage);
        }
    }

    /// Reload after a storage event from another window.
    pub fn reload(&mut self, raw: Option<&str>) {
        self.current = parse_remote_bot_seen(raw);
    }
}
