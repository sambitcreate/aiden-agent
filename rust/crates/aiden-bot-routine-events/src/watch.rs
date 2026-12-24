//! Watch routines: a cheap check before the model (`main/services/bot-routine-events/watch.ts`).
//!
//! Every N minutes the watch runs its source and hashes the output's exact bytes. The first check
//! stores a baseline and wakes no one. A changed hash and the transition it owes are saved together
//! before dispatch, and recovery retries that same transition until the dispatcher durably owns it.
//! A failed check is an error, never a change; three in a row turn the watch off with one card.
//! Nothing is checked at startup beyond arming timers, and a paused Bot is never checked.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_bots::routine_trigger::BotRoutineTrigger;
use aiden_schedule::failure_text::mask_failure_text;
use tokio::sync::Mutex as AsyncMutex;

use crate::dispatcher::{BotRoutineEvent, BotRoutineEventOutcome, EventEmitPort, RunGrant};
use crate::runtime_scope::spawn_scoped;
use crate::store::{
    BOT_ROUTINE_EVENT_PAYLOAD_CHARS, BOT_WATCH_SNAPSHOT_CHARS, BotEventRoutine, BotEventRoutineStore, BotWatchPending,
    BotWatchState,
};
use crate::tasks::{Pending, SetTimer, TimerSlots};
use crate::util::{AbortSignal, BoxFuture, js_trim, sha256_bytes, slice_utf16, utf16_len};
use crate::watch_sources::{BotWatchCheck, BotWatchPublication};

/// `BOT_WATCH_LIMITS.failuresBeforePause`.
pub const BOT_WATCH_FAILURE_PAUSE: i64 = 3;
/// The wait before a refused or lost hand-off is tried again.
const PENDING_RETRY_MS: i64 = 60_000;
const DIFF_CHARS: usize = 2_400;
const CONTEXT_LINES: usize = 2;
/// Above this many old×new lines in the changed middle, the diff lists removed then added lines.
const DIFF_CELLS: usize = 250_000;

struct Op<'a> {
    kind: char,
    line: &'a str,
    old: usize,
    new: usize,
}

