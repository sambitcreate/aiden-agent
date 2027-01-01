//! Reading the open chat into the transcript, and the last few chats read, so going back to one
//! that has not changed skips turning its saved messages into the transcript's again.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use aiden_chats::store::ChatStoreError;
use aiden_json::{Object, Value};
use aiden_kernel::Slot;
use aiden_protocol::ChatMessage;

use crate::app::{App, stored_message};

/// Chats kept: the one on screen, and the one the person came from.
const KEPT: usize = 2;

/// The transcript messages made from one copy of a saved chat.
struct Opened {
    chat_id: String,
    /// The copy [`aiden_chats::ChatStore::get_shared`] answered: the same copy means the same
    /// file. The store decides how long the copy itself is kept.
    saved: Weak<Object>,
    messages: Vec<ChatMessage>,
}

/// Which saved copy is currently live in `App::transcript.messages`, so switching away moves the
/// vector back into [`OpenedCache::inactive`] without cloning every message.
struct ActiveOpened {
    chat_id: String,
    saved: Weak<Object>,
    /// What [`App::try_apply_transcript_settlement`] checks a settled turn against.
    head: aiden_chats::ChatSettlementHead,
    len: usize,
}

/// How long after a failed read the chat on screen is read again, and how often.
const READ_AGAIN_MS: i64 = 1_000;
const READ_AGAIN_TRIES: u8 = 5;

/// The chat on screen could not be read: its messages stay, and it is read again soon.
struct ReadAgain {
    at: i64,
    tries: u8,
}

#[derive(Default)]
struct OpenedCache {
    /// The chat whose messages `App::transcript` holds.
    shown: String,
    read_again: Option<ReadAgain>,
    active: Option<ActiveOpened>,
    inactive: VecDeque<Opened>,
}

/// The chats read last: the active transcript plus the most recent inactive chats (up to [`KEPT`]).
static OPENED: Slot<OpenedCache> = Slot::new_untracked_mut();

slot_feature!(
    /// The owner of the opened chats' transcripts.
    OpenedTranscripts,
    "opened-transcripts",
    [OPENED]
);

/// `chatForRenderer(chat).messages` as the transcript holds them.
pub(crate) fn transcript_messages(saved: &Object) -> Vec<ChatMessage> {
    let chat = aiden_chats::renderer::chat_for_renderer(saved);
    chat.get("messages").and_then(Value::as_array).into_iter().flatten().filter_map(stored_message).collect()
}

/// Reads the chat on screen again when it could not be read a moment ago, and says so when it still
/// can't be.
pub(crate) fn poll(app: &mut App, tx: &mut rune::Tx) -> bool {
    let now = app.now();
    let Some(cache) = app.kernel.slots.get_mut(&OPENED) else { return false };
    let Some(again) = &mut cache.read_again else { return false };
    if app.transcript.chat_id != cache.shown {
        cache.read_again = None;
        return false;
    }
    if now < again.at {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(again.at - now).unwrap_or(1)));
        return false;
    }
    again.at = now + READ_AGAIN_MS;
    again.tries += 1;
    let last = again.tries >= READ_AGAIN_TRIES;
    app.reload_transcript();
    let cache = app.kernel.slots.get_mut(&OPENED);
    if let Some(cache) = cache.filter(|cache| cache.read_again.is_some()) {
        if !last {
            tx.wake_after(std::time::Duration::from_millis(READ_AGAIN_MS as u64));
            return false;
        }
        cache.read_again = None;
        app.toast_now(
            aiden_ui::toast::ToastKind::Error,
            crate::view::CHAT_LOAD_ERROR_TITLE,
            Some("The newest messages may be missing here. They are still saved: open the chat again to see them."),
        );
    }
    app.sync();
    true
}

fn weak_matches(weak: &Weak<Object>, saved: &Arc<Object>) -> bool {
    weak.upgrade().is_some_and(|existing| Arc::ptr_eq(&existing, saved))
}

