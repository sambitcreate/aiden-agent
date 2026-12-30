//! A fork's lineage on a paired computer, as the open chat shows it (`RemoteChatLineage`).

use aiden_feature_peers::remote_chat_view::RemoteChatLineageView;
use aiden_json::Value;
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, HostChatCapability};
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

/// What the last `sync_composer` of the chat `key` took.
pub(super) fn shown_lineage<'a>(app: &'a App, key: &str) -> Option<&'a Value> {
    let ui = &app.peers.remote_ui;
    ui.shown_lineage.as_ref().filter(|_| ui.key.as_deref() == Some(key))
}

/// The lineage line: the source chat's title comes from its own feed row, so the line changes when
/// that row is renamed or gone (`sourceTitle` in `RemoteChatRoute`, `remote-chat-view.tsx:1717`).
pub(super) fn lineage_view(app: &App, host_id: &str, forked_from: Option<&Value>) -> Option<RemoteChatLineageView> {
    let source = forked_from?
        .get("chatId")
        .and_then(Value::as_str)
        .and_then(|id| feed_row(app, host_id, id).map(|row| (id.to_owned(), row_title(&row))));
    Some(RemoteChatLineageView {
        label: match &source {
            Some((_, title)) => aiden_transcript_core::chat_copy_view::forked_from_label(Some(title)),
            None => "Forked from another chat".to_owned(),
        },
        source_chat_id: source.map(|(id, _)| id),
    })
}