fn line_ops<'a>(before: &[&'a str], after: &[&'a str]) -> Vec<Op<'a>> {
    let op = |kind, line, old, new| Op { kind, line, old, new };
    let start = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let same_end = before[start..].iter().rev().zip(after[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (end_before, end_after) = (before.len() - same_end, after.len() - same_end);
    let mut ops: Vec<Op<'a>> = (0..start).map(|at| op(' ', before[at], at, at)).collect();
    let a = &before[start..end_before];
    let b = &after[start..end_after];
    if a.len() * b.len() <= DIFF_CELLS {
        // Longest common subsequence over the changed middle only.
        let width = b.len() + 1;
        let mut table = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                table[i * width + j] = if a[i] == b[j] {
                    table[(i + 1) * width + j + 1] + 1
                } else {
                    table[(i + 1) * width + j].max(table[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                ops.push(op(' ', a[i], start + i, start + j));
                i += 1;
                j += 1;
            } else if j < b.len() && (i >= a.len() || table[i * width + j + 1] >= table[(i + 1) * width + j]) {
                ops.push(op('+', b[j], start + i, start + j));
                j += 1;
            } else {
                ops.push(op('-', a[i], start + i, start + j));
                i += 1;
            }
        }
    } else {
        ops.extend(a.iter().enumerate().map(|(at, line)| op('-', line, start + at, start)));
        ops.extend(b.iter().enumerate().map(|(at, line)| op('+', line, end_before, start + at)));
    }
    ops.extend((0..same_end).map(|at| op(' ', before[end_before + at], end_before + at, end_after + at)));
    ops
}

/// `botWatchDiff`: a unified diff of two outputs, with two lines of context per hunk, cut at whole
/// lines to 2,400 characters with a count of what was left out.
pub fn bot_watch_diff(before: &str, after: &str) -> String {
    let before: Vec<&str> = before.split('\n').collect();
    let after: Vec<&str> = after.split('\n').collect();
    let ops = line_ops(&before, &after);
    // Group changes whose context overlaps into hunks.
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for at in ops.iter().enumerate().filter(|(_, op)| op.kind != ' ').map(|(at, _)| at) {
        let from = at.saturating_sub(CONTEXT_LINES);
        let to = (at + CONTEXT_LINES).min(ops.len() - 1);
        match hunks.last_mut() {
            Some(last) if from <= last.1 + 1 => last.1 = to,
            _ => hunks.push((from, to)),
        }
    }
    if hunks.is_empty() {
        return String::new();
    }
    let mut lines = vec!["--- before".to_owned(), "+++ now".to_owned()];
    for (from, to) in hunks {
        let hunk = &ops[from..=to];
        let old_count = hunk.iter().filter(|op| op.kind != '+').count();
        let new_count = hunk.iter().filter(|op| op.kind != '-').count();
        lines.push(format!("@@ -{},{old_count} +{},{new_count} @@", hunk[0].old + 1, hunk[0].new + 1));
        lines.extend(hunk.iter().map(|op| format!("{}{}", op.kind, op.line)));
    }
    let mut used = 0;
    let kept = lines
        .iter()
        .take_while(|line| {
            used += utf16_len(line) + 1;
            used <= DIFF_CHARS
        })
        .count();
    let left = lines.len() - kept;
    lines.truncate(kept);
    if left > 0 {
        lines.push(format!("… {left} more diff line{}", if left == 1 { "" } else { "s" }));
    }
    lines.join("\n")
}

/// `botWatchEventPayload`: what changed, then the new output (trimmed), within the event bound.
pub fn bot_watch_event_payload(before: &str, after: &str) -> String {
    const HEADER: &str = "Now:\n";
    let diff = bot_watch_diff(before, after);
    let room = BOT_ROUTINE_EVENT_PAYLOAD_CHARS.saturating_sub(utf16_len(&diff) + HEADER.len() + 4);
    let trimmed = js_trim(after);
    let shown = if trimmed.chars().count() > room {
        trimmed.chars().take(room.saturating_sub(1)).chain(['…']).collect()
    } else if trimmed.is_empty() {
        "(empty)".to_owned()
    } else {
        trimmed.to_owned()
    };
    if diff.is_empty() { format!("{HEADER}{shown}") } else { format!("{diff}\n\n{HEADER}{shown}") }
}

/// `botWatchHash`: SHA-256 hex of a check's exact bytes.
pub fn bot_watch_hash(bytes: &[u8]) -> String {
    sha256_bytes(bytes)
}

/// The stable identity of one detected change (`<hash, 24>-<time in base 36>`).
fn change_event_id(hash: &str, at: i64) -> String {
    let mut digits = Vec::new();
    let mut rest = at.unsigned_abs();
    loop {
        digits.push(char::from_digit((rest % 36) as u32, 36).unwrap_or('0'));
        rest /= 36;
        if rest == 0 {
            break;
        }
    }
    format!("{}-{}", &hash[..24], digits.iter().rev().collect::<String>())
}

/// `BotWatchOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotWatchOutcome {
    Baseline,
    NoChange,
    Changed,
    Error,
    Paused,
    Skipped,
}

impl BotWatchOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::NoChange => "no_change",
            Self::Changed => "changed",
            Self::Error => "error",
            Self::Paused => "paused",
            Self::Skipped => "skipped",
        }
    }
}

