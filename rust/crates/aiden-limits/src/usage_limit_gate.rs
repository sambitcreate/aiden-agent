//! Port of `UsageLimitGate` from `main/services/usage-limit-core.ts`: per-limit coordination for
//! every request in the process. While a limit holds, one request (the test) waits for the next
//! try time and sends; the others wait in line without sending. When the test gets an answer, the
//! line leaves one request at a time, 1 to 5 seconds apart.
//!
//! The gate is synchronous and clock-injected: timers go through [`GateClock`], and a waiting
//! request is an [`AcquireHandle`] that can be polled, awaited, or blocked on.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, Waker};

use aiden_generation_core::contracts::UsageOwner;
use indexmap::IndexMap;

use crate::usage_limit_core::{USAGE_LIMIT_REFUSE_MS, USAGE_LIMIT_RETRY_NOW_INTERVAL_MS, UsageLimitEntry};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `UsageLimitGateClock`: time, timers and randomness, injected.
pub trait GateClock: Send + Sync {
    /// Epoch ms.
    fn now(&self) -> f64;
    /// Runs `callback` after `ms`; returns a handle for [`GateClock::clear_timer`].
    fn set_timer(&self, ms: f64, callback: Box<dyn FnOnce() + Send>) -> u64;
    /// Cancels a timer.
    fn clear_timer(&self, handle: u64);
    /// `Math.random()`.
    fn random(&self) -> f64;
}

/// `UsageLimitTicket`: a request's permission to send.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageLimitTicket {
    /// Send. `testing`: this request tests the limit held on `key`. `off`: waiting was turned off
    /// while it waited.
    Send {
        /// Request id.
        id: u64,
        /// The held key it tests.
        key: Option<String>,
        /// It is the test.
        testing: bool,
        /// Waiting was turned off.
        off: bool,
    },
    /// A recent give-up turned it away.
    Refused {
        /// Reset, when known.
        reset_at: Option<f64>,
    },
    /// The held limit's next try is past this request's longest wait.
    TooLong {
        /// Reset, when known.
        reset_at: Option<f64>,
        /// The longest wait.
        max_wait_ms: f64,
        /// It had been waiting before it found out.
        waited: bool,
    },
    /// Its signal aborted.
    Aborted,
}

impl UsageLimitTicket {
    /// Whether the ticket sends as the test of a held limit.
    pub fn is_test(&self) -> bool {
        matches!(self, UsageLimitTicket::Send { testing: true, .. })
    }
}

/// A wait as the app shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLimitWait {
    /// Owner.
    pub owner: UsageOwner,
    /// Provider.
    pub provider_id: String,
    /// Provider name as shown.
    pub provider_label: String,
    /// Model.
    pub model_id: String,
    /// When the next try goes.
    pub next_try_at: f64,
    /// Provider's reset.
    pub reset_at: Option<f64>,
    /// This request is the one that will test the limit.
    pub testing: bool,
    /// The test is out now.
    pub trying: bool,
}

#[derive(Default)]
struct AbortState {
    aborted: bool,
    listeners: Vec<Box<dyn FnOnce() + Send>>,
}

/// `AbortSignal`: ends a wait.
#[derive(Clone, Default)]
pub struct AbortSignal(Arc<Mutex<AbortState>>);

impl std::fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbortSignal").field("aborted", &self.aborted()).finish()
    }
}

impl AbortSignal {
    /// A fresh signal.
    pub fn new() -> Self {
        Self::default()
    }
    /// Whether it aborted.
    pub fn aborted(&self) -> bool {
        lock(&self.0).aborted
    }
    /// Aborts once; listeners run outside the signal's lock.
    pub fn abort(&self) {
        let listeners = {
            let mut state = lock(&self.0);
            if state.aborted {
                return;
            }
            state.aborted = true;
            std::mem::take(&mut state.listeners)
        };
        for listener in listeners {
            listener();
        }
    }
    fn on_abort(&self, listener: Box<dyn FnOnce() + Send>) {
        lock(&self.0).listeners.push(listener);
    }
}

