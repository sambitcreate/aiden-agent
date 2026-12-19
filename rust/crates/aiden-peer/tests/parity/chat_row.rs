//! port-of: renderer/components/sidebar/chat-row.test.tsx

use std::collections::BTreeSet;

use aiden_peer::hosts::host_chat_adapter::HostChatCapability::{self, MarkRead, Remove, Rename, Send};
use aiden_peer::hosts::sidebar_remote_groups::{
    RemoteChatRowAction,
    RemoteChatRowActionId::{self, MarkRead as Read, Open, Rename as Name},
    RemoteSidebarChat, remote_chat_row_actions,
};
use aiden_shared::chat_row_state::ChatRowState;

fn remote_chat() -> RemoteSidebarChat {
    RemoteSidebarChat {
        key: "remote:host-1:chat-1".into(),
        project_key: "remote:host-1:ws-1".into(),
        title: "Fix the build".into(),
        created_at: None,
        last_activity_at: None,
        host_id: "host-1".into(),
        host_label: "Studio Mac".into(),
        chat_id: "chat-1".into(),
        workspace_id: "ws-1".into(),
        row_state: ChatRowState::Idle,
        unread: true,
        last_run_failed: false,
        stale: false,
        revision: Some("rev-7".into()),
        attention_since: None,
        run_started_at: None,
        last_assistant_at: None,
        last_assistant_message_id: None,
        triage: None,
        attention_summary: None,
    }
}

fn ids(chat: &RemoteSidebarChat, granted: &[HostChatCapability]) -> Vec<RemoteChatRowActionId> {
    let granted: BTreeSet<_> = granted.iter().copied().collect();
    remote_chat_row_actions(chat, &granted).into_iter().map(|a| a.id).collect()
}

/// ts: remote rows offer only the actions the host grants
#[test]
fn remote_rows_offer_only_granted_actions() {
    assert_eq!(ids(&remote_chat(), &[]), [Open]);
    assert_eq!(ids(&remote_chat(), &[MarkRead]), [Open, Read]);
    assert_eq!(ids(&remote_chat(), &[Rename]), [Open, Name]);
    // Granted control the sidebar has no menu item for (delete, send) never adds one.
    assert_eq!(ids(&remote_chat(), &[MarkRead, Rename, Remove, Send]), [Open, Read, Name]);
}

/// ts: remote mark read needs an unread row and rename needs the host's revision
#[test]
fn mark_read_needs_unread_and_rename_needs_a_revision() {
    let read = RemoteSidebarChat { unread: false, ..remote_chat() };
    assert_eq!(ids(&read, &[MarkRead, Rename]), [Open, Name]);
    let unrevised = RemoteSidebarChat { revision: None, ..remote_chat() };
    assert_eq!(ids(&unrevised, &[MarkRead, Rename]), [Open, Read]);
}

/// ts: an offline host's rows keep Open but disable the actions that need the host
#[test]
fn an_offline_hosts_rows_disable_what_needs_the_host() {
    let stale = RemoteSidebarChat { stale: true, ..remote_chat() };
    assert_eq!(
        remote_chat_row_actions(&stale, &BTreeSet::from([MarkRead, Rename])),
        [(Open, false), (Read, true), (Name, true)].map(|(id, disabled)| RemoteChatRowAction { id, disabled })
    );
}