impl App {
    /// Re-reads the open chat into the transcript. A chat that is not stored yet (a draft) is
    /// empty; a chat that cannot be read sets [`App::chat_load_failed`], unless its messages are on
    /// screen: they stay (`chat.isError` with no messages), and it is read again soon ([`poll`]).
    pub fn reload_transcript(&mut self) {
        let chat_id = self.transcript.chat_id.clone();
        let loaded = match self.services.chats.get_shared(&chat_id) {
            Err(ChatStoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            loaded => loaded,
        };
        if loaded.is_err() && self.keep_shown_messages(&chat_id) {
            return;
        }
        self.chat_load_failed = loaded.is_err();
        let saved = loaded.ok().flatten();
        self.open_chat_fork_summary = saved
            .as_ref()
            .and_then(|chat| chat.get("forkedFrom"))
            .and_then(|fork| fork.get("summary"))
            .and_then(crate::chat_copy_export::summary_from_json);
        // A chat that can't be read keeps the label it had, as before.
        if !self.chat_load_failed {
            self.transcript.lead_chat_label = saved
                .as_ref()
                .and_then(|chat| chat.get("startedBy"))
                .and_then(|lineage| crate::chat_lead::ChatLeadName::of(self, lineage))
                .map(|lead| aiden_shell::host::from_lead_label(lead.lead()));
        }
        self.swap_opened_messages(&chat_id, saved.as_ref());
        // `ProviderFailureCallout` offers its action on the latest failed reply only.
        self.transcript.failure_actions =
            self.transcript.messages.last().filter(|m| m.provider_failure.is_some()).map(|m| {
                aiden_feature_transcript::host::FailureActions {
                    message_id: m.id.clone(),
                    busy: self.turns.live.contains_key(&chat_id) || self.turns.manual_compacting.contains_key(&chat_id),
                    switch_model: true,
                }
            });
        self.sync_subagents_transcript_snapshot();
        self.bump_transcript_find_rev();
    }

    /// Whether `chat_id`'s messages are on screen and stay there, to be read again soon.
    fn keep_shown_messages(&mut self, chat_id: &str) -> bool {
        let at = self.now() + READ_AGAIN_MS;
        let messages = !self.transcript.messages.is_empty();
        let Some(cache) = self.kernel.slots.get_mut(&OPENED).filter(|cache| messages && cache.shown == chat_id) else {
            return false;
        };
        cache.read_again.get_or_insert(ReadAgain { at, tries: 0 });
        true
    }

    /// Loads `saved`'s transcript messages into `self.transcript.messages`, parking the previous
    /// chat's vector so warm switches between chats move instead of cloning every message.
    fn swap_opened_messages(&mut self, chat_id: &str, saved: Option<&Arc<Object>>) {
        let Some(cache) = self.kernel.slots.get_mut(&OPENED) else {
            self.transcript.messages = saved.map(|s| transcript_messages(s)).unwrap_or_default();
            return;
        };
        chat_id.clone_into(&mut cache.shown);
        cache.read_again = None;
        // Fast path: same chat and same saved Arc still loaded cleanly in place.
        if let (Some(active), Some(saved)) = (cache.active.as_ref(), saved)
            && active.chat_id == chat_id
            && active.len == self.transcript.messages.len()
            && weak_matches(&active.saved, saved)
        {
            return;
        }
        // Park the outgoing chat's messages before replacing `self.transcript.messages`.
        let outgoing = std::mem::take(&mut self.transcript.messages);
        if let Some(active) = cache.active.take()
            && active.chat_id != chat_id
            && active.len == outgoing.len()
            && active.saved.strong_count() > 0
        {
            cache.inactive.retain(|other| other.chat_id != active.chat_id);
            cache.inactive.push_front(Opened { chat_id: active.chat_id, saved: active.saved, messages: outgoing });
        }
        cache.inactive.retain(|other| other.saved.strong_count() > 0);
        let Some(saved) = saved else {
            cache.inactive.truncate(KEPT);
            return;
        };
        let known = cache.inactive.iter().position(|chat| chat.chat_id == chat_id && weak_matches(&chat.saved, saved));
        let messages = match known.and_then(|at| cache.inactive.remove(at)) {
            Some(chat) => chat.messages,
            None => transcript_messages(saved),
        };
        cache.inactive.retain(|other| other.chat_id != chat_id);
        let len = messages.len();
        self.transcript.messages = messages;
        // The store keeps no copy of a very large chat, so its messages would never be used again.
        if Arc::strong_count(saved) > 1 {
            cache.active = Some(ActiveOpened {
                chat_id: chat_id.to_owned(),
                saved: Arc::downgrade(saved),
                head: aiden_chats::ChatSettlementHead::of(saved),
                len,
            });
            cache.inactive.truncate(KEPT.saturating_sub(1));
        } else {
            cache.inactive.truncate(KEPT);
        }
    }

    /// Adds a settled turn's reply to the open transcript, so the chat's other messages are not
    /// made again from the saved chat. `false` when the settlement does not follow the messages on
    /// screen ([`aiden_chats::apply_chat_turn_settlement`]): the caller then reads the chat again.
    pub(crate) fn try_apply_transcript_settlement(
        &mut self,
        chat_id: &str,
        settlement: &aiden_chats::ChatTurnSettlement,
    ) -> bool {
        let shown = self.transcript.messages.len();
        let Some(active) = self
            .kernel
            .slots
            .get_mut(&OPENED)
            .and_then(|cache| cache.active.as_mut())
            .filter(|active| active.chat_id == chat_id && active.len == shown)
        else {
            return false;
        };
        let reply = match &settlement.message {
            None => None,
            Some(message) => match stored_message(&Value::Object(message.clone())) {
                None => return false,
                reply => reply,
            },
        };
        let Ok(merge) = aiden_chats::apply_chat_turn_settlement(Some(&mut active.head), settlement) else {
            return false;
        };
        if let Some(reply) = reply {
            if merge == aiden_chats::ChatSettlementMerge::ReplaceLast {
                self.transcript.messages.pop();
            }
            self.transcript.messages.push(reply);
        }
        active.len = self.transcript.messages.len();
        // The copy these messages now stand for, so the next `reload_transcript` keeps them.
        if let Ok(Some(saved)) = self.services.chats.get_shared(chat_id)
            && aiden_chats::ChatSettlementHead::of(&saved) == active.head
        {
            active.saved = Arc::downgrade(&saved);
        }
        self.chat_load_failed = false;
        self.transcript.failure_actions =
            self.transcript.messages.last().filter(|m| m.provider_failure.is_some()).map(|m| {
                aiden_feature_transcript::host::FailureActions {
                    message_id: m.id.clone(),
                    busy: self.turns.live.contains_key(chat_id) || self.turns.manual_compacting.contains_key(chat_id),
                    switch_model: true,
                }
            });
        self.sync_subagents_transcript_snapshot();
        self.bump_transcript_find_rev();
        true
    }

    /// The live saved copy backing `self.transcript.messages`, when it matches `chat_id` unchanged.
    pub(crate) fn active_opened_source(&self, chat_id: &str) -> Option<Weak<Object>> {
        let active = self.kernel.slots.peek(&OPENED)?.active.as_ref()?;
        (active.chat_id == chat_id && active.len == self.transcript.messages.len() && active.saved.strong_count() > 0)
            .then(|| active.saved.clone())
    }

    /// A deleted chat's messages don't stay in memory.
    pub(crate) fn forget_opened_chat(&mut self, chat_id: &str) {
        if let Some(cache) = self.kernel.slots.get_mut(&OPENED) {
            if cache.active.as_ref().is_some_and(|active| active.chat_id == chat_id) {
                cache.active = None;
            }
            cache.inactive.retain(|chat| chat.chat_id != chat_id);
        }
        self.forget_priced_context();
    }

    /// Drops cached transcripts whose store copy was deleted or evicted (e.g. Quick Chat or child chat delete).
    pub(crate) fn prune_dead_opened_chats(&mut self) {
        let mut pruned = false;
        if let Some(cache) = self.kernel.slots.get_mut(&OPENED) {
            if cache.active.as_ref().is_some_and(|active| active.saved.strong_count() == 0) {
                cache.active = None;
                pruned = true;
            }
            let before = cache.inactive.len();
            cache.inactive.retain(|chat| chat.saved.strong_count() > 0);
            pruned |= cache.inactive.len() != before;
        }
        if pruned {
            self.prune_dead_priced_context();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail loudly")]
mod tests {
    use aiden_chats::store::{AppendMeta, NewChat};
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::json;
    use aiden_shell_core::route::Route;

    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};

    fn app(dir: &std::path::Path) -> App {
        let paths = test_profile(dir);
        bootstrap(&paths).unwrap();
        App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)))
    }