/// Dependencies for [`create_bot_watches`]. Only a chat task's script watch reports its output
/// directly (`reportsOutput`); that owner's watches live in `aiden-schedule`.
pub struct BotWatchDependencies {
    pub routines: Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<BotEventRoutine>, String>> + Send + Sync>,
    pub store: BotEventRoutineStore,
    /// Runs the routine's source once.
    pub check: Arc<dyn Fn(BotEventRoutine, AbortSignal) -> BoxFuture<'static, BotWatchCheck> + Send + Sync>,
    pub dispatcher: Arc<dyn EventEmitPort>,
    /// Re-admits the source's current authority before saved output is delivered, without running
    /// the source.
    pub authorize_dispatch:
        Option<Arc<dyn Fn(BotEventRoutine) -> BoxFuture<'static, Result<RunGrant, String>> + Send + Sync>>,
    pub is_paused: Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>,
    /// The watch turned itself off: one card for the person.
    pub paused: Arc<dyn Fn(BotEventRoutine, String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    /// A check worked again after a failure: a card for it is fixed.
    pub recovered: Arc<dyn Fn(BotEventRoutine) -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    /// A check's result was saved: what the owner's view shows has changed.
    pub checked: Option<Arc<dyn Fn(BotEventRoutine) + Send + Sync>>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub set_timer: SetTimer,
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

struct Flight {
    /// The configuration being checked, once it is read.
    revision: Option<i64>,
    abort: AbortSignal,
}

/// What one check decided, saved before anything acts on it.
struct Decision {
    outcome: BotWatchOutcome,
    routine: BotEventRoutine,
    had_failure: bool,
}

struct WatchInner {
    deps: BotWatchDependencies,
    /// One timer per watch, tagged with the trigger and time it was armed for.
    timers: TimerSlots<(String, i64)>,
    in_flight: Mutex<HashMap<String, Flight>>,
    checks: Arc<Pending>,
    rearming: AsyncMutex<()>,
    disposed: AtomicBool,
    generation: AtomicU64,
}

fn trigger_key(trigger: &BotRoutineTrigger) -> String {
    serde_json::to_string(trigger).unwrap_or_default()
}

fn interval_ms(trigger: &BotRoutineTrigger) -> i64 {
    match trigger {
        BotRoutineTrigger::Watch { every_minutes, .. } => i64::from(*every_minutes) * 60_000,
        _ => 0,
    }
}

fn is_watch(routine: &BotEventRoutine) -> bool {
    matches!(routine.trigger, BotRoutineTrigger::Watch { .. })
}

/// Decides what one finished check means for the routine as it is now, and the state to save.
fn decide(
    fresh: BotEventRoutine,
    check: Result<CheckOutput, (String, bool)>,
    checked_at: i64,
    next_check_at: i64,
) -> Decision {
    let state = fresh.watch.clone().unwrap_or_default();
    let had_failure =
        state.failures > 0 || state.last_result.as_deref() == Some("error") || state.unsettled_failure == Some(true);
    let decided = |outcome: BotWatchOutcome, enabled: bool, watch: BotWatchState| Decision {
        outcome,
        routine: BotEventRoutine { enabled, watch: Some(watch), ..fresh.clone() },
        had_failure,
    };
    let output = match check {
        Ok(output) => output,
        Err((error, pause)) => {
            let failures = state.failures + 1;
            let pause = pause || failures >= BOT_WATCH_FAILURE_PAUSE;
            let watch = BotWatchState {
                failures,
                last_error: Some(slice_utf16(&mask_failure_text(&error), 200)),
                last_result: Some("error".to_owned()),
                last_check_at: Some(checked_at),
                next_check_at: Some(next_check_at),
                ..state
            };
            let outcome = if pause { BotWatchOutcome::Paused } else { BotWatchOutcome::Error };
            return decided(outcome, fresh.enabled && !pause, watch);
        }
    };
    let hash = bot_watch_hash(&output.bytes);
    let pending = |payload: String| {
        Some(BotWatchPending {
            event_id: change_event_id(&hash, checked_at),
            payload,
            revision: fresh.updated_at,
            next_attempt_at: checked_at,
        })
    };
    let saved = |outcome: BotWatchOutcome, watch: BotWatchState| {
        decided(outcome, fresh.enabled, BotWatchState { last_result: Some(outcome.as_str().to_owned()), ..watch })
    };
    let base = BotWatchState {
        failures: 0,
        last_error: None,
        unsettled_failure: None,
        last_check_at: Some(checked_at),
        next_check_at: Some(next_check_at),
        ..state.clone()
    };
    if let Some(semantic) = output.connector {
        let first = state.connector_baseline.is_none();
        let watch = BotWatchState {
            hash: Some(hash.clone()),
            connector_baseline: Some(semantic.baseline),
            connector_item_count: Some(semantic.item_count as i64),
            pending: None,
            ..base
        };
        // A Bot's Composio calendar reports what's already ahead on its first check.
        let reports_first = fresh.connector.as_ref().is_some_and(|connector| connector.binding.is_calendar());
        if semantic.change_count == 0 || first && !reports_first {
            return saved(if first { BotWatchOutcome::Baseline } else { BotWatchOutcome::NoChange }, watch);
        }
        let watch = BotWatchState { pending: pending(semantic.payload), same_since: Some(checked_at), ..watch };
        return saved(BotWatchOutcome::Changed, watch);
    }
    if state.hash.as_ref() == Some(&hash) {
        return saved(BotWatchOutcome::NoChange, base);
    }
    // `TextDecoder`: repaired UTF-8 without a byte order mark.
    let text = String::from_utf8_lossy(&output.bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let owed = state
        .hash
        .is_some()
        .then(|| pending(bot_watch_event_payload(state.snapshot.as_deref().unwrap_or_default(), text)))
        .flatten();
    let outcome = if owed.is_some() { BotWatchOutcome::Changed } else { BotWatchOutcome::Baseline };
    let watch = BotWatchState {
        hash: Some(hash.clone()),
        snapshot: Some(slice_utf16(text, BOT_WATCH_SNAPSHOT_CHARS)),
        same_since: Some(checked_at),
        pending: owed.or(base.pending.clone()),
        ..base
    };
    saved(outcome, watch)
}

/// A check that read its source.
struct CheckOutput {
    bytes: Vec<u8>,
    connector: Option<crate::watch_sources::BotWatchConnectorResult>,
}

impl WatchInner {
    fn live(&self, epoch: u64) -> bool {
        !self.disposed.load(Ordering::SeqCst) && self.generation.load(Ordering::SeqCst) == epoch
    }

    fn flights(&self) -> MutexGuard<'_, HashMap<String, Flight>> {
        self.in_flight.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn on_error(&self, error: String) {
        if let Some(report) = &self.deps.on_error {
            report(error);
        }
    }

    fn arm(self: &Arc<Self>, routine: &BotEventRoutine, at: i64) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let key = (trigger_key(&routine.trigger), at);
        if self.timers.meta_is(&routine.id, |armed| *armed == key) {
            return;
        }
        let this = self.clone();
        let (bot_id, id) = (routine.bot_id.clone(), routine.id.clone());
        let delay = (at - (self.deps.now)()).max(0) as u64;
        self.timers.arm(&routine.id, key, |token| {
            (self.deps.set_timer)(
                Box::new(move || {
                    if !this.timers.fire(&id, token) {
                        return;
                    }
                    let check = this.start_check(bot_id, id);
                    spawn_scoped(async move {
                        if let Err(error) = settled(check).await {
                            this.on_error(error);
                        }
                    });
                }),
                delay,
            )
        });
    }

    /// Arms the watch at its persisted next-check time; one without one keeps its timer or waits an
    /// interval.
    fn arm_due(self: &Arc<Self>, routine: &BotEventRoutine) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let state = routine.watch.as_ref();
        if let Some(pending) = state.and_then(|watch| watch.pending.as_ref()) {
            return self.arm(routine, pending.next_attempt_at);
        }
        if let Some(at) = state.and_then(|watch| watch.next_check_at) {
            return self.arm(routine, at);
        }
        let trigger = trigger_key(&routine.trigger);
        if self.timers.meta_is(&routine.id, |armed| armed.0 == trigger) {
            return;
        }
        self.arm(routine, (self.deps.now)() + interval_ms(&routine.trigger));
    }

    async fn current(&self, bot_id: &str, id: &str) -> Result<Option<BotEventRoutine>, String> {
        Ok(self.deps.store.list(bot_id).await?.into_iter().find(|routine| routine.id == id))
    }

    async fn change<T: Send + 'static>(
        &self,
        routine: &BotEventRoutine,
        change: impl FnOnce(BotEventRoutine) -> (Option<BotEventRoutine>, T) + Send + 'static,
    ) -> Result<Option<T>, String> {
        let change = move |fresh, _| -> BoxFuture<'static, _> { Box::pin(std::future::ready(Ok(change(fresh)))) };
        self.deps.store.mutate(&routine.bot_id, &routine.id, change, None).await
    }