/// `UsageLimitAcquireOptions`.
#[derive(Debug, Clone)]
pub struct UsageLimitAcquireOptions {
    /// Owner.
    pub owner: UsageOwner,
    /// Provider name as shown.
    pub provider_label: String,
    /// Model.
    pub model_id: String,
    /// Ends the wait.
    pub signal: Option<AbortSignal>,
    /// The same request's last ticket, when it met the limit and waits again.
    pub previous: Option<UsageLimitTicket>,
    /// The longest wait in force; 0 sends at once.
    pub max_wait_ms: Option<f64>,
}

impl UsageLimitAcquireOptions {
    /// Options for an owner, with no signal, previous ticket or longest wait.
    pub fn new(owner: UsageOwner, provider_label: &str, model_id: &str) -> Self {
        Self {
            owner,
            provider_label: provider_label.into(),
            model_id: model_id.into(),
            signal: None,
            previous: None,
            max_wait_ms: None,
        }
    }
}

#[derive(Default)]
struct SlotState {
    ticket: Option<UsageLimitTicket>,
    waker: Option<Waker>,
}

#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

impl Slot {
    fn resolve(&self, ticket: UsageLimitTicket) {
        let waker = {
            let mut state = lock(&self.state);
            if state.ticket.is_some() {
                return;
            }
            state.ticket = Some(ticket);
            state.waker.take()
        };
        self.ready.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// A pending `acquire`: poll it with [`AcquireHandle::ticket`], await it, or block with
/// [`AcquireHandle::wait`].
#[derive(Clone)]
pub struct AcquireHandle(Arc<Slot>);

impl std::fmt::Debug for AcquireHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("AcquireHandle").field(&self.ticket()).finish()
    }
}

