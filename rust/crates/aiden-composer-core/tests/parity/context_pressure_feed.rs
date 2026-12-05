//! port-of: renderer/lib/context-pressure-feed.test.ts

use aiden_composer_core::context_pressure_feed::{ContextPressureFeed, FeedEffect, FetchTicket};

/// A reading is reduced to its `contextTokens`.
type Reading = u32;

#[derive(Debug, Clone, PartialEq)]
struct History {
    chat_id: Option<String>,
    tokens: Option<Reading>,
}

fn history(chat_id: Option<&str>, tokens: Option<Reading>) -> History {
    History { chat_id: chat_id.map(str::to_owned), tokens }
}

struct Request {
    ticket: FetchTicket,
    chat_id: String,
    draft: Option<String>,
}

/// The TypeScript `harness()`: records publishes and fetches, and holds the draft timer.
struct Harness {
    feed: ContextPressureFeed<String>,
    published: Vec<Option<Reading>>,
    histories: Vec<History>,
    requests: Vec<Request>,
    timer_armed: bool,
}

impl Harness {
    fn new(publishes_history: bool) -> Self {
        Self {
            feed: ContextPressureFeed::new(publishes_history),
            published: Vec::new(),
            histories: Vec::new(),
            requests: Vec::new(),
            timer_armed: false,
        }
    }

    fn apply(&mut self, effects: Vec<FeedEffect<String, Reading>>) {
        for effect in effects {
            match effect {
                FeedEffect::Fetch { ticket, chat_id, draft } => self.requests.push(Request { ticket, chat_id, draft }),
                FeedEffect::Publish(pressure) => self.published.push(pressure),
                FeedEffect::PublishHistory(pressure, chat_id) => {
                    self.histories.push(History { chat_id, tokens: pressure });
                }
                FeedEffect::ScheduleDraftRefresh { .. } => self.timer_armed = true,
                FeedEffect::CancelDraftRefresh => self.timer_armed = false,
            }
        }
    }

    fn show_chat(&mut self, chat_id: Option<&str>) {
        let effects = self.feed.show_chat(chat_id);
        self.apply(effects);
    }
    fn refresh(&mut self) {
        let effects = self.feed.refresh();
        self.apply(effects);
    }
    fn draft_changed(&mut self, draft: Option<&str>) {
        let effects = self.feed.draft_changed(draft.map(str::to_owned));
        self.apply(effects);
    }
    fn set_live(&mut self, live: bool) {
        let effects = self.feed.set_live(live);
        self.apply(effects);
    }
    fn set_scope(&mut self, scope: &str) {
        let effects = self.feed.set_scope(scope);
        self.apply(effects);
    }
    fn pushed(&mut self, chat_id: &str, tokens: Reading) {
        let effects = self.feed.pushed(chat_id, Some(tokens));
        self.apply(effects);
    }
    fn fire_timers(&mut self) {
        if std::mem::take(&mut self.timer_armed) {
            let effects = self.feed.draft_timer_fired();
            self.apply(effects);
        }
    }
    fn resolve(&mut self, index: usize, tokens: Reading) {
        let ticket = self.requests[index].ticket.clone();
        let effects = self.feed.resolved::<Reading, ()>(&ticket, Ok(Some(tokens)));
        self.apply(effects);
    }
    fn reject(&mut self, index: usize) {
        let ticket = self.requests[index].ticket.clone();
        let effects = self.feed.resolved::<Reading, &str>(&ticket, Err("offline"));
        self.apply(effects);
    }
    fn drafts(&self) -> Vec<Option<&str>> {
        self.requests.iter().map(|request| request.draft.as_deref()).collect()
    }
}

/// ts: switching chats clears the old reading and drops its in-flight response
#[test]
fn switching_chats_clears_the_old_reading_and_drops_its_in_flight_response() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.refresh();
    h.show_chat(Some("b"));
    assert_eq!(h.published, [None, None]);
    h.resolve(0, 900);
    assert_eq!(h.published, [None, None], "chat a's reading must not paint chat b");
    h.refresh();
    assert_eq!(h.requests[1].chat_id, "b");
    h.resolve(1, 100);
    assert_eq!(h.published, [None, None, Some(100)]);
}