    /// The refused hand-off's routine, turned off with the reason. The owed change stays saved.
    async fn refuse_pending(
        self: &Arc<Self>,
        routine: &BotEventRoutine,
        pending: &BotWatchPending,
        error: &str,
        epoch: u64,
    ) -> Result<(), String> {
        let this = self.clone();
        let error = mask_failure_text(error);
        let (event_id, revision, reason) = (pending.event_id.clone(), pending.revision, slice_utf16(&error, 200));
        let paused = self
            .change(routine, move |fresh| {
                let owed = fresh.watch.as_ref().and_then(|watch| watch.pending.as_ref());
                if !this.live(epoch)
                    || !fresh.enabled
                    || owed.is_none_or(|owed| owed.event_id != event_id)
                    || fresh.updated_at != revision
                {
                    return (None, None);
                }
                let state = fresh.watch.clone().unwrap_or_default();
                let watch = BotWatchState {
                    last_result: Some("error".to_owned()),
                    failures: state.failures + 1,
                    unsettled_failure: Some(true),
                    last_error: Some(reason),
                    ..state
                };
                let next = BotEventRoutine { enabled: false, watch: Some(watch), ..fresh };
                (Some(next.clone()), Some(next))
            })
            .await?
            .flatten();
        if let Some(paused) = paused
            && self.live(epoch)
        {
            (self.deps.paused)(paused, error).await?;
        }
        Ok(())
    }

