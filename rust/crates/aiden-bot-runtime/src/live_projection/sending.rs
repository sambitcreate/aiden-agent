//! How a feed's events reach its subscribers: held text and activity first, one `seq` each, and a
//! snapshot for a subscriber that leaves too much waiting.

use std::sync::{Arc, Mutex};

use super::{BotLiveActivity, Feed, LiveSubscriber, ProjectionCore, SessionBotLiveEvent, SessionBotLiveEventBody};
use crate::live_projection::coalescer::{HeldUpdate, Hold};

/// `serializedEventBytes`: how much `event` weighs. These events stay inside the app and have no JSON
/// form; what `Debug` writes holds the same names and text, and nothing is kept of it.
fn event_bytes(event: &SessionBotLiveEvent) -> usize {
    struct Count(usize);
    impl std::fmt::Write for Count {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 += text.len();
            Ok(())
        }
    }
    let mut count = Count(0);
    // Counting cannot fail.
    let _ = std::fmt::Write::write_fmt(&mut count, format_args!("{event:?}"));
    count.0
}

impl ProjectionCore {
    /// Send one event to every subscriber, behind the text and activity that were still held.
    pub(super) fn emit(self: &Arc<Self>, feed: &Feed, body: SessionBotLiveEventBody) {
        let sent = {
            let _sending = feed.sending.lock().unwrap_or_else(|e| e.into_inner());
            let held = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).updates.take();
            let held = self.send_held(feed, held);
            self.send(feed, body);
            held + 1
        };
        self.notify_sent(feed, sent);
    }

    /// Send what is held now, or only what `window` still holds.
    pub(super) fn flush_held(self: &Arc<Self>, feed: &Feed, window: Option<u64>) {
        let sent = {
            let _sending = feed.sending.lock().unwrap_or_else(|e| e.into_inner());
            let held = {
                let updates = &mut feed.inner.lock().unwrap_or_else(|e| e.into_inner()).updates;
                match window {
                    Some(window) => updates.take_due(window),
                    None => updates.take(),
                }
            };
            self.send_held(feed, held)
        };
        self.notify_sent(feed, sent);
    }

    /// Act on what the coalescer answered.
    pub(super) fn after_hold(self: &Arc<Self>, feed: &Arc<Feed>, hold: Hold) {
        match hold {
            Hold::Send => self.flush_held(feed, None),
            Hold::Held => {}
            Hold::Wait { window, after } => {
                let (core, feed) = (Arc::clone(self), Arc::downgrade(feed));
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    if let Some(feed) = feed.upgrade() {
                        core.flush_held(&feed, Some(window));
                    }
                });
            }
        }
    }

    /// Give held updates their `seq` and send them; the caller holds `feed.sending`. Returns how
    /// many were sent: one that says what subscribers already have is not.
    fn send_held(
        self: &Arc<Self>,
        feed: &Feed,
        held: Vec<HeldUpdate<Option<String>, Option<BotLiveActivity>>>,
    ) -> usize {
        let mut sent = 0;
        for update in held {
            let body = {
                let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
                match update {
                    _ if s.ended => return sent,
                    HeldUpdate::Partial(text) if text == s.partial => continue,
                    HeldUpdate::Partial(text) => {
                        s.partial.clone_from(&text);
                        SessionBotLiveEventBody::Partial { text }
                    }
                    HeldUpdate::Activity(activity) if activity == s.activity => continue,
                    HeldUpdate::Activity(activity) => {
                        s.activity.clone_from(&activity);
                        SessionBotLiveEventBody::Activity { activity }
                    }
                }
            };
            self.send(feed, body);
            sent += 1;
        }
        sent
    }

    /// Give one event the next `seq` and queue it; the caller holds `feed.sending`.
    fn send(self: &Arc<Self>, feed: &Feed, body: SessionBotLiveEventBody) {
        let (epoch, seq) = {
            let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.seq += 1;
            self.last_seq.lock().unwrap_or_else(|e| e.into_inner()).insert(feed.bot_id.clone(), s.seq);
            (s.epoch.clone(), s.seq)
        };
        self.queue_for_subscribers(&feed.bot_id, || SessionBotLiveEvent {
            bot_id: feed.bot_id.clone(),
            epoch,
            seq,
            body,
        });
    }

    /// Build an event and weigh it once, and only when somebody listens.
    fn queue_for_subscribers(self: &Arc<Self>, bot_id: &str, event: impl FnOnce() -> SessionBotLiveEvent) {
        let subs: Vec<_> =
            self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned().unwrap_or_default();
        if subs.is_empty() {
            return;
        }
        let event = event();
        let bytes = event_bytes(&event);
        for sub in &subs {
            self.enqueue_event(sub, bot_id, event.clone(), bytes);
        }
    }

    fn notify_sent(&self, feed: &Feed, sent: usize) {
        for _ in 0..sent {
            self.notify_run_observers(feed);
        }
    }

    pub(super) fn emit_snapshot(self: &Arc<Self>, feed: &Feed) {
        let sent = {
            let _sending = feed.sending.lock().unwrap_or_else(|e| e.into_inner());
            let held = feed.inner.lock().unwrap_or_else(|e| e.into_inner()).updates.take();
            let held = self.send_held(feed, held);
            {
                let mut s = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
                s.seq += 1;
                self.last_seq.lock().unwrap_or_else(|e| e.into_inner()).insert(feed.bot_id.clone(), s.seq);
            }
            self.queue_snapshot(feed);
            held + 1
        };
        self.notify_sent(feed, sent);
    }

    /// Queue the feed as it stands, under the `seq` it has.
    pub(super) fn queue_snapshot(self: &Arc<Self>, feed: &Feed) {
        self.queue_for_subscribers(&feed.bot_id, || {
            let snapshot = feed.snapshot();
            SessionBotLiveEvent {
                bot_id: feed.bot_id.clone(),
                epoch: snapshot.epoch.clone(),
                seq: snapshot.seq,
                body: SessionBotLiveEventBody::Snapshot { snapshot: Box::new(snapshot) },
            }
        });
    }

    /// Queue `event`, which weighs `bytes`, for the subscriber, or a snapshot when it fell too far behind.
    fn enqueue_event(
        self: &Arc<Self>,
        sub: &Arc<Mutex<LiveSubscriber>>,
        bot_id: &str,
        event: SessionBotLiveEvent,
        bytes: usize,
    ) {
        let should_schedule = {
            let mut s = sub.lock().unwrap_or_else(|e| e.into_inner());
            if s.closed || s.overflowed {
                return;
            }
            s.pending.push(event);
            s.pending_bytes = s.pending_bytes.saturating_add(bytes);
            if s.pending.len() > self.max_pending || s.pending_bytes > self.max_pending_bytes {
                s.overflowed = true;
                s.drop_pending();
            }
            if !s.scheduled {
                s.scheduled = true;
                true
            } else {
                false
            }
        };
        if should_schedule {
            self.schedule_flush(Arc::clone(sub), bot_id.to_owned());
        }
    }

    /// Run `change` and let what it emits reach every subscriber in one flush, whichever thread the
    /// flush runs on.
    pub(super) fn together(self: &Arc<Self>, bot_id: &str, change: impl FnOnce()) {
        let subs: Vec<_> =
            self.subscribers.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned().unwrap_or_default();
        for sub in &subs {
            sub.lock().unwrap_or_else(|e| e.into_inner()).holds += 1;
        }
        change();
        for sub in subs {
            let flush = {
                let mut s = sub.lock().unwrap_or_else(|e| e.into_inner());
                s.holds -= 1;
                let waits = s.holds == 0 && !s.scheduled && !s.closed && (s.overflowed || !s.pending.is_empty());
                s.scheduled |= waits;
                waits
            };
            if flush {
                self.schedule_flush(sub, bot_id.to_owned());
            }
        }
    }

    fn schedule_flush(self: &Arc<Self>, sub: Arc<Mutex<LiveSubscriber>>, bot_id: String) {
        let core = Arc::clone(self);
        let flush_fn: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
            let (overflowed, events, sink) = {
                let mut s = sub.lock().unwrap_or_else(|e| e.into_inner());
                s.scheduled = false;
                if s.closed || s.holds > 0 {
                    return;
                }
                let overflowed = std::mem::take(&mut s.overflowed);
                s.pending_bytes = 0;
                (overflowed, std::mem::take(&mut s.pending), Arc::clone(&s.sink))
            };
            let sent = if overflowed {
                let feed = core.feeds.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id).cloned();
                let Some(feed) = feed else { return };
                let snapshot = feed.snapshot();
                sink.send(SessionBotLiveEvent {
                    bot_id: bot_id.clone(),
                    epoch: snapshot.epoch.clone(),
                    seq: snapshot.seq,
                    body: SessionBotLiveEventBody::Snapshot { snapshot: Box::new(snapshot) },
                })
            } else {
                sink.send_all(events, &|| sub.lock().unwrap_or_else(|e| e.into_inner()).closed)
            };
            if let Err(err) = sent {
                sub.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                core.report(&bot_id, err);
            }
        });
        if let Some(ref sched) = self.deps.schedule {
            sched(flush_fn);
        } else {
            tokio::spawn(async move {
                tokio::task::yield_now().await;
                flush_fn();
            });
        }
    }
}