/// ts: the draft-free history follows every trigger except typing, even with a saved draft
#[test]
fn the_draft_free_history_follows_every_trigger_except_typing_even_with_a_saved_draft() {
    let mut h = Harness::new(true);
    h.show_chat(Some("a"));
    // The reopened chat restores its draft before the first ambient read.
    h.draft_changed(Some("saved draft"));
    h.refresh();
    assert_eq!(h.drafts(), [Some("saved draft"), None]);
    h.resolve(0, 150);
    h.resolve(1, 120);
    assert_eq!(h.published, [None, Some(150)]);
    assert_eq!(h.histories, [history(Some("a"), None), history(Some("a"), Some(120))]);

    // Typing re-prices only the meter.
    h.fire_timers();
    assert_eq!(h.requests.len(), 3);
    h.resolve(2, 160);
    assert_eq!(h.histories.last(), Some(&history(Some("a"), Some(120))));

    // A cleared draft's reading is the history, and a chat switch clears it.
    h.draft_changed(None);
    h.fire_timers();
    h.resolve(3, 121);
    h.show_chat(Some("b"));
    assert_eq!(h.histories[h.histories.len() - 2..], [history(Some("a"), Some(121)), history(Some("b"), None)]);
}

/// ts: an older draft-free history response never overwrites a newer one
#[test]
fn an_older_draft_free_history_response_never_overwrites_a_newer_one() {
    let mut h = Harness::new(true);
    h.show_chat(Some("a"));
    h.draft_changed(Some("saved draft"));
    h.refresh();
    // The user clears the draft and switches models before the history read returns.
    h.draft_changed(None);
    h.refresh();
    assert_eq!(h.drafts(), [Some("saved draft"), None, None]);
    h.resolve(2, 90);
    h.resolve(1, 140);
    h.resolve(0, 150);
    assert_eq!(h.histories, [history(Some("a"), None), history(Some("a"), Some(90))]);
    assert_eq!(h.published, [None, Some(90)]);
}

/// ts: switching chats cancels a pending draft refresh from the previous chat
#[test]
fn switching_chats_cancels_a_pending_draft_refresh_from_the_previous_chat() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.draft_changed(Some("long draft for a"));
    h.show_chat(Some("b"));
    assert!(!h.timer_armed);
    assert!(!h.feed.draft_refresh_pending());
    h.fire_timers();
    assert!(h.requests.is_empty());
}

/// ts: pushes for another chat never reach the meter
#[test]
fn pushes_for_another_chat_never_reach_the_meter() {
    let mut h = Harness::new(false);
    h.show_chat(Some("b"));
    h.set_live(true);
    h.pushed("a", 5);
    h.pushed("b", 7);
    assert_eq!(h.published, [None, Some(7)]);
}

/// ts: a live generation cancels the post-send draft refresh and ignores ambient reads
#[test]
fn a_live_generation_cancels_the_post_send_draft_refresh_and_ignores_ambient_reads() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    // Typing arms a refresh; an ambient read is in flight when the user sends.
    h.refresh();
    h.draft_changed(Some(""));
    h.set_live(true);
    assert!(!h.timer_armed, "the draft reset refresh must not fire mid-turn");
    h.resolve(0, 10);
    // Live stream readings still land.
    h.pushed("a", 50);
    // Ambient triggers during the turn are skipped.
    h.refresh();
    h.draft_changed(Some("typing while it runs"));
    h.fire_timers();
    assert_eq!(h.requests.len(), 1);
    assert_eq!(h.published, [None, Some(50)]);
    // Once the turn settles, ambient reads resume.
    h.set_live(false);
    h.refresh();
    h.resolve(1, 60);
    assert_eq!(h.published, [None, Some(50), Some(60)]);
}

/// ts: only the newest ambient request publishes and failures keep the last reading
#[test]
fn only_the_newest_ambient_request_publishes_and_failures_keep_the_last_reading() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.refresh();
    h.draft_changed(Some("draft"));
    h.fire_timers();
    assert_eq!(h.requests[1].draft.as_deref(), Some("draft"));
    h.resolve(1, 2);
    h.resolve(0, 1);
    assert_eq!(h.published, [None, Some(2)]);

    let mut failing = Harness::new(false);
    failing.published = h.published.clone();
    failing.show_chat(Some("a"));
    failing.refresh();
    failing.reject(0);
    assert_eq!(failing.published, [None, Some(2), None]);
}