    /// Hands the owed change to the dispatcher: `Ok(None)` when its source was refused, else whether
    /// the dispatcher owns (or durably dropped) it.
    async fn hand_off(
        self: &Arc<Self>,
        routine: &BotEventRoutine,
        pending: &BotWatchPending,
        epoch: u64,
    ) -> Result<Option<bool>, String> {
        let grant = match &self.deps.authorize_dispatch {
            Some(authorize) => match authorize(routine.clone()).await {
                Ok(grant) => Some(grant),
                Err(error) => {
                    self.refuse_pending(routine, pending, &error, epoch).await?;
                    return Ok(None);
                }
            },
            None => None,
        };
        let signal = grant.as_ref().map(|grant| grant.signal.clone());
        let this = self.clone();
        let current = move || this.live(epoch) && !signal.as_ref().is_some_and(AbortSignal::is_aborted);
        if !current() {
            return Ok(None);
        }
        let event = BotRoutineEvent {
            event_id: pending.event_id.clone(),
            payload: pending.payload.clone(),
            watch_revision: Some(pending.revision),
            retries: None,
            is_current: Some(Arc::new(current)),
        };
        let outcome = self.deps.dispatcher.emit(&routine.bot_id, &routine.id, event).await?;
        Ok(Some(matches!(
            outcome,
            BotRoutineEventOutcome::Queued
                | BotRoutineEventOutcome::Held
                | BotRoutineEventOutcome::Duplicate
                | BotRoutineEventOutcome::DailyLimit
        )))
    }

