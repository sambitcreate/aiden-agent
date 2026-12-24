//! Which chat a remote chat was forked from, and whether that holds its Send.

use aiden_json::Value;
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter, HostChatCapability};
use aiden_peer::hosts::remote_host_adapter::map_host_fork_lineage;

use super::{feed_row, lock, open_binding, row_title};
use crate::app::App;

/// `feedRowLineage`: a feed row's lineage, or nothing when the row carries none or a malformed one.
pub(super) fn feed_row_lineage(row: Option<&Value>) -> Option<Value> {
    let forked = row?.get("forkedFrom")?;
    if forked.is_null() {
        return None;
    }
    mapped_lineage(&serde_json::Value::from(forked))
}

/// `mapHostForkLineage` on a host's (serde) value, as this window's JSON.
pub(super) fn mapped_lineage(value: &serde_json::Value) -> Option<Value> {
    map_host_fork_lineage(value).ok().map(Value::from)
}

pub(super) fn holds_send(lineage: Option<&Value>) -> bool {
    aiden_chats::contracts::fork_summary_holds_send(lineage)
}

/// The lineage the pane shows: the chat's own read once it answered, else the feed row's.
pub(super) fn current_lineage(app: &App, _key: &str, row: Option<&Value>) -> Option<Value> {
    let listed = feed_row_lineage(row);
    let messages_window = open_binding(app)
        .is_some_and(|(_, _, adapter, _, _)| adapter.capabilities().contains(&HostChatCapability::MessagesWindow));
    lock(&app.peers.remote_ui.lineage).forked_from(listed.as_ref(), messages_window)
}

/// The row of the chat this one was forked from, while its host lists it.
pub(super) fn lineage_source(app: &App, host_id: &str, forked_from: Option<&Value>) -> Option<(String, String)> {
    let source_id = forked_from?.get("chatId").and_then(Value::as_str)?;
    feed_row(app, host_id, source_id).map(|row| (source_id.to_owned(), row_title(&row)))
}
