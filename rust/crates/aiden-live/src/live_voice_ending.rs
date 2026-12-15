//! Ending Aiden Live by voice (implementation: `renderer/components/assistant/live-ribbon-session.ts`).
//!
//! Two paths end the session: Live's `end_session` tool after it says goodbye, and the user saying
//! an exact end phrase ("bye", "tschüss", …). Both let whatever Live is saying finish first
//! (bounded), and both give up if the user talks over the goodbye. Neither ends Live while an
//! approval or confirmation waits on the user.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use tokio::time::Instant;

use crate::assistant_live_controller::{AssistantLiveController, tokio_spawn};
use crate::gemini_live::end_session_tool::LIVE_END_SESSION_TOOL;
use crate::live_activity::{LiveActivity, LiveActivityStore};
use crate::live_session_bus::{BoxFuture, LiveSessionBus};
use crate::live_voice_phrases::{LiveVoicePhraseKind, match_live_voice_phrase};
use crate::signal::{AbortController, AbortSignal};

/// The longest a goodbye may keep the session open.
pub const LIVE_GOODBYE_MAX_WAIT_MS: u64 = 4_000;
/// After "bye", how long Live's spoken goodbye may take to start playing.
pub const LIVE_GOODBYE_START_MS: u64 = 1_500;
/// Quiet that must last before a reply counts as played, so a gap between chunks does not end it.
pub const LIVE_PLAYBACK_SETTLE_MS: u64 = 250;
const POLL_MS: u64 = 100;

/// How a wait for Live's speech ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LivePlaybackWait {
    /// Everything queued has played.
    Finished,
    /// The wait reached its limit.
    Timeout,
    /// The user talked over it (a resumption's flush does not count).
    Interrupted,
    /// The signal fired.
    Cancelled,
}

/// What Live is playing and how often the user talked over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LivePlaybackState {
    /// Nothing is queued or playing.
    pub idle: bool,
    /// Times the user talked over a reply.
    pub barge_ins: usize,
}

/// The session a spoken goodbye ends.
pub trait LiveVoiceEndingTarget: Send + Sync {
    /// Playback now.
    fn playback_state(&self) -> LivePlaybackState;
    /// Ends the session.
    fn stop(&self) -> BoxFuture<()>;
}

impl LiveVoiceEndingTarget for AssistantLiveController {
    fn playback_state(&self) -> LivePlaybackState {
        let (idle, barge_ins) = AssistantLiveController::playback_state(self);
        LivePlaybackState { idle, barge_ins }
    }
    fn stop(&self) -> BoxFuture<()> {
        let controller = self.clone();
        Box::pin(async move { AssistantLiveController::stop(&controller).await })
    }
}

/// Timings of the goodbye.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveVoiceEndingOptions {
    /// The whole wait, start to end.
    pub max_wait_ms: u64,
    /// After an end phrase, how long the goodbye may take to start.
    pub goodbye_start_ms: u64,
    /// Quiet that ends a reply.
    pub settle_ms: u64,
    /// How often playback is checked.
    pub poll_ms: u64,
}

impl Default for LiveVoiceEndingOptions {
    fn default() -> Self {
        Self {
            max_wait_ms: LIVE_GOODBYE_MAX_WAIT_MS,
            goodbye_start_ms: LIVE_GOODBYE_START_MS,
            settle_ms: LIVE_PLAYBACK_SETTLE_MS,
            poll_ms: POLL_MS,
        }
    }
}

/// Waits until Live's queued speech has played. When playback is quiet at first, waits
/// `reply_start_ms` for a reply to start.
pub async fn wait_for_live_playback(
    probe: &(dyn Fn() -> LivePlaybackState + Send + Sync),
    signal: &AbortSignal,
    reply_start_ms: u64,
    options: LiveVoiceEndingOptions,
) -> LivePlaybackWait {
    let started = Instant::now();
    let deadline = started + Duration::from_millis(options.max_wait_ms);
    let first = probe();
    // Speech that has not started yet may still be on its way.
    let mut heard = !first.idle || reply_start_ms == 0;
    let mut quiet_since: Option<Instant> = None;
    loop {
        if signal.is_aborted() {
            return LivePlaybackWait::Cancelled;
        }
        let now = Instant::now();
        let state = probe();
        if state.barge_ins != first.barge_ins {
            return LivePlaybackWait::Interrupted;
        }
        if !state.idle {
            heard = true;
            quiet_since = None;
        } else if !heard {
            if now - started >= Duration::from_millis(reply_start_ms) {
                return LivePlaybackWait::Finished;
            }
        } else {
            let quiet = *quiet_since.get_or_insert(now);
            if now - quiet >= Duration::from_millis(options.settle_ms) || (first.idle && reply_start_ms == 0) {
                return LivePlaybackWait::Finished;
            }
        }
        if now >= deadline {
            return LivePlaybackWait::Timeout;
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(options.poll_ms)) => {}
            () = signal.cancelled() => return LivePlaybackWait::Cancelled,
        }
    }
}

/// True while the ribbon is asking the user to decide something by voice or tap.
pub fn live_activity_awaits_answer(activity: &Mutex<LiveActivityStore>) -> bool {
    let store = activity.lock().unwrap_or_else(PoisonError::into_inner);
    matches!(store.get(), Some(LiveActivity::Approval { .. } | LiveActivity::Confirm { .. }))
}