    /// Discards a transition only after the dispatcher durably owns or suppresses it.
    async fn deliver_pending(self: &Arc<Self>, routine: &BotEventRoutine, epoch: u64) -> Result<bool, String> {
        let seen = routine.watch.clone().unwrap_or_default();
        let Some(pending) = seen.pending.clone().filter(|_| self.live(epoch)) else { return Ok(false) };
        let accepted = match self.hand_off(routine, &pending, epoch).await {
            Ok(None) => return Ok(false),
            Ok(Some(accepted)) => accepted,
            Err(error) => {
                self.on_error(error);
                false
            }
        };
        if !self.live(epoch) {
            return Ok(false);
        }
        let this = self.clone();
        let delivered = self
            .change(routine, move |fresh| {
                let mut watch = fresh.watch.clone().unwrap_or_default();
                let owed = watch.pending.take();
                if !this.live(epoch)
                    || owed.is_none_or(|owed| owed.event_id != pending.event_id || owed.revision != pending.revision)
                {
                    return (None, false);
                }
                // A failure saved meanwhile (a denied source, say) is newer than this hand-off.
                let health_unchanged = fresh.enabled
                    && watch.failures == seen.failures
                    && watch.last_error == seen.last_error
                    && watch.unsettled_failure == seen.unsettled_failure;
                if !accepted {
                    let next_attempt_at = (this.deps.now)() + PENDING_RETRY_MS;
                    watch.pending = Some(BotWatchPending { next_attempt_at, ..pending });
                } else if health_unchanged {
                    watch.failures = 0;
                    watch.last_error = None;
                    watch.unsettled_failure = None;
                    watch.last_result = Some(BotWatchOutcome::Changed.as_str().to_owned());
                }
                (Some(BotEventRoutine { watch: Some(watch), ..fresh }), accepted && health_unchanged)
            })
            .await?;
        Ok(delivered == Some(true))
    }

    /// Starts one check. Its work runs to the end on its own task, whoever waits for it.
    fn start_check(
        self: &Arc<Self>,
        bot_id: String,
        id: String,
    ) -> tokio::task::JoinHandle<Result<BotWatchOutcome, String>> {
        let counted = self.checks.start();
        let this = self.clone();
        spawn_scoped(async move {
            let _counted = counted;
            this.check_once(&bot_id, &id).await
        })
    }

    async fn check_once(self: &Arc<Self>, bot_id: &str, id: &str) -> Result<BotWatchOutcome, String> {
        let epoch = self.generation.load(Ordering::SeqCst);
        let abort = AbortSignal::new();
        {
            let mut flights = self.flights();
            if self.disposed.load(Ordering::SeqCst) || flights.contains_key(id) {
                return Ok(BotWatchOutcome::Skipped);
            }
            flights.insert(id.to_owned(), Flight { revision: None, abort: abort.clone() });
        }
        let this = self.clone();
        let landed = id.to_owned();
        let flight = crate::tasks::Defer::new(move || {
            this.flights().remove(&landed);
        });
        let mut publication = None;
        let outcome = self.check_in_flight(bot_id, id, epoch, &abort, &mut publication).await;
        drop(publication);
        drop(flight);
        // A rearm skipped this watch while it was checking (an edit, say): arm it now.
        if self.live(epoch)
            && let Ok(Some(fresh)) = self.current(bot_id, id).await
            && self.live(epoch)
            && fresh.enabled
            && is_watch(&fresh)
        {
            self.arm_due(&fresh);
        }
        outcome
    }

