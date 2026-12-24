//! Opening a chat on a paired computer: starting its session apart from showing it, so a switch
//! can wait for the messages (`remote_chat::hold`), and the last transcripts kept in memory.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use aiden_feature_peers::host_recovery::host_fault_cause;
use aiden_feature_peers::remote_chat_view::RemoteChatViewSnapshot;
use aiden_json::Value;
use aiden_peer::hosts::chat_session_control::{ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatAdapter as _, Unsubscribe};
use aiden_peer::hosts::remote_chat_mapper::RemoteTranscript;
use aiden_peer::hosts::remote_chat_session::{
    RemoteChatSession, RemoteChatSessionOptions, RemoteChatSnapshot, RemoteTranscriptCache,
};
use aiden_peer::hosts::remote_host_adapter::RemoteHostAdapter;
use aiden_peer::hosts::remote_stream_translator::initial_remote_run_view;
use aiden_peer::types::PeerHostView;

use super::{DesktopPeersHost, lock};

/// How many remote chats keep their transcript in memory for an instant return.
const RECENT_TRANSCRIPTS: usize = 12;

/// The transcripts of the remote chats opened last, newest first. Memory only: another
/// computer's messages are never written to this one's disk.
#[derive(Default)]
pub struct RecentTranscripts {
    rows: Mutex<VecDeque<(String, RemoteTranscript)>>,
}

impl RecentTranscripts {
    fn read(&self, host_id: &str, chat_id: &str) -> Option<RemoteTranscript> {
        let rows = lock(&self.rows);
        rows.iter().find(|(host, row)| host == host_id && row.chat_id == chat_id).map(|(_, row)| row.clone())
    }

    fn write(&self, host_id: &str, transcript: &RemoteTranscript) {
        let mut rows = lock(&self.rows);
        rows.retain(|(host, row)| host != host_id || row.chat_id != transcript.chat_id);
        // A transcript without a revision was never read (a conflict clears it before re-reading).
        if transcript.revision.is_some() {
            rows.push_front((host_id.to_owned(), transcript.clone()));
            rows.truncate(RECENT_TRANSCRIPTS);
        }
    }

    /// Drops the chats of computers that are no longer paired.
    pub fn retain_hosts(&self, hosts: &[PeerHostView]) {
        lock(&self.rows).retain(|(host, _)| hosts.iter().any(|h| h.id == *host));
    }
}

/// Keeps each transcript a session reads in [`RecentTranscripts`]. The session itself always starts
/// empty, so it reads the newest window afresh; the window shows the kept one until then
/// ([`DesktopPeersHost::shown_snapshot`]).
struct ChatCache {
    recent: Arc<RecentTranscripts>,
    host_id: String,
}

impl RemoteTranscriptCache for ChatCache {
    fn read(&self) -> Option<RemoteTranscript> {
        None
    }
    fn write(&self, transcript: &RemoteTranscript) {
        self.recent.write(&self.host_id, transcript);
    }
}

/// A remote chat whose session runs but which the window does not show yet.
pub struct OpenedRemoteChat {
    host_id: String,
    chat_id: String,
    /// `None` when the computer is no longer paired.
    session: Option<(Arc<RemoteHostAdapter>, Arc<RemoteChatSession>, Arc<ChatSessionControl>)>,
    cleanups: Vec<Unsubscribe>,
    snapshot: RemoteChatViewSnapshot,
}

impl OpenedRemoteChat {
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn is_for(&self, host_id: &str, chat_id: &str) -> bool {
        self.host_id == host_id && self.chat_id == chat_id
    }

    /// Whether waiting longer shows nothing more: its messages are here, they failed to load, or
    /// its computer can't be asked.
    pub fn ready(&self) -> bool {
        if self.snapshot.transcript.revision.is_some() {
            return true;
        }
        let Some((_, session, _)) = &self.session else { return true };
        let live = session.get_snapshot();
        live.loaded
            || live.error.is_some()
            || matches!(live.status.availability, HostAvailability::Offline | HostAvailability::Blocked)
    }

    /// Ends the session of a switch that was abandoned.
    pub fn dispose(self) {
        end(self.session, self.cleanups);
    }
}

