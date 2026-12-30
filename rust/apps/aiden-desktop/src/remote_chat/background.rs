//! Requests a remote chat sends to its computer, off the window's thread. The other computer can
//! take seconds to answer, or never answer: the window keeps drawing, and the next poll applies
//! what it said (`await control.send(...)` in the TS views).

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};

use aiden_composer_core::queue::{SettleOutcome, finish_steer_queued};
use rune::Tx;

use super::{lock, wake};
use crate::app::App;
use crate::peers::{PeerRoute, active_peer_route};

/// What to do with one answer, on the window's thread.
type Settle = Box<dyn FnOnce(&mut App, &mut Tx) + Send>;

/// The answers that wait for the next poll, and the chats whose new turn is on its way.
#[derive(Default)]
pub struct Requests {
    answers: Arc<Mutex<Vec<Settle>>>,
    /// Chats a turn was sent to and not answered yet, so nothing sends a second one meanwhile.
    pub(super) sending: BTreeSet<String>,
}

/// Runs `request` on the desktop runtime and gives its answer to `then` in a later poll.
pub(crate) fn run<T: Send + 'static>(
    app: &App,
    request: impl Future<Output = T> + Send + 'static,
    then: impl FnOnce(&mut App, &mut Tx, T) + Send + 'static,
) {
    let answers = Arc::clone(&app.peers.remote_ui.requests.answers);
    let done = wake(app);
    app.peers.spawn(async move {
        let answer = request.await;
        lock(&answers).push(Box::new(move |app, tx| then(app, tx, answer)));
        done();
    });
}

/// Applies the answers that came in. Returns whether there were any.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let answers = std::mem::take(&mut *lock(&app.peers.remote_ui.requests.answers));
    let any = !answers.is_empty();
    for settle in answers {
        settle(app, tx);
    }
    any
}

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

/// The other computer answered a message the composer sent from `owner`: the draft is consumed, or
/// comes back with the reason. After the person left, a refused text returns to that chat's draft.
pub(crate) fn settle_composer(app: &mut App, tx: &mut Tx, owner: &str, result: Result<(), String>) {
    if app.composer.sending && !app.detached_sends.contains_key(owner) && draft_owner(app) == owner {
        aiden_feature_composer::settle_send(app, result, tx);
        return;
    }
    app.settle_detached_send(owner, result.is_err());
    if let Err(error) = result {
        app.toast_error_now(&error, None);
    }
}

/// Leaves `text` in the composer of a remote chat that is not open (`saveComposerDraftText`).
pub(super) fn keep_draft(app: &mut App, owner: &str, text: &str) {
    app.composer_drafts.insert(owner.to_owned(), (rune::TextEdit::new(text), Vec::new()));
}

/// Drops what is unsent for every chat whose key starts with `prefix`: a deleted chat's, or all of
/// a forgotten computer's.
pub(super) fn forget_drafts(app: &mut App, prefix: &str) {
    app.composer_drafts.retain(|owner, _| !owner.starts_with(prefix));
    crate::composer::chips::forget(app, |owner| owner.starts_with(prefix));
    app.detached_sends.retain(|owner, _| !owner.starts_with(prefix));
}

/// Steers a claimed queue row into the host's run and settles it from the host's receipt.
pub(super) fn steer_row(
    app: &App,
    key: String,
    label: String,
    claimed: aiden_composer_core::queue::QueuedChatMessage,
    admit: impl Future<Output = Result<aiden_composer_core::queue::RunInputAdmission, ()>> + Send + 'static,
) {
    run(app, admit, move |app, _tx, result| {
        if !app.queue.holds(&key) {
            return;
        }
        let outcome = finish_steer_queued(app.queue.queue(&key), &claimed, result, false);
        crate::turns::queue::changed(app, &key);
        super::queue::report_steer(app, &label, outcome);
    });
}

/// Settles a claimed queue row whose turn was sent or refused: a refused one stays queued, paused,
/// for the person to resume or delete.
pub(super) fn settle_row(app: &mut App, key: &str, id: &str, sent: Result<(), String>) {
    let outcome = if sent.is_ok() { SettleOutcome::Sent } else { SettleOutcome::Failed };
    // The chat may have been deleted, or its computer forgotten, while the host was answering.
    if app.queue.holds(key) {
        crate::turns::queue::settle(app, key, id, outcome);
    }
    if let Err(error) = sent {
        app.toast_error_now(&error, None);
    }
}