impl AcquireHandle {
    /// The ticket, once the wait ended.
    pub fn ticket(&self) -> Option<UsageLimitTicket> {
        lock(&self.0.state).ticket.clone()
    }
    /// Blocks the thread until the wait ends.
    pub fn wait(&self) -> UsageLimitTicket {
        let mut state = lock(&self.0.state);
        loop {
            if let Some(ticket) = &state.ticket {
                return ticket.clone();
            }
            state = self.0.ready.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Future for AcquireHandle {
    type Output = UsageLimitTicket;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<UsageLimitTicket> {
        let mut state = lock(&self.0.state);
        match &state.ticket {
            Some(ticket) => Poll::Ready(ticket.clone()),
            None => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

#[derive(Clone)]
struct Holder {
    owner: UsageOwner,
    provider_label: String,
    model_id: String,
    key: String,
}

struct Waiter {
    holder: Holder,
    max_wait_ms: Option<f64>,
}

struct Pending {
    keys: Vec<String>,
    options: UsageLimitAcquireOptions,
    timer: Option<u64>,
    slot: Arc<Slot>,
    token: u64,
}

#[derive(Default)]
struct State {
    entries: IndexMap<String, UsageLimitEntry>,
    testers: IndexMap<String, u64>,
    waiters: IndexMap<u64, Waiter>,
    flights: IndexMap<u64, Holder>,
    lines: HashMap<String, Vec<u64>>,
    draining: HashMap<String, u64>,
    last_retry_now: HashMap<String, f64>,
    pending: HashMap<u64, Pending>,
    next_id: u64,
    next_token: u64,
    changed: bool,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    clock: Arc<dyn GateClock>,
    me: Weak<Inner>,
    state: Mutex<State>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
}

/// `UsageLimitGate`.
#[derive(Clone)]
pub struct UsageLimitGate(Arc<Inner>);

impl std::fmt::Debug for UsageLimitGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageLimitGate").field("entries", &self.snapshot()).finish()
    }
}

/// A [`UsageLimitGate`] that does not keep it alive, for what the gate itself holds.
#[derive(Clone)]
pub struct WeakUsageLimitGate(Weak<Inner>);

impl WeakUsageLimitGate {
    /// The gate, while something still holds it.
    pub fn upgrade(&self) -> Option<UsageLimitGate> {
        self.0.upgrade().map(UsageLimitGate)
    }
}

/// Removes an `on_change` listener when called.
pub struct Unsubscribe(Weak<Inner>, u64);

impl Unsubscribe {
    /// Removes the listener.
    pub fn call(self) {
        if let Some(inner) = self.0.upgrade() {
            lock(&inner.listeners).retain(|(id, _)| *id != self.1);
        }
    }
}

impl Inner {
    fn with<R>(&self, f: impl FnOnce(&mut State, &Inner) -> R) -> R {
        let (result, changed) = {
            let mut state = lock(&self.state);
            let result = f(&mut state, self);
            (result, std::mem::take(&mut state.changed))
        };
        if changed {
            let listeners: Vec<Listener> = lock(&self.listeners).iter().map(|(_, l)| Arc::clone(l)).collect();
            for listener in listeners {
                // A listener never stops the gate.
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener())).is_err() {
                    // Ignored: the remaining listeners still run.
                }
            }
        }
        result
    }

    fn timer(&self, ms: f64, run: impl FnOnce(&mut State, &Inner) + Send + 'static) -> u64 {
        let me = self.me.clone();
        self.clock.set_timer(
            ms.max(0.0),
            Box::new(move || {
                if let Some(inner) = me.upgrade() {
                    inner.with(run);
                }
            }),
        )
    }
}

fn same_owner(a: &UsageOwner, b: &UsageOwner) -> bool {
    a == b
}

impl State {
    fn holding(&self, keys: &[String]) -> Option<UsageLimitEntry> {
        keys.iter().find_map(|key| self.entries.get(key).cloned())
    }

    fn live_tester(&mut self, key: &str) -> Option<u64> {
        let tester = *self.testers.get(key)?;
        if self.waiters.contains_key(&tester) || self.flights.contains_key(&tester) {
            return Some(tester);
        }
        self.testers.shift_remove(key);
        None
    }

    fn leave_line(&mut self, key: &str, id: u64) {
        let Some(line) = self.lines.get_mut(key) else { return };
        line.retain(|other| *other != id);
        if line.is_empty() {
            self.lines.remove(key);
        }
    }

    fn leave_testing(&mut self, cx: &Inner, id: u64) {
        let keys: Vec<String> = self.testers.iter().filter(|(_, t)| **t == id).map(|(k, _)| k.clone()).collect();
        for key in keys {
            self.testers.shift_remove(&key);
            self.promote(cx, &key);
        }
    }

    fn shift_line(&mut self, key: &str) -> Option<u64> {
        let line = self.lines.get_mut(key)?;
        let next = (!line.is_empty()).then(|| line.remove(0));
        if line.is_empty() {
            self.lines.remove(key);
        }
        next
    }

    fn promote(&mut self, cx: &Inner, key: &str) {
        if let Some(next) = self.shift_line(key) {
            self.wake(cx, next);
        }
    }

    fn wake(&mut self, cx: &Inner, id: u64) {
        if self.waiters.contains_key(&id) {
            self.look(cx, id);
        }
    }

    fn spacing(cx: &Inner) -> f64 {
        1_000.0 + (cx.clock.random() * 4_000.0).floor()
    }

    fn drain(&mut self, cx: &Inner, key: &str) {
        if self.draining.contains_key(key) {
            return;
        }
        let timer = State::drain_timer(cx, key.to_owned());
        self.draining.insert(key.to_owned(), timer);
    }

    fn drain_timer(cx: &Inner, key: String) -> u64 {
        cx.timer(State::spacing(cx), move |state, cx| state.drain_step(cx, &key))
    }

    fn drain_step(&mut self, cx: &Inner, key: &str) {
        self.draining.remove(key);
        if self.entries.contains_key(key) {
            return;
        }
        let Some(next) = self.shift_line(key) else { return };
        self.wake(cx, next);
        if self.lines.contains_key(key) && !self.draining.contains_key(key) {
            let timer = State::drain_timer(cx, key.to_owned());
            self.draining.insert(key.to_owned(), timer);
        }
    }

    fn stop_draining(&mut self, cx: &Inner, key: &str) {
        if let Some(timer) = self.draining.remove(key) {
            cx.clock.clear_timer(timer);
        }
    }

    fn finish(&mut self, cx: &Inner, id: u64, ticket: UsageLimitTicket) {
        let Some(pending) = self.pending.remove(&id) else { return };
        if let Some(timer) = pending.timer {
            cx.clock.clear_timer(timer);
        }
        let waiter = self.waiters.shift_remove(&id);
        if let Some(waiter) = &waiter {
            self.leave_line(&waiter.holder.key, id);
        }
        match (&ticket, waiter) {
            (UsageLimitTicket::Send { testing: true, .. }, Some(waiter)) => {
                self.flights.insert(id, waiter.holder);
            }
            _ => self.leave_testing(cx, id),
        }
        self.changed = true;
        pending.slot.resolve(ticket);
    }

    fn look(&mut self, cx: &Inner, id: u64) {
        let Some(pending) = self.pending.get_mut(&id) else { return };
        if let Some(timer) = pending.timer.take() {
            cx.clock.clear_timer(timer);
        }
        let keys = pending.keys.clone();
        let options = pending.options.clone();
        let token = pending.token;
        let now = cx.clock.now();
        let Some(mut entry) = self.holding(&keys) else {
            self.finish(cx, id, UsageLimitTicket::Send { id, key: None, testing: false, off: false });
            return;
        };
        if let Some(refuse_until) = entry.refuse_until {
            if refuse_until > now {
                self.finish(cx, id, UsageLimitTicket::Refused { reset_at: entry.reset_at });
                return;
            }
            // The refusal ran out: the next request tests the limit again.
            entry.refuse_until = None;
            entry.next_try_at = now;
            self.entries.insert(entry.key.clone(), entry.clone());
        }
        let max_wait_ms = self.waiters.get(&id).and_then(|w| w.max_wait_ms).or(options.max_wait_ms);
        if max_wait_ms.is_some_and(|m| m <= 0.0) {
            self.finish(cx, id, UsageLimitTicket::Send { id, key: None, testing: false, off: true });
            return;
        }
        // A reset counts as the time the limit clears; the try lands a little after it.
        if let Some(max) = max_wait_ms
            && entry.next_try_at > now
            && entry.reset_at.unwrap_or(entry.next_try_at) > entry.since + max
        {
            let waited = self.waiters.contains_key(&id);
            self.finish(cx, id, UsageLimitTicket::TooLong { reset_at: entry.reset_at, max_wait_ms: max, waited });
            return;
        }
        let old_key = self.waiters.get(&id).map(|w| w.holder.key.clone());
        if let Some(old_key) = old_key.filter(|k| *k != entry.key) {
            self.leave_line(&old_key, id);
            self.leave_testing(cx, id);
            if let Some(waiter) = self.waiters.get_mut(&id) {
                waiter.holder.key = entry.key.clone();
            }
            if !self.pending.contains_key(&id) {
                return;
            }
        }
        if !self.waiters.contains_key(&id) {
            self.waiters.insert(
                id,
                Waiter {
                    holder: Holder {
                        owner: options.owner.clone(),
                        provider_label: options.provider_label.clone(),
                        model_id: options.model_id.clone(),
                        key: entry.key.clone(),
                    },
                    max_wait_ms,
                },
            );
        }
        let tester = self.live_tester(&entry.key);
        if tester.is_none() || tester == Some(id) {
            self.testers.insert(entry.key.clone(), id);
            self.leave_line(&entry.key, id);
            let delay = entry.next_try_at - now;
            if delay <= 0.0 {
                self.finish(cx, id, UsageLimitTicket::Send { id, key: Some(entry.key), testing: true, off: false });
                return;
            }
            let timer = cx.timer(delay, move |state, cx| {
                if state.pending.get(&id).is_some_and(|p| p.token == token) {
                    if let Some(p) = state.pending.get_mut(&id) {
                        p.timer = None;
                    }
                    state.look(cx, id);
                }
            });
            if let Some(pending) = self.pending.get_mut(&id) {
                pending.timer = Some(timer);
            }
            self.changed = true;
            return;
        }
        let line = self.lines.entry(entry.key).or_default();
        if !line.contains(&id) {
            line.push(id);
        }
        self.changed = true;
    }
}

impl UsageLimitGate {
    /// A gate on `clock`.
    pub fn new(clock: Arc<dyn GateClock>) -> Self {
        Self(Arc::new_cyclic(|me| Inner {
            clock,
            me: me.clone(),
            state: Mutex::new(State { next_id: 1, ..State::default() }),
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
        }))
    }

    /// Add held limits, for example from the file a previous run left.
    pub fn load(&self, entries: &[UsageLimitEntry]) {
        self.0.with(|state, _| {
            for entry in entries {
                state.entries.insert(entry.key.clone(), entry.clone());
            }
            state.changed = true;
        });
    }

    /// Every held limit.
    pub fn snapshot(&self) -> Vec<UsageLimitEntry> {
        lock(&self.0.state).entries.values().cloned().collect()
    }

    /// The limit held on `key`.
    pub fn entry(&self, key: &str) -> Option<UsageLimitEntry> {
        lock(&self.0.state).entries.get(key).cloned()
    }

    /// This gate for a listener of its own: a listener that held the gate would keep both, and the
    /// timer thread behind them, until the process ends.
    pub fn downgrade(&self) -> WeakUsageLimitGate {
        WeakUsageLimitGate(Arc::downgrade(&self.0))
    }

    /// Calls `listener` after each change.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> Unsubscribe {
        let id = self.0.next_listener.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.listeners).push((id, Arc::new(listener)));
        Unsubscribe(Arc::downgrade(&self.0), id)
    }