    async fn check_in_flight(
        self: &Arc<Self>,
        bot_id: &str,
        id: &str,
        epoch: u64,
        abort: &AbortSignal,
        publication: &mut Option<BotWatchPublication>,
    ) -> Result<BotWatchOutcome, String> {
        let skipped = Ok(BotWatchOutcome::Skipped);
        let Some(routine) = self.current(bot_id, id).await?.filter(|routine| routine.enabled && is_watch(routine))
        else {
            return skipped;
        };
        if !self.live(epoch) {
            return skipped;
        }
        if let Some(flight) = self.flights().get_mut(id) {
            flight.revision = Some(routine.updated_at);
        }
        let every = interval_ms(&routine.trigger);
        let unchanged = {
            let (this, revision, trigger) = (self.clone(), routine.updated_at, routine.trigger.clone());
            move |fresh: &BotEventRoutine| this.live(epoch) && fresh.updated_at == revision && fresh.trigger == trigger
        };
        if (self.deps.is_paused)(bot_id.to_owned()).await {
            // No check while the Bot is paused; look again one interval later.
            let at = (self.deps.now)() + every;
            let waiting = self
                .change(&routine, move |fresh| {
                    if !unchanged(&fresh) {
                        return (None, None);
                    }
                    let mut watch = fresh.watch.clone().unwrap_or_default();
                    watch.next_check_at = Some(at);
                    if let Some(pending) = &mut watch.pending {
                        pending.next_attempt_at = at;
                    }
                    (Some(BotEventRoutine { watch: Some(watch), ..fresh.clone() }), Some(fresh))
                })
                .await?
                .flatten();
            if let Some(waiting) = waiting
                && self.live(epoch)
            {
                self.arm(&waiting, at);
            }
            return skipped;
        }
        if !self.live(epoch) {
            return skipped;
        }
        if let Some(state) = routine.watch.as_ref().filter(|watch| watch.pending.is_some()) {
            let delivered = self.deliver_pending(&routine, epoch).await?;
            if delivered && (state.unsettled_failure == Some(true) || state.failures > 0) {
                (self.deps.recovered)(routine.clone()).await?;
            }
            return Ok(BotWatchOutcome::Changed);
        }
        let checked_at = (self.deps.now)();
        let check = spawn_scoped((self.deps.check)(routine.clone(), abort.clone()))
            .await
            .unwrap_or_else(|_| BotWatchCheck::failed("The check couldn't run."));
        let result = match check {
            BotWatchCheck::Ok { bytes, publication: held, connector } => {
                *publication = held;
                Ok(CheckOutput { bytes, connector })
            }
            BotWatchCheck::Err { skipped: true, .. } => return skipped,
            BotWatchCheck::Err { error, pause, .. } => Err((error, pause)),
        };
        if !self.live(epoch) || abort.is_aborted() || (self.deps.is_paused)(bot_id.to_owned()).await {
            return skipped;
        }
        let stopped = abort.clone();
        let guard = publication.as_ref().map(|publication| publication.guard.clone());
        let decision = self
            .deps
            .store
            .mutate(
                bot_id,
                id,
                move |fresh, _| -> BoxFuture<'static, _> {
                    // Edited, removed or turned off while the check ran: its result is stale.
                    let saved = (unchanged(&fresh) && !stopped.is_aborted() && fresh.enabled).then(|| {
                        let decision = decide(fresh, result, checked_at, checked_at + every);
                        (decision.routine.clone(), decision)
                    });
                    Box::pin(std::future::ready(Ok(saved.unzip())))
                },
                guard.as_ref(),
            )
            .await?
            .flatten();
        let Some(decision) = decision.filter(|_| self.live(epoch)) else { return skipped };
        let delivered =
            decision.outcome != BotWatchOutcome::Changed || self.deliver_pending(&decision.routine, epoch).await?;
        let reported = if decision.outcome == BotWatchOutcome::Paused {
            let error = decision.routine.watch.as_ref().and_then(|watch| watch.last_error.clone()).unwrap_or_default();
            (self.deps.paused)(decision.routine.clone(), error).await
        } else if delivered && decision.outcome != BotWatchOutcome::Error && decision.had_failure {
            match self.current(bot_id, id).await? {
                Some(fresh)
                    if fresh.enabled
                        && fresh
                            .watch
                            .as_ref()
                            .is_some_and(|watch| watch.failures == 0 && watch.unsettled_failure != Some(true)) =>
                {
                    (self.deps.recovered)(fresh).await
                }
                _ => Ok(()),
            }
        } else {
            Ok(())
        };
        if let Err(error) = reported {
            self.on_error(error);
        }
        if let Some(checked) = &self.deps.checked {
            checked(self.current(bot_id, id).await?.unwrap_or(decision.routine));
        }
        Ok(decision.outcome)
    }

    async fn rearm(self: &Arc<Self>, epoch: u64) -> Result<(), String> {
        let routines = (self.deps.routines)().await?;
        if !self.live(epoch) {
            return Ok(());
        }
        let wanted: HashMap<&str, &BotEventRoutine> = routines
            .iter()
            .filter(|routine| routine.enabled && is_watch(routine))
            .map(|routine| (routine.id.as_str(), routine))
            .collect();
        let (checking, stale): (Vec<String>, Vec<AbortSignal>) = {
            let flights = self.flights();
            let stale = flights.iter().filter(|(id, flight)| {
                wanted
                    .get(id.as_str())
                    .is_none_or(|routine| flight.revision.is_some_and(|revision| revision != routine.updated_at))
            });
            (flights.keys().cloned().collect(), stale.map(|(_, flight)| flight.abort.clone()).collect())
        };
        for abort in stale {
            abort.abort("This watch changed.");
        }
        self.timers.retain(|id| wanted.contains_key(id));
        for routine in routines.iter().filter(|routine| routine.enabled && is_watch(routine)) {
            if !checking.contains(&routine.id) {
                self.arm_due(routine);
            }
        }
        Ok(())
    }
}