enum Outcome {
    Ended,
    Kept,
    Waiting,
}

/// One running session's end paths.
struct Session {
    ending: AbortController,
    ended: Mutex<bool>,
}

struct Inner {
    bus: LiveSessionBus,
    activity: Arc<Mutex<LiveActivityStore>>,
    target: Arc<dyn LiveVoiceEndingTarget>,
    options: LiveVoiceEndingOptions,
    session: Mutex<Option<Active>>,
}

struct Active {
    session: Arc<Session>,
    unregister: Arc<dyn Fn() + Send + Sync>,
    listener: u64,
}

/// Lets Live's goodbye tool and the user's exact end phrase end a running session.
pub struct LiveVoiceEnding {
    inner: Arc<Inner>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A signal that fires with either of two.
fn either(a: &AbortSignal, b: &AbortSignal) -> AbortSignal {
    let both = AbortController::new();
    for signal in [a, b] {
        let both = both.clone();
        signal.on_abort(move || both.abort());
    }
    both.signal()
}

fn failure(code: &str, message: &str) -> Value {
    Value::from(serde_json::json!({ "ok": false, "error": { "code": code, "message": message } }))
}

impl LiveVoiceEnding {
    /// Creates the ending paths, off until [`Self::set_active`].
    pub fn new(
        bus: LiveSessionBus,
        activity: Arc<Mutex<LiveActivityStore>>,
        target: Arc<dyn LiveVoiceEndingTarget>,
        options: LiveVoiceEndingOptions,
    ) -> Self {
        Self { inner: Arc::new(Inner { bus, activity, target, options, session: Mutex::new(None) }) }
    }

    /// Call with whether a session is running; a session that ends cancels any pending end.
    pub fn set_active(&self, active: bool) {
        let mut slot = locked(&self.inner.session);
        if active == slot.is_some() {
            return;
        }
        if !active {
            let previous = slot.take();
            drop(slot);
            if let Some(previous) = previous {
                previous.session.ending.abort();
                (previous.unregister)();
                self.inner.bus.remove_listener(previous.listener);
            }
            return;
        }
        let session = Arc::new(Session { ending: AbortController::new(), ended: Mutex::new(false) });
        let inner = Arc::downgrade(&self.inner);
        let for_tool = Arc::clone(&session);
        let unregister = self.inner.bus.register_tool(
            LIVE_END_SESSION_TOOL,
            Arc::new(move |_args, context| {
                let inner = inner.upgrade();
                let session = Arc::clone(&for_tool);
                Box::pin(async move {
                    let Some(inner) = inner else { return Ok(failure("cancelled", "The session ended.")) };
                    let signal = either(&context.signal, &session.ending.signal());
                    Ok(match inner.end_after_goodbye(&session, &signal, 0).await {
                        Outcome::Ended => Value::from(serde_json::json!({ "ok": true, "ended": true })),
                        Outcome::Waiting => failure("answer_pending", "Answer the waiting request first."),
                        Outcome::Kept => failure("cancelled", "The user kept talking."),
                    })
                })
            }),
        );
        let inner = Arc::downgrade(&self.inner);
        let for_phrase = Arc::clone(&session);
        let phrase_wait: Mutex<Option<AbortController>> = Mutex::new(None);
        let listener = self.inner.bus.on_voice_input(move |input| {
            // Anything the user says after an end phrase cancels the pending end.
            let previous = locked(&phrase_wait).take();
            if let Some(previous) = previous {
                previous.abort();
            }
            if match_live_voice_phrase(&input.text).map(|phrase| phrase.kind) != Some(LiveVoicePhraseKind::End) {
                return;
            }
            let Some(inner) = inner.upgrade() else { return };
            // "Bye" while an approval or confirmation is waiting is not an answer to it.
            if live_activity_awaits_answer(&inner.activity) {
                return;
            }
            let wait = AbortController::new();
            let signal = either(&wait.signal(), &for_phrase.ending.signal());
            *locked(&phrase_wait) = Some(wait);
            let session = Arc::clone(&for_phrase);
            // Live's spoken goodbye has usually not arrived yet: let it start, then finish.
            tokio_spawn(Box::pin(async move {
                let start = inner.options.goodbye_start_ms;
                inner.end_after_goodbye(&session, &signal, start).await;
            }));
        });
        *slot = Some(Active { session, unregister, listener });
    }
}

impl Drop for LiveVoiceEnding {
    fn drop(&mut self) {
        self.set_active(false);
    }
}

impl Inner {
    async fn end_after_goodbye(&self, session: &Session, signal: &AbortSignal, reply_start_ms: u64) -> Outcome {
        if live_activity_awaits_answer(&self.activity) {
            return Outcome::Waiting;
        }
        let target = Arc::clone(&self.target);
        let result =
            wait_for_live_playback(&move || target.playback_state(), signal, reply_start_ms, self.options).await;
        if session.ending.signal().is_aborted()
            || !matches!(result, LivePlaybackWait::Finished | LivePlaybackWait::Timeout)
        {
            return Outcome::Kept;
        }
        // A request may have appeared while the goodbye played.
        if live_activity_awaits_answer(&self.activity) {
            return Outcome::Waiting;
        }
        if std::mem::replace(&mut *locked(&session.ended), true) {
            return Outcome::Kept;
        }
        self.target.stop().await;
        Outcome::Ended
    }
}