fn end(
    session: Option<(Arc<RemoteHostAdapter>, Arc<RemoteChatSession>, Arc<ChatSessionControl>)>,
    cleanups: Vec<Unsubscribe>,
) {
    for cleanup in cleanups {
        cleanup();
    }
    if let Some((_, session, ctrl)) = session {
        session.dispose();
        ctrl.detach();
    }
}

impl DesktopPeersHost {
    /// Takes over what the device scan and the paired computers' connections published since the
    /// last frame (`remote:peer-discovery` and `remote:peer-host-state`, which settings listens to in
    /// `peer-hosts-settings.tsx:62`). Returns whether the window must draw again.
    pub(super) fn apply_published(&mut self) -> bool {
        let discovery = lock(&self.discovery_state).clone();
        let scan_moved = discovery != self.cached_discovery;
        self.cached_discovery = discovery;
        let statuses = self.live_statuses();
        let hosts_moved = statuses != self.cached_statuses;
        if hosts_moved {
            self.sidebar.set_statuses(&statuses);
            self.cached_statuses = statuses;
        }
        scan_moved || hosts_moved
    }

    /// Opens `/host/<host_id>/chat/<chat_id>`'s session in place of the one that is open.
    pub fn open_remote_chat(&mut self, host_id: &str, chat_id: &str) {
        let opened = self.prepare_remote_chat(host_id, chat_id);
        self.adopt_remote_chat(opened);
    }

    /// Whether the window's remote chat is this one (open, or found to be unpaired).
    pub(crate) fn has_opened(&self, host_id: &str, chat_id: &str) -> bool {
        self.active_chat.as_ref().is_some_and(|c| c.host.id == host_id && c.transcript.chat_id == chat_id)
    }

    /// The open chat as the window shows it: its session, with the transcript kept from the last
    /// time it was open until the session's own read lands (which also brings the older pages).
    /// Actions on the chat use this revision, so the host checks them against what was on screen.
    pub(crate) fn shown_snapshot(&self, session: &RemoteChatSession) -> RemoteChatSnapshot {
        let mut live = session.get_snapshot();
        if !live.loaded
            && let Some(kept) = self.active_chat.as_ref().map(|chat| &chat.transcript)
            && kept.revision.is_some()
            && kept.chat_id == live.chat_id
        {
            live.transcript = RemoteTranscript { has_older: false, ..kept.clone() };
            live.loaded = true;
        }
        live
    }

    /// Why `host_id` can't be reached, from its live connection.
    pub(crate) fn host_fault_cause(&self, host_id: &str) -> Option<String> {
        let host = self.cached_hosts.iter().find(|h| h.id == host_id)?;
        let statuses = self.live_statuses();
        host_fault_cause(host, statuses.iter().find(|s| s.host_id == host_id))
    }

    /// Starts a chat's session beside the open one. Its messages arrive on the runtime; nothing
    /// here waits for the network.
    pub(crate) fn prepare_remote_chat(&mut self, host_id: &str, chat_id: &str) -> OpenedRemoteChat {
        self.refresh_sync();
        let handle = self.runtime_handle();
        let host_view = self.cached_hosts.iter().find(|h| h.id == host_id).cloned();
        let host = self.live_host(host_id);
        let feed = self.manager.feed_snapshot(host_id).ok().flatten();
        let row = feed
            .as_ref()
            .and_then(|feed| feed.summaries.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(chat_id)));
        let title = row
            .and_then(|row| row.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("Chat {chat_id}"), str::to_owned);
        if feed.is_some() && row.is_none() {
            // Its computer no longer lists the chat: read it again rather than show a deleted one.
            self.remote_ui.recent.write(host_id, &unread(chat_id));
        }
        let can_write = host_view.as_ref().is_some_and(|h| h.capabilities.iter().any(|c| c == "chat:write"));