    /// Every request waiting now, and every test out now, for the app to show.
    pub fn waits(&self) -> Vec<UsageLimitWait> {
        let state = lock(&self.0.state);
        let add = |holder: &Holder, testing: bool, trying: bool| {
            state.entries.get(&holder.key).map(|entry| UsageLimitWait {
                owner: holder.owner.clone(),
                provider_id: entry.provider_id.clone(),
                provider_label: holder.provider_label.clone(),
                model_id: holder.model_id.clone(),
                next_try_at: entry.next_try_at,
                reset_at: entry.reset_at,
                testing,
                trying,
            })
        };
        let mut result = Vec::new();
        for (id, waiter) in &state.waiters {
            result.extend(add(&waiter.holder, state.testers.get(&waiter.holder.key) == Some(id), false));
        }
        for flight in state.flights.values() {
            result.extend(add(flight, true, true));
        }
        result
    }

    /// Whether a request of this owner waits for a limit to clear.
    pub fn is_held(&self, owner: &UsageOwner) -> bool {
        lock(&self.0.state).waiters.values().any(|w| same_owner(&w.holder.owner, owner))
    }

    /// Wait until a request on `keys` may send.
    pub fn acquire(&self, keys: &[String], options: UsageLimitAcquireOptions) -> AcquireHandle {
        let slot = Arc::new(Slot::default());
        let handle = AcquireHandle(Arc::clone(&slot));
        let signal = options.signal.clone();
        let registration = self.0.with(|state, cx| {
            let id = match &options.previous {
                Some(UsageLimitTicket::Send { id, .. }) => *id,
                _ => {
                    let id = state.next_id;
                    state.next_id += 1;
                    id
                }
            };
            state.flights.shift_remove(&id);
            if signal.as_ref().is_some_and(AbortSignal::aborted) {
                state.leave_testing(cx, id);
                slot.resolve(UsageLimitTicket::Aborted);
                return None;
            }
            if state.holding(keys).is_none() {
                state.leave_testing(cx, id);
                slot.resolve(UsageLimitTicket::Send { id, key: None, testing: false, off: false });
                return None;
            }
            state.next_token += 1;
            let token = state.next_token;
            state.pending.insert(
                id,
                Pending { keys: keys.to_vec(), options: options.clone(), timer: None, slot: Arc::clone(&slot), token },
            );
            state.look(cx, id);
            state.pending.contains_key(&id).then_some((id, token))
        });
        if let (Some((id, token)), Some(signal)) = (registration, signal) {
            let me = Arc::downgrade(&self.0);
            signal.on_abort(Box::new(move || {
                if let Some(inner) = me.upgrade() {
                    inner.with(|state, cx| {
                        if state.pending.get(&id).is_some_and(|p| p.token == token) {
                            state.finish(cx, id, UsageLimitTicket::Aborted);
                        }
                    });
                }
            }));
        }
        handle
    }

