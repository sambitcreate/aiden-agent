//! What the window keeps for chats on other computers while another chat is open.

use crate::app::App;
use crate::peers::{PeerRoute, active_peer_route};

/// Whose draft the composer holds (`<Composer key={draftKey}>`): each remote chat and each
/// computer's new chat keeps its own, apart from this computer's chats.
pub fn draft_owner(app: &App) -> String {
    match active_peer_route(app) {
        Some(PeerRoute::Chat { host_id, chat_id }) => super::chat_key(&host_id, &chat_id),
        Some(PeerRoute::NewChat { host_id }) => super::chat_key(&host_id, ""),
        None => app.composer_chat_id(),
    }
}

/// Whether `owner` is a draft of a chat on another computer ([`draft_owner`]).
pub fn is_remote_owner(owner: &str) -> bool {
    owner.contains('\u{0}')
}

/// Drops what is unsent for every chat whose key starts with `prefix`: a deleted chat's, or all of
/// a forgotten computer's.
pub(super) fn forget_drafts(app: &mut App, prefix: &str) {
    app.composer_drafts.retain(|owner, _| !owner.starts_with(prefix));
    app.detached_sends.retain(|owner, _| !owner.starts_with(prefix));
}