/// ts: an unsaved draft chat never requests a projection
#[test]
fn an_unsaved_draft_chat_never_requests_a_projection() {
    let mut h = Harness::new(false);
    h.show_chat(None);
    h.refresh();
    assert!(h.requests.is_empty());
}

/// ts: ambient refreshes keep pricing the composer draft until it is cleared
#[test]
fn ambient_refreshes_keep_pricing_the_composer_draft_until_it_is_cleared() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.draft_changed(Some("half-written question"));
    h.fire_timers();
    // A model switch or turn settle refreshes without a new draft event.
    h.refresh();
    assert_eq!(h.drafts(), [Some("half-written question"), Some("half-written question")]);
    // Sending clears the composer; later refreshes price no draft.
    h.draft_changed(None);
    h.fire_timers();
    h.refresh();
    assert_eq!(h.requests[2].draft, None);
    assert_eq!(h.requests[3].draft, None);
    // A chat switch never carries the previous chat's draft.
    h.draft_changed(Some("for chat a only"));
    h.show_chat(Some("b"));
    h.refresh();
    assert_eq!(h.requests[4].chat_id, "b");
    assert_eq!(h.requests[4].draft, None);
}

/// ts: a push outside a live turn re-reads with the live selection instead of painting
#[test]
fn a_push_outside_a_live_turn_re_reads_with_the_live_selection_instead_of_painting() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.draft_changed(Some("draft"));
    h.fire_timers();
    h.resolve(0, 10);
    // Manual compaction: main prices the persisted model with no draft.
    h.pushed("a", 999);
    assert_eq!(h.published, [None, Some(10)], "the persisted-model reading never paints");
    assert_eq!(h.requests.len(), 2);
    assert_eq!(h.requests[1].draft.as_deref(), Some("draft"));
    h.resolve(1, 4);
    assert_eq!(h.published, [None, Some(10), Some(4)]);
    h.pushed("b", 1);
    assert_eq!(h.requests.len(), 2, "another chat's push never triggers a read");
}

/// ts: a workspace scope change clears the old reading even if the re-read fails
#[test]
fn a_workspace_scope_change_clears_the_old_reading_even_if_the_re_read_fails() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.set_scope("ask:/repo");
    h.refresh();
    h.resolve(0, 70);
    assert_eq!(h.published, [None, Some(70)]);
    // Same scope (a re-render) keeps the reading.
    h.set_scope("ask:/repo");
    assert_eq!(h.published, [None, Some(70)]);
    // An in-flight read for the old scope must not repaint after the change.
    h.refresh();
    h.set_scope("full:/repo");
    assert_eq!(h.published, [None, Some(70), None]);
    h.resolve(1, 71);
    assert_eq!(h.published, [None, Some(70), None]);
    // The replacement read fails: the meter stays cleared, not at 70%.
    h.refresh();
    h.reject(2);
    assert_eq!(h.published, [None, Some(70), None]);
    // Switching to another chat in a different workspace just repeats the clear.
    h.show_chat(Some("b"));
    h.set_scope("ask:/other");
    assert_eq!(h.published, [None, Some(70), None, None, None]);
}

/// ts: a scope change still clears after switching between chats in the same workspace
#[test]
fn a_scope_change_still_clears_after_switching_between_chats_in_the_same_workspace() {
    let mut h = Harness::new(false);
    h.show_chat(Some("a"));
    h.set_scope("ask:/repo");
    // The pane only re-reports the scope when it changes.
    h.show_chat(None);
    h.show_chat(Some("b"));
    h.refresh();
    h.resolve(0, 80);
    assert_eq!(h.published, [None, None, None, Some(80)]);
    h.set_scope("full:/repo");
    assert_eq!(
        h.published,
        [None, None, None, Some(80), None],
        "the first permission change after the switch must clear chat b's reading"
    );
}