    /// The provider answered with something other than a limit: the limit it tested is gone.
    pub fn answered(&self, ticket: &UsageLimitTicket) {
        let UsageLimitTicket::Send { id, key, testing, .. } = ticket else { return };
        self.0.with(|state, cx| {
            let was_out = state.flights.shift_remove(id).is_some();
            let Some(key) = key.as_ref().filter(|_| *testing) else {
                state.changed |= was_out;
                return;
            };
            if state.testers.get(key) == Some(id) {
                state.testers.shift_remove(key);
            }
            state.entries.shift_remove(key);
            state.last_retry_now.remove(key);
            state.drain(cx, key);
            state.changed = true;
        });
    }

    /// The request ended without an answer: whoever is next in line tests instead.
    pub fn release(&self, ticket: &UsageLimitTicket) {
        let UsageLimitTicket::Send { id, key, testing, .. } = ticket else { return };
        self.0.with(|state, cx| {
            let was_out = state.flights.shift_remove(id).is_some();
            if let Some(key) = key.as_ref().filter(|_| *testing)
                && state.testers.get(key) == Some(id)
            {
                state.testers.shift_remove(key);
                state.promote(cx, key);
            }
            state.changed |= was_out;
        });
    }

    /// Hold a limit. The request that hit it waits again with `previous` and tests it next.
    pub fn hold(&self, entry: UsageLimitEntry) {
        self.0.with(|state, cx| {
            state.stop_draining(cx, &entry.key);
            state.entries.insert(entry.key.clone(), entry);
            state.changed = true;
        });
    }