async fn settled<T>(work: tokio::task::JoinHandle<Result<T, String>>) -> Result<T, String> {
    work.await.map_err(|error| error.to_string())?
}

/// `BotWatches`.
#[derive(Clone)]
pub struct BotWatches {
    inner: Arc<WatchInner>,
}

impl BotWatches {
    /// `rearm`. Serialized: arms one timer per enabled watch at its persisted next-check time;
    /// never checks by itself.
    pub async fn rearm(&self) -> Result<(), String> {
        let epoch = self.inner.generation.load(Ordering::SeqCst);
        let this = self.inner.clone();
        settled(spawn_scoped(async move {
            let _turn = this.rearming.lock().await;
            this.rearm(epoch).await
        }))
        .await
    }

    /// `checkNow`: one check of one watch.
    pub async fn check_now(&self, bot_id: &str, routine_id: &str) -> Result<BotWatchOutcome, String> {
        settled(self.inner.start_check(bot_id.to_owned(), routine_id.to_owned())).await
    }

    /// `dispose`.
    pub fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        let flights: Vec<AbortSignal> = self.inner.flights().values().map(|flight| flight.abort.clone()).collect();
        for abort in flights {
            abort.abort("Watches stopped.");
        }
        self.inner.timers.clear();
    }

    /// `resume`.
    pub fn resume(&self) {
        self.inner.disposed.store(false, Ordering::SeqCst);
    }

    /// `idle`: checks already started, including their durable hand-offs, have settled.
    pub async fn idle(&self) {
        self.inner.checks.idle().await;
    }
}

/// `createBotWatches`.
pub fn create_bot_watches(dependencies: BotWatchDependencies) -> BotWatches {
    BotWatches {
        inner: Arc::new(WatchInner {
            deps: dependencies,
            timers: TimerSlots::default(),
            in_flight: Mutex::default(),
            checks: Arc::default(),
            rearming: AsyncMutex::new(()),
            disposed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }),
    }
}