        let mut session = None;
        let mut cleanups: Vec<Unsubscribe> = Vec::new();
        if let Some(view) = host_view.as_ref() {
            let entered = handle.as_ref().map(tokio::runtime::Handle::enter);
            let adapter = self.host_adapter(view);
            drop(entered);
            // The adapter's first status read, from this computer's own connection list.
            let first = Arc::clone(&adapter);
            self.run_async(async move { first.ready().await });
            let chat = RemoteChatSession::new(RemoteChatSessionOptions {
                adapter: adapter.clone(),
                chat_id: chat_id.to_owned(),
                cache: Some(Arc::new(ChatCache {
                    recent: Arc::clone(&self.remote_ui.recent),
                    host_id: host_id.to_owned(),
                })),
                frame: None,
            });
            let ctrl = ChatSessionControl::new(
                adapter.clone(),
                ChatSessionRef::new(host_id, chat_id),
                Arc::clone(&self.intent_ledger),
            );
            if let Ok(ctrl) = ctrl {
                // NOTE R-peers: the chat follows the host live (`useRemoteChatSession` +
                // `useChatSessionControl`): saved window, run frames and reconciliation.
                let wake_session = Arc::clone(&self.ui_wake);
                let wake_ctrl = Arc::clone(&self.ui_wake);
                cleanups.push(chat.subscribe(Arc::new(move || wake_session())));
                cleanups.push(ctrl.subscribe(Arc::new(move || wake_ctrl())));
                let _entered = handle.as_ref().map(tokio::runtime::Handle::enter);
                cleanups.push(ctrl.attach());
                chat.start();
                session = Some((adapter, chat, ctrl));
            }
        }

        OpenedRemoteChat {
            host_id: host_id.to_owned(),
            chat_id: chat_id.to_owned(),
            session,
            cleanups,
            snapshot: RemoteChatViewSnapshot {
                title,
                host,
                transcript: self.remote_ui.recent.read(host_id, chat_id).unwrap_or_else(|| unread(chat_id)),
                run: initial_remote_run_view(None, Some(chat_id.to_owned())),
                loading_initial: false,
                loading_older: false,
                error: None,
                unresolved: None,
                elsewhere: None,
                recovery_error: None,
                reconnecting: false,
                can_respond_approval: can_write,
                can_answer_question: can_write,
                can_rename: can_write,
                can_delete: can_write,
                lineage: None,
                unresolved_fork: false,
                question_refusal: None,
                approval_refusal: None,
                retry_refusal: None,
                deciding_approval_id: None,
            },
        }
    }

    /// Makes `opened` the window's remote chat and ends the one before it.
    pub(crate) fn adopt_remote_chat(&mut self, opened: OpenedRemoteChat) {
        self.close_remote_chat();
        self.active_session = opened.session;
        self.session_cleanups = opened.cleanups;
        self.active_chat = Some(opened.snapshot);
    }

    /// Ends the window's remote chat, if one is open. Its transcript stays among the recent ones.
    pub(crate) fn close_remote_chat(&mut self) {
        end(self.active_session.take(), std::mem::take(&mut self.session_cleanups));
        self.active_chat = None;
    }
}

fn unread(chat_id: &str) -> RemoteTranscript {
    RemoteTranscript {
        chat_id: chat_id.to_owned(),
        revision: None,
        messages: Vec::new(),
        has_older: false,
        model: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(chat_id: &str, revision: &str) -> RemoteTranscript {
        RemoteTranscript { revision: Some(revision.to_owned()), ..unread(chat_id) }
    }

    #[test]
    fn the_newest_read_of_each_chat_is_kept_up_to_the_cap() {
        let recent = RecentTranscripts::default();
        for n in 0..=RECENT_TRANSCRIPTS {
            recent.write("host-b", &read(&format!("chat-{n}"), "1"));
        }
        assert!(recent.read("host-b", "chat-0").is_none(), "the oldest makes room");
        recent.write("host-b", &read("chat-1", "2"));
        assert_eq!(recent.read("host-b", "chat-1").and_then(|t| t.revision).as_deref(), Some("2"));
        assert!(recent.read("host-c", "chat-1").is_none(), "chats belong to their computer");
    }

    #[test]
    fn a_cleared_transcript_and_a_forgotten_computer_leave_nothing_behind() {
        let recent = RecentTranscripts::default();
        recent.write("host-b", &read("chat-1", "1"));
        recent.write("host-b", &unread("chat-1"));
        assert!(recent.read("host-b", "chat-1").is_none());

        recent.write("host-b", &read("chat-2", "1"));
        recent.retain_hosts(&[]);
        assert!(recent.read("host-b", "chat-2").is_none());
    }
}
