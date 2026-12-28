//! The `/host/events` feed's Bot rows in both shapes (`aiden-remote-host-feed-source.ts`), for the
//! desktop and `aiden serve`.

use std::collections::HashMap;

use aiden_json::{Object, Value};

use super::handoffs::{BotHandoffAudience, project_bot_summary_for_audience};
use super::issues::project_bot_summary_issues_for_audience;

/// The feed's Bot rows as a desktop without `bot:handoffs` reads them, then as one with it.
pub struct HostFeedBotRows {
    /// A paused Bot reads as unavailable.
    pub legacy: Vec<Value>,
    /// A paused Bot reads as paused.
    pub handoffs: Vec<Value>,
}

/// The ids of the Bots in a `RemoteBotsHost::list()` answer.
pub fn listed_bot_ids(list: &Value) -> Vec<String> {
    listed(list).iter().filter_map(|bot| bot.get("id").and_then(Value::as_str).map(str::to_owned)).collect()
}

/// The rows of a `RemoteBotsHost::list()` answer, each with its Bot's live signals.
pub fn host_feed_bot_rows(list: &Value, signals: &HashMap<String, Object>) -> HostFeedBotRows {
    let rows = |handoffs: bool| {
        listed(list)
            .iter()
            .map(|bot| {
                // The open card count is a phone's field; the feed's rows don't carry it.
                let shown = project_bot_summary_for_audience(bot, BotHandoffAudience { handoffs });
                let mut row = project_bot_summary_issues_for_audience(&shown, false);
                let id = bot.get("id").and_then(Value::as_str).unwrap_or_default();
                if let (Value::Object(row), Some(live)) = (&mut row, signals.get(id)) {
                    for (key, value) in live.iter() {
                        row.insert(key.to_owned(), value.clone());
                    }
                }
                row
            })
            .collect()
    };
    HostFeedBotRows { legacy: rows(false), handoffs: rows(true) }
}

fn listed(list: &Value) -> &[Value] {
    list.get("bots").and_then(Value::as_array).map_or(&[], |bots| bots.as_slice())
}
