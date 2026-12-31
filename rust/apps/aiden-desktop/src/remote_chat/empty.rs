//! What a remote chat's scrollport shows without messages: loading, empty, or why it can't load
//! with the way to try again (`RemoteChatPane`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_shell::recovery::{RecoveryAction, RecoveryNotice, RecoveryStep, recovery_card};
use aiden_ui::{Pal, Type};
use rune::{El, col, text};

use super::{active, open_binding, refresh};
use crate::app::App;

/// The load failure's Try again button.
pub const REMOTE_CHAT_RETRY_KEY: &str = "remote-chat-retry";

#[derive(Hash)]
enum Empty<'a> {
    /// Messages, a live reply or an activity row draw instead.
    None,
    Loading,
    Failed {
        error: &'a str,
        host: &'a str,
    },
    /// The computer can't be reached and this one holds none of the chat; the dock's card says why.
    Unreached {
        host: &'a str,
    },
    NoMessages,
}

fn state(app: &App) -> Empty<'_> {
    let Some(pane) = app.peers.remote_ui.pane.as_ref() else { return Empty::Loading };
    let snap = &app.peers.remote_ui.transcript;
    let has_live = snap.streaming_text.as_deref().is_some_and(|s| !s.is_empty())
        || snap.streaming_reasoning.is_some()
        || snap.timeline.is_some();
    let host = pane.host.label.as_str();
    let unread = pane.transcript.revision.is_none() && snap.messages.is_empty() && !has_live;
    // An unreachable computer is the dock's fault to explain, not this chat's; and a read that is
    // still waiting on one is not loading.
    if unread && matches!(pane.host.availability, HostAvailability::Offline | HostAvailability::Blocked) {
        return Empty::Unreached { host };
    }
    if pane.loading_initial && !has_live {
        return Empty::Loading;
    }
    if !snap.messages.is_empty() || has_live {
        return Empty::None;
    }
    if unread && let Some(error) = pane.error.as_deref() {
        return Empty::Failed { error, host };
    }
    if snap.agent_activity.is_none() { Empty::NoMessages } else { Empty::None }
}

/// Cheap O(1) fingerprint of [`empty_state`] without constructing a Rune `El`. `None` on a local chat.
pub fn empty_state_fingerprint(app: &App) -> Option<u64> {
    if !active(app) {
        return None;
    }
    let mut h = DefaultHasher::new();
    state(app).hash(&mut h);
    Some(h.finish())
}

/// The scrollport's empty / loading / load-failure states (`RemoteChatPane`). `None` on a local chat.
pub fn empty_state(app: &App) -> Option<Option<El>> {
    if !active(app) {
        return None;
    }
    let (p, t, _) = crate::hosts::kit(app);
    Some(match state(app) {
        Empty::None => None,
        Empty::Loading => Some(loading(&p)),
        Empty::NoMessages => Some(empty("No messages yet", None, &p, &t)),
        Empty::Unreached { host } => {
            Some(empty("Messages haven’t loaded", Some(&format!("They are kept on {host}.")), &p, &t))
        }
        Empty::Failed { error, host } => {
            let notice = RecoveryNotice::new(
                "remote-chat-load-failed",
                "This chat could not be opened",
                error,
                format!("Nothing on {host} was changed."),
                RecoveryStep::new(RecoveryAction::Retry).key(REMOTE_CHAT_RETRY_KEY),
            )
            .blocked();
            let card = recovery_card::<App>(&notice, |s, _, _| retry(s), &p, &t);
            Some(centred().child(col().w_full().max_w(420.0).child(card)))
        }
    })
}

/// Try again: opens the chat's session afresh.
fn retry(app: &mut App) {
    if let Some((host_id, chat_id, ..)) = open_binding(app) {
        app.peers.open_remote_chat(&host_id, &chat_id);
        refresh(app);
    }
}

fn loading(p: &Pal) -> El {
    let bar = |w: f32, h: f32, end: bool| {
        let b = rune::el().w(w).h(h).radius(aiden_theme::generated::RADII.card).fill(p.well);
        if end { rune::row().w_full().justify_end().child(b) } else { rune::row().w_full().child(b) }
    };
    col()
        .key("remote-chat-loading")
        .role("status")
        .label("Loading conversation")
        .w_full()
        .gap(16.0)
        .py(32.0)
        .child(bar(192.0, 36.0, true))
        .child(bar(288.0, 64.0, false))
        .child(bar(144.0, 36.0, true))
}

fn centred() -> El {
    col().key("remote-chat-empty").w_full().items_center().justify_center().gap(6.0).px(24.0).py(40.0)
}

fn empty(title: &str, description: Option<&str>, p: &Pal, t: &Type) -> El {
    let mut out = centred().child(text(title.to_owned()).role("heading").font(t.strong).color(p.text));
    if let Some(d) = description {
        out = out.child(text(d.to_owned()).font(t.small).color(p.text2).wrap());
    }
    out
}