    /// The wait was given up: new requests on this limit fail at once for a while, and so does
    /// the line.
    pub fn refuse(
        &self,
        key: &str,
        provider_id: &str,
        model_id: Option<&str>,
        reset_at: Option<f64>,
        ticket: Option<&UsageLimitTicket>,
    ) {
        self.0.with(|state, cx| {
            let now = cx.clock.now();
            let existing = state.entries.get(key).cloned();
            let refuse_until = reset_at.unwrap_or(now + USAGE_LIMIT_REFUSE_MS).min(now + USAGE_LIMIT_REFUSE_MS);
            state.stop_draining(cx, key);
            state.entries.insert(
                key.to_owned(),
                UsageLimitEntry {
                    key: key.to_owned(),
                    provider_id: provider_id.to_owned(),
                    model_id: model_id.filter(|m| !m.is_empty()).map(str::to_owned),
                    since: existing.as_ref().map_or(now, |e| e.since),
                    next_try_at: refuse_until,
                    reset_at: reset_at.or(existing.as_ref().and_then(|e| e.reset_at)),
                    attempts: existing.as_ref().map_or(0.0, |e| e.attempts),
                    plan: false,
                    refuse_until: Some(refuse_until),
                },
            );
            if let Some(UsageLimitTicket::Send { id, .. }) = ticket {
                state.flights.shift_remove(id);
                if state.testers.get(key) == Some(id) {
                    state.testers.shift_remove(key);
                }
            }
            let waiting: Vec<u64> =
                state.waiters.iter().filter(|(_, w)| w.holder.key == key).map(|(id, _)| *id).collect();
            for id in waiting {
                state.wake(cx, id);
            }
            state.changed = true;
        });
    }

    /// The owner changed the longest wait: every waiting request looks again.
    pub fn set_max_wait(&self, max_wait_ms: f64) {
        self.0.with(|state, cx| {
            for waiter in state.waiters.values_mut() {
                waiter.max_wait_ms = Some(max_wait_ms);
            }
            let ids: Vec<u64> = state.waiters.keys().copied().collect();
            for id in ids {
                state.wake(cx, id);
            }
        });
    }

    /// Retry now for one owner: each limit it waits on is tested at once, at most once per 30
    /// seconds. Returns whether a test started.
    pub fn retry_now(&self, owner: &UsageOwner) -> bool {
        self.0.with(|state, cx| {
            let now = cx.clock.now();
            let mut started = false;
            let mut keys: Vec<String> = Vec::new();
            for waiter in state.waiters.values() {
                if same_owner(&waiter.holder.owner, owner) && !keys.contains(&waiter.holder.key) {
                    keys.push(waiter.holder.key.clone());
                }
            }
            for key in keys {
                let Some(entry) = state.entries.get(&key).cloned() else { continue };
                if entry.refuse_until.is_some() {
                    continue;
                }
                if state.last_retry_now.get(&key).is_some_and(|last| now - last < USAGE_LIMIT_RETRY_NOW_INTERVAL_MS) {
                    continue;
                }
                let tester = state.live_tester(&key);
                // A test is already out: its answer comes first.
                if tester.is_some_and(|t| state.flights.contains_key(&t)) {
                    continue;
                }
                state.last_retry_now.insert(key.clone(), now);
                state.entries.insert(key.clone(), UsageLimitEntry { next_try_at: now, ..entry });
                match tester.filter(|t| state.waiters.contains_key(t)) {
                    Some(t) => state.wake(cx, t),
                    None => state.promote(cx, &key),
                }
                started = true;
            }
            state.changed |= started;
            started
        })
    }
}