    fn say(app: &App, id: &str, content: &str) {
        let message = json!({"role": "user", "content": content});
        app.services.chats.append_message(id, &message, AppendMeta::default()).unwrap();
    }

    fn open(app: &mut App, id: &str) -> Vec<String> {
        app.navigate(Route::Chat { chat_id: id.to_owned() });
        app.sync();
        app.transcript.messages.iter().map(|m| m.content.as_str().to_owned()).collect()
    }

    fn kept(app: &App) -> Vec<&str> {
        let cache = app.kernel.slots.peek(&OPENED).unwrap();
        let mut ids = Vec::new();
        if let Some(active) = &cache.active {
            ids.push(active.chat_id.as_str());
        }
        ids.extend(cache.inactive.iter().map(|chat| chat.chat_id.as_str()));
        ids
    }

    #[test]
    fn going_back_to_a_chat_shows_what_is_saved_now_and_a_deleted_one_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        for id in ["a", "b", "c"] {
            app.services.chats.create(NewChat { id: Some(id.to_owned()), ..NewChat::default() }).unwrap();
            say(&app, id, id);
        }
        app.reload_chats();

        assert_eq!(open(&mut app, "a"), ["a"]);
        assert_eq!(open(&mut app, "b"), ["b"]);
        assert_eq!(open(&mut app, "a"), ["a"], "an unchanged chat");
        assert_eq!(open(&mut app, "b"), ["b"]);
        say(&app, "a", "more");
        assert_eq!(open(&mut app, "a"), ["a", "more"], "a chat that grew while it was away");
        assert_eq!(open(&mut app, "c"), ["c"]);
        assert_eq!(kept(&app), ["c", "a"], "only the last two stay in memory");

        app.forget_opened_chat("a");
        assert_eq!(kept(&app), ["c"]);
    }

    #[test]
    fn deleting_via_store_and_reload_chats_prunes_cached_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        for id in ["lead", "child"] {
            app.services.chats.create(NewChat { id: Some(id.to_owned()), ..NewChat::default() }).unwrap();
            say(&app, id, id);
        }
        app.reload_chats();
        assert_eq!(open(&mut app, "child"), ["child"]);
        assert_eq!(open(&mut app, "lead"), ["lead"]);
        assert_eq!(kept(&app), ["lead", "child"]);

        // Mirrors Quick Chat window / child-chat removal: store deletes the file, then reload_chats runs.
        app.services.chats.remove("child").unwrap();
        app.reload_chats();
        assert_eq!(kept(&app), ["lead"], "deleted chat's cached transcript is dropped on reload_chats");
    }
}
