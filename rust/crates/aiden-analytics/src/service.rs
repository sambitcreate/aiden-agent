//! The analytics service (`analytics-service.ts`): consent, the launch kind, held actions, the
//! daily `app_active` check, crash capture, opt-out and shutdown, over an injected settings store
//! and transport factory.
//!
//! Consent changes run one at a time in the order they were asked for, on their own threads, so a
//! slow settings write or a final opt-out request cannot finish after a newer change and overwrite
//! it (the TS consent queue). Every public operation has an `*_async` form returning a [`Pending`]
//! that can be waited on from any thread; the plain forms wait immediately, which is what the app
//! uses.

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, IdSource};
use aiden_json::{Object, Value};

use crate::consent::{
    AnalyticsState, BlockReason, SendStatus, analytics_send_status, disable_analytics, enable_analytics,
    ensure_install_id, env_disables_analytics, mark_notice_shown,
};
use crate::core::{
    AnalyticsCore, AnalyticsMessage, CoreOptions, CoreTransport, ExceptionContext, ExceptionLevel, ExceptionOrigin,
    ExceptionProcessType, ExceptionSource, SuperProperties, TransportError,
};
use crate::crash::{
    CrashDiagnosticDetail, CrashDiagnosticEvent, CrashSignal, PendingCrashIdentity, RawError, RunStart,
    crash_signal_for, delete_pending_crash, error_input, read_pending_crash, write_pending_crash_sync,
};
use crate::event::{Event, OnboardingOutcome};
use crate::sanitize::{ErrorInput, sanitize_exception};
use crate::time::calendar_day;
use crate::transport::ServiceTransport;

/// `PENDING_CRASH_FILE` and `RUN_MARKER_FILE`, shared with the crash module.
pub use crate::crash::{PENDING_CRASH_FILE, RUN_MARKER_FILE, begin_run, end_run};
/// `MAX_HELD_EVENTS`: actions held while start is still running.
pub const MAX_HELD_EVENTS: usize = 100;
/// `ACTIVE_CHECK_INTERVAL_MS`: the daily-activity check runs hourly.
pub const ACTIVE_CHECK_INTERVAL_MS: u64 = 60 * 60 * 1_000;
/// `DISABLED_EVENT_TIMEOUT_MS`: how long the final `analytics_disabled` request may take.
pub const DISABLED_EVENT_TIMEOUT: Duration = Duration::from_millis(1_500);
/// The default shutdown budget.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1_500);
/// How long a renderer asking about error details waits for startup to settle.
pub const STARTUP_STATUS_TIMEOUT: Duration = Duration::from_millis(1_000);

/// `AnalyticsStatus`, as the renderer reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalyticsStatus {
    /// The person's switch.
    pub enabled: bool,
    /// `DO_NOT_TRACK` or `AIDEN_ANALYTICS=0`.
    pub env_disabled: bool,
    /// Whether this build can send at all.
    pub has_key: bool,
    /// Whether the first-run notice still has to be shown.
    pub notice_pending: bool,
}

impl AnalyticsStatus {
    /// The IPC shape (`{enabled, envDisabled, hasKey, noticePending}`).
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("enabled", self.enabled.into());
        o.insert("envDisabled", self.env_disabled.into());
        o.insert("hasKey", self.has_key.into());
        o.insert("noticePending", self.notice_pending.into());
        Value::Object(o)
    }
}

/// The settings store failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct StoreError(pub String);

/// Where the consent state lives (`settings.json` `analytics`).
pub trait AnalyticsStateStore: Send + Sync {
    /// The current state.
    fn read(&self) -> Result<AnalyticsState, StoreError>;
    /// Replace the state with `mutate(current)` and return what was written. `is_current` is the
    /// requesting window's ownership: a store checks it just before publishing and fails when the
    /// requester is gone, so a replaced document cannot change consent.
    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError>;
}

/// Creates the transport once sending is allowed (`createTransport`; `None` = no key).
pub type TransportFactory = Box<dyn Fn() -> Result<Arc<dyn ServiceTransport>, TransportError> + Send + Sync>;

/// Runs the hourly check (`setInterval` / `clearInterval`).
pub trait IntervalScheduler: Send + Sync {
    /// Run `callback` every `interval_ms` until [`IntervalScheduler::stop`].
    fn start(&self, callback: Box<dyn Fn() + Send + Sync>, interval_ms: u64);
    /// Stop the running interval, if any.
    fn stop(&self);
}

/// An error kind for the log; never carries user data.
pub type ServiceLog = Box<dyn Fn(&str) + Send + Sync>;

/// `AnalyticsServiceOptions`.
pub struct ServiceOptions {
    /// The consent store.
    pub store: Box<dyn AnalyticsStateStore>,
    /// The environment the app started with.
    pub env: EnvSnapshot,
    /// `None` when the build has no key.
    pub create_transport: Option<TransportFactory>,
    /// Attached to every event.
    pub super_properties: SuperProperties,
    /// Absolute paths or URL prefixes of the app bundle (`appRoots`).
    pub app_roots: Vec<String>,
    /// Where the run marker and pending crash record live.
    pub run_directory: PathBuf,
    /// Whether a provider id is built in (otherwise it is reported as `custom`).
    pub is_builtin_provider: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Install and run ids.
    pub ids: Arc<dyn IdSource>,
    /// The local UTC offset at an instant, for the calendar day (`None` = UTC).
    pub local_offset_ms: Option<Box<dyn Fn(i64) -> i64 + Send + Sync>>,
    /// The hourly check.
    pub scheduler: Box<dyn IntervalScheduler>,
    /// `log`.
    pub log: Option<ServiceLog>,
    /// `onSendingChanged`.
    pub on_sending_changed: Option<Box<dyn Fn(bool) + Send + Sync>>,
    /// Consent as saved on disk, read synchronously. Only a fatal crash during startup needs it,
    /// before the transport exists.
    pub read_state_sync: Option<Box<dyn Fn() -> Option<AnalyticsState> + Send + Sync>>,
    /// `uptimeSeconds`; defaults to the time since the service was created.
    pub uptime_seconds: Option<Box<dyn Fn() -> f64 + Send + Sync>>,
}

/// A consent change failed; the message is safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConsentError(pub &'static str);

/// A handle to work running on another thread (the TS promise).
pub struct Pending<T> {
    shared: Arc<Completion<T>>,
}

struct Completion<T> {
    result: Mutex<Option<T>>,
    ready: Condvar,
}

impl<T: Clone> Pending<T> {
    fn new() -> (Self, PendingSetter<T>) {
        let shared = Arc::new(Completion { result: Mutex::new(None), ready: Condvar::new() });
        (Self { shared: Arc::clone(&shared) }, PendingSetter { shared })
    }

    /// Wait for the result.
    pub fn wait(&self) -> T {
        let mut result = match self.shared.result.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        while result.is_none() {
            result = match self.shared.ready.wait(result) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
        match result.clone() {
            Some(value) => value,
            None => panic!("the result is set before the wait returns"),
        }
    }

    /// Set the result from the completing side (also used when a worker could not be spawned).
    fn set(&self, value: T) {
        let mut result = match self.shared.result.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *result = Some(value);
        self.shared.ready.notify_all();
    }

    /// Wait at most `timeout`; `None` when the work did not finish.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<T> {
        let mut result = match self.shared.result.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut waited = Duration::ZERO;
        while result.is_none() {
            if waited >= timeout {
                return None;
            }
            let slice = Duration::from_millis(10).min(timeout - waited);
            let (guard, _) = match self.shared.ready.wait_timeout(result, slice) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            result = guard;
            waited += slice;
        }
        result.clone()
    }
}

impl<T> Clone for Pending<T> {
    fn clone(&self) -> Self {
        Self { shared: Arc::clone(&self.shared) }
    }
}

struct PendingSetter<T> {
    shared: Arc<Completion<T>>,
}

impl<T> Clone for PendingSetter<T> {
    fn clone(&self) -> Self {
        Self { shared: Arc::clone(&self.shared) }
    }
}

impl<T> PendingSetter<T> {
    fn complete(&self, value: T) {
        let mut result = match self.shared.result.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *result = Some(value);
        self.shared.ready.notify_all();
    }
}

struct Adapter(Arc<dyn ServiceTransport>);

impl CoreTransport for Adapter {
    fn capture(&self, message: AnalyticsMessage) -> Result<(), TransportError> {
        self.0.capture(message);
        Ok(())
    }
}

/// An action held while `start` runs (TS holds a closure per action).
enum HeldAction {
    /// A registry event with typed properties.
    Event(Event),
    /// A report from the shared seam (any registry event name).
    Raw(String, Option<Object>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchKindState {
    Cold,
    AfterUpdate,
    AfterCrash,
}

struct State {
    started: bool,
    run: Option<RunStart>,
    install_id: Option<String>,
    early_crash_written: bool,
    unclean_exit_owed: bool,
    launch_kind: LaunchKindState,
    pending_update: Option<(String, String)>,
    opened_sent: bool,
    transport: Option<Arc<dyn ServiceTransport>>,
    core: Option<AnalyticsCore>,
    timer: bool,
    active_day: Option<String>,
    held: Option<Vec<HeldAction>>,
    startup_complete: bool,
    shutdown_requested: bool,
    activating: Option<u64>,
    activation_counter: u64,
    generation: u64,
    action_epoch: u64,
    pending_consent_changes: u32,
    next_ticket: u64,
    serving_ticket: u64,
}

struct Inner {
    options: ServiceOptions,
    has_key: bool,
    env_disabled: bool,
    state: Mutex<State>,
    launch_epoch_ms: i64,
    state_changed: Condvar,
    startup: Mutex<Option<Pending<()>>>,
    crash_sends: Mutex<u32>,
    crash_sends_changed: Condvar,
}

/// `createAnalyticsService`.
#[derive(Clone)]
pub struct AnalyticsService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for AnalyticsService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalyticsService").field("has_key", &self.inner.has_key).finish_non_exhaustive()
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn log(&self, message: &str) {
        if let Some(log) = &self.options.log {
            let call = AssertUnwindSafe(|| log(message));
            let _ignored = std::panic::catch_unwind(call);
        }
    }

    fn sending_changed(&self, sending: bool) {
        if let Some(notify) = &self.options.on_sending_changed {
            let call = AssertUnwindSafe(|| notify(sending));
            if std::panic::catch_unwind(call).is_err() {
                self.log("The renderer could not be told about usage data.");
            }
        }
    }

    fn send_status(&self, state: &AnalyticsState) -> SendStatus {
        analytics_send_status(state, &self.options.env, self.has_key)
    }

    fn to_status(&self, state: &AnalyticsState) -> AnalyticsStatus {
        AnalyticsStatus {
            enabled: state.enabled,
            env_disabled: self.env_disabled,
            has_key: self.has_key,
            notice_pending: self.has_key && !self.env_disabled && state.enabled && state.notice_shown_at.is_none(),
        }
    }

    fn status(&self) -> AnalyticsStatus {
        match self.options.store.read() {
            Ok(state) => self.to_status(&state),
            Err(_) => {
                self.log("Analytics settings could not be read.");
                AnalyticsStatus {
                    enabled: false,
                    env_disabled: self.env_disabled,
                    has_key: self.has_key,
                    notice_pending: false,
                }
            }
        }
    }

    fn start_run(&self, st: &mut State) -> RunStart {
        if let Some(run) = &st.run {
            return run.clone();
        }
        let run = begin_run(&self.options.run_directory, &self.options.ids.uuid());
        st.run = Some(run.clone());
        run
    }

    fn today(&self) -> String {
        let now = self.options.clock.now_ms();
        let offset = self.options.local_offset_ms.as_ref().map_or(0, |f| f(now));
        calendar_day(now, offset)
    }

    fn wait_turn(&self, ticket: u64) {
        let mut st = self.lock();
        while st.serving_ticket != ticket {
            st = match self.state_changed.wait(st) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    fn finish_ticket(&self, ticket: u64) {
        let mut st = self.lock();
        st.serving_ticket = ticket + 1;
        st.pending_consent_changes = st.pending_consent_changes.saturating_sub(1);
        self.state_changed.notify_all();
    }

    fn wait_consent_idle(&self, timeout: Duration) {
        let mut waited = Duration::ZERO;
        let mut st = self.lock();
        while st.pending_consent_changes > 0 {
            if waited >= timeout {
                return;
            }
            let slice = Duration::from_millis(10).min(timeout - waited);
            let (guard, _) = match self.state_changed.wait_timeout(st, slice) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            st = guard;
            waited += slice;
        }
    }

    fn wait_startup(&self, timeout: Duration) {
        let mut waited = Duration::ZERO;
        let mut st = self.lock();
        if !st.started {
            return;
        }
        while !st.startup_complete {
            if waited >= timeout {
                return;
            }
            let slice = Duration::from_millis(10).min(timeout - waited);
            let (guard, _) = match self.state_changed.wait_timeout(st, slice) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            st = guard;
            waited += slice;
        }
    }

    fn cancel_startup(&self) {
        let mut st = self.lock();
        st.generation += 1;
        st.held = None;
        self.state_changed.notify_all();
    }

    fn crash_send_started(self: &Arc<Self>) -> CrashSendGuard {
        {
            let mut sends = match self.crash_sends.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *sends += 1;
        }
        CrashSendGuard { inner: Arc::clone(self) }
    }

    fn wait_crash_sends(&self, timeout: Duration) {
        let mut waited = Duration::ZERO;
        let mut sends = match self.crash_sends.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        while *sends > 0 {
            if waited >= timeout {
                return;
            }
            let slice = Duration::from_millis(10).min(timeout - waited);
            let (guard, _) = match self.crash_sends_changed.wait_timeout(sends, slice) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            sends = guard;
            waited += slice;
        }
    }
}

struct CrashSendGuard {
    inner: Arc<Inner>,
}

impl Drop for CrashSendGuard {
    fn drop(&mut self) {
        let mut sends = match self.inner.crash_sends.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *sends = sends.saturating_sub(1);
        self.inner.crash_sends_changed.notify_all();
    }
}

impl AnalyticsService {
    /// A service over `options`. Nothing is read, created or sent until [`Self::start`].
    pub fn new(options: ServiceOptions) -> Self {
        let has_key = options.create_transport.is_some();
        let env_disabled = env_disables_analytics(&options.env);
        let launch_epoch_ms = options.clock.now_ms();
        let state = State {
            started: false,
            run: None,
            install_id: None,
            early_crash_written: false,
            unclean_exit_owed: false,
            launch_kind: LaunchKindState::Cold,
            pending_update: None,
            opened_sent: false,
            transport: None,
            core: None,
            timer: false,
            active_day: None,
            held: Some(Vec::new()),
            startup_complete: false,
            shutdown_requested: false,
            activating: None,
            activation_counter: 0,
            generation: 0,
            action_epoch: 0,
            pending_consent_changes: 0,
            next_ticket: 0,
            serving_ticket: 0,
        };
        Self {
            inner: Arc::new(Inner {
                options,
                has_key,
                env_disabled,
                state: Mutex::new(state),
                launch_epoch_ms,
                state_changed: Condvar::new(),
                startup: Mutex::new(None),
                crash_sends: Mutex::new(0),
                crash_sends_changed: Condvar::new(),
            }),
        }
    }

    /// `beginRun`: write the run marker (idempotent).
    pub fn begin_run(&self) {
        let mut st = self.inner.lock();
        self.inner.start_run(&mut st);
    }

    /// `start`: read consent, label the launch, activate if allowed, then release held actions.
    pub fn start(&self) {
        self.start_async().wait();
    }

    /// `start` without blocking the caller (the TS promise).
    pub fn start_async(&self) -> Pending<()> {
        let mut startup = match self.inner.startup.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(pending) = &*startup {
            return pending.clone();
        }
        let (pending, setter) = Pending::new();
        *startup = Some(pending.clone());
        {
            let mut st = self.inner.lock();
            if st.started {
                setter.complete(());
                return pending;
            }
            st.started = true;
        }
        let inner = Arc::clone(&self.inner);
        let thread_setter = setter.clone();
        let started = std::thread::Builder::new().name("aiden-analytics-startup".to_owned()).spawn(move || {
            let run = AssertUnwindSafe(|| run_startup(&inner));
            if std::panic::catch_unwind(run).is_err() {
                inner.log("Analytics could not start.");
            }
            thread_setter.complete(());
        });
        if started.is_err() {
            self.inner.log("Analytics could not start.");
        }
        pending
    }

    /// `status`: a failing store reads as off.
    pub fn status(&self) -> AnalyticsStatus {
        self.inner.status()
    }

    /// `setEnabled`. Switching on in Settings also answers the notice. `is_current` is the asking
    /// window's ownership (`None` for an in-process caller).
    pub fn set_enabled(
        &self,
        enabled: bool,
        is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsStatus, ConsentError> {
        self.set_enabled_pending(enabled, is_current).wait()
    }

    /// `setEnabled` without blocking the caller.
    pub fn set_enabled_async(
        &self,
        enabled: bool,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Pending<Result<AnalyticsStatus, ConsentError>> {
        self.enqueue_consent(move |inner| {
            if is_current.as_ref().is_some_and(|current| !current()) {
                return Err(ConsentError("Inactive usage data request."));
            }
            let result = if enabled {
                let now = inner.options.clock.now_ms();
                inner
                    .options
                    .store
                    .update(
                        &mut |s| mark_notice_shown(enable_analytics(s), now),
                        is_current.as_ref().map(|check| check.as_ref() as &dyn Fn() -> bool),
                    )
                    .map(|_| {
                        activate_if_allowed(inner);
                    })
            } else {
                turn_off(inner, false, is_current.as_ref().map(|check| check.as_ref() as &dyn Fn() -> bool))
            };
            match result {
                Ok(()) => Ok(inner.status()),
                Err(_) => {
                    inner.log("The analytics setting could not be saved.");
                    Err(ConsentError("The usage data setting could not be saved."))
                }
            }
        })
    }

    fn set_enabled_pending(
        &self,
        enabled: bool,
        is_current: Option<&dyn Fn() -> bool>,
    ) -> Pending<Result<AnalyticsStatus, ConsentError>> {
        let ticket = self.reserve_consent();
        let (pending, setter) = Pending::new();
        self.inner.wait_turn(ticket);
        let result = AssertUnwindSafe(|| {
            if is_current.is_some_and(|current| !current()) {
                return Err(ConsentError("Inactive usage data request."));
            }
            let result = if enabled {
                let now = self.inner.options.clock.now_ms();
                self.inner.options.store.update(&mut |s| mark_notice_shown(enable_analytics(s), now), is_current).map(
                    |_| {
                        activate_if_allowed(&self.inner);
                    },
                )
            } else {
                turn_off(&self.inner, false, is_current)
            };
            match result {
                Ok(()) => Ok(self.inner.status()),
                Err(_) => {
                    self.inner.log("The analytics setting could not be saved.");
                    Err(ConsentError("The usage data setting could not be saved."))
                }
            }
        });
        let result = match std::panic::catch_unwind(result) {
            Ok(result) => result,
            Err(_) => Err(ConsentError("The usage data setting could not be saved.")),
        };
        self.inner.finish_ticket(ticket);
        setter.complete(result);
        pending
    }

    /// `markNoticeShown`: `enabled: Some(false)` is the notice's Turn off.
    pub fn mark_notice_shown(
        &self,
        enabled: Option<bool>,
        is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsStatus, ConsentError> {
        let ticket = self.reserve_consent();
        let (pending, setter) = Pending::new();
        self.inner.wait_turn(ticket);
        let result = AssertUnwindSafe(|| {
            if is_current.is_some_and(|current| !current()) {
                return Err(ConsentError("Inactive usage data request."));
            }
            let result = if enabled == Some(false) {
                turn_off(&self.inner, true, is_current)
            } else {
                let now = self.inner.options.clock.now_ms();
                self.inner.options.store.update(&mut |s| mark_notice_shown(s, now), is_current).map(|_| {
                    activate_if_allowed(&self.inner);
                })
            };
            match result {
                Ok(()) => Ok(self.inner.status()),
                Err(_) => {
                    self.inner.log("The analytics notice could not be recorded.");
                    Err(ConsentError("The usage data notice could not be saved."))
                }
            }
        });
        let result = match std::panic::catch_unwind(result) {
            Ok(result) => result,
            Err(_) => Err(ConsentError("The usage data notice could not be saved.")),
        };
        self.inner.finish_ticket(ticket);
        setter.complete(result);
        pending.wait()
    }

    /// `markNoticeShown` without blocking the caller.
    pub fn mark_notice_shown_async(&self, enabled: Option<bool>) -> Pending<Result<AnalyticsStatus, ConsentError>> {
        self.enqueue_consent(move |inner| {
            let result = if enabled == Some(false) {
                turn_off(inner, true, None)
            } else {
                let now = inner.options.clock.now_ms();
                inner.options.store.update(&mut |s| mark_notice_shown(s, now), None).map(|_| {
                    activate_if_allowed(inner);
                })
            };
            match result {
                Ok(()) => Ok(inner.status()),
                Err(_) => {
                    inner.log("The analytics notice could not be recorded.");
                    Err(ConsentError("The usage data notice could not be saved."))
                }
            }
        })
    }

    fn reserve_consent(&self) -> u64 {
        let mut st = self.inner.lock();
        st.action_epoch += 1;
        st.held = None;
        st.pending_consent_changes += 1;
        let ticket = st.next_ticket;
        st.next_ticket += 1;
        ticket
    }

    fn enqueue_consent(
        &self,
        work: impl FnOnce(&Arc<Inner>) -> Result<AnalyticsStatus, ConsentError> + Send + 'static,
    ) -> Pending<Result<AnalyticsStatus, ConsentError>> {
        let ticket = self.reserve_consent();
        let (pending, setter) = Pending::new();
        let inner = Arc::clone(&self.inner);
        let thread_setter = setter.clone();
        let spawned = std::thread::Builder::new().name("aiden-analytics-consent".to_owned()).spawn(move || {
            inner.wait_turn(ticket);
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| work(&inner)));
            inner.finish_ticket(ticket);
            thread_setter.complete(result.unwrap_or(Err(ConsentError("The usage data setting could not be saved."))));
        });
        if spawned.is_err() {
            self.inner.finish_ticket(ticket);
            pending.complete_consent_error();
        }
        pending
    }

    /// `onboardingFinished`: only `completed` and `deferred` are reported; a provider that is not
    /// built in leaves as `custom`. Runs after any queued consent change (the TS queue).
    pub fn onboarding_finished(&self, outcome: &str, provider_id: Option<&str>) {
        let outcome = match outcome {
            "completed" => OnboardingOutcome::Completed,
            "deferred" => OnboardingOutcome::Deferred,
            _ => return,
        };
        self.onboarding_finished_async(outcome, provider_id.map(str::to_owned)).wait();
    }

    /// `onboardingFinished` without blocking the caller.
    pub fn onboarding_finished_async(&self, outcome: OnboardingOutcome, provider_id: Option<String>) -> Pending<()> {
        let provider = provider_id
            .map(|id| if (self.inner.options.is_builtin_provider)(&id) { id } else { crate::ids::CUSTOM.to_owned() });
        let ticket = {
            let mut st = self.inner.lock();
            let ticket = st.next_ticket;
            st.next_ticket += 1;
            ticket
        };
        let (pending, setter) = Pending::new();
        let inner = Arc::clone(&self.inner);
        let thread_setter = setter.clone();
        let spawned = std::thread::Builder::new().name("aiden-analytics-onboarding".to_owned()).spawn(move || {
            inner.wait_turn(ticket);
            {
                let mut st = inner.lock();
                st.serving_ticket = ticket + 1;
                inner.state_changed.notify_all();
                if let Some(core) = &st.core {
                    core.track(&Event::OnboardingFinished { outcome, provider_id: provider });
                }
            }
            thread_setter.complete(());
        });
        if spawned.is_err() {
            let mut st = self.inner.lock();
            st.serving_ticket = ticket + 1;
            self.inner.state_changed.notify_all();
            setter.complete(());
        }
        pending
    }

    /// `track` for a feature event: held while start runs (up to [`MAX_HELD_EVENTS`]), sent only
    /// while sending is allowed.
    pub fn track(&self, event: Event) {
        let mut st = self.inner.lock();
        self.track_locked(&mut st, event);
    }

    fn track_locked(&self, st: &mut State, event: Event) {
        hold_or_track(st, HeldAction::Event(event));
    }

    /// `track` for a shared-seam report of any registry event (the reporter receives a name and
    /// properties, not a typed [`Event`]).
    pub fn track_raw(&self, event: &str, props: Option<&Object>) {
        let mut st = self.inner.lock();
        hold_or_track(&mut st, HeldAction::Raw(event.to_owned(), props.cloned()));
    }

    /// `actionReporter`: an action in flight keeps the consent it began under.
    pub fn action_reporter(&self) -> ActionReporter {
        let st = self.inner.lock();
        ActionReporter {
            inner: Arc::downgrade(&self.inner),
            epoch: st.action_epoch,
            generation: st.generation,
            eligible: !st.shutdown_requested
                && st.pending_consent_changes == 0
                && (st.core.is_some() || st.held.is_some()),
        }
    }

    /// Whether a transport is live (the renderer's error-detail switch).
    pub fn sends_error_details(&self) -> bool {
        self.inner.wait_startup(STARTUP_STATUS_TIMEOUT);
        self.inner.lock().core.is_some()
    }

    /// The hourly daily-activity check (called by the scheduler).
    pub fn check_active_day(&self) {
        check_active_day(&self.inner);
    }

    /// `shutdown`: flush what is queued within `timeout`, then stop.
    pub fn shutdown(&self, timeout: Option<Duration>) {
        self.shutdown_async(timeout).wait();
    }

    /// `shutdown` without blocking the caller (the TS promise).
    pub fn shutdown_async(&self, timeout: Option<Duration>) -> Pending<()> {
        let timeout = timeout.unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT);
        {
            let mut st = self.inner.lock();
            st.shutdown_requested = true;
            st.action_epoch += 1;
        }
        let inner = Arc::clone(&self.inner);
        let (pending, setter) = Pending::new();
        let thread_setter = setter.clone();
        let spawned = std::thread::Builder::new().name("aiden-analytics-shutdown".to_owned()).spawn(move || {
            // A queued opt-in can create a fresh transport and activity timer. Finish the accepted
            // consent changes before shutting down either one.
            inner.wait_consent_idle(timeout + Duration::from_millis(250));
            // A startup still running gets a short share of the budget, so what it held reaches
            // this flush. Past that it is cancelled.
            inner.wait_startup(timeout / 3);
            inner.cancel_startup();
            let (timer, transport) = {
                let mut st = inner.lock();
                (std::mem::take(&mut st.timer), st.transport.take())
            };
            if timer {
                inner.options.scheduler.stop();
            }
            if let Some(transport) = transport {
                transport.shutdown(timeout);
            }
            inner.wait_crash_sends(timeout);
            inner.cancel_startup();
            thread_setter.complete(());
        });
        if spawned.is_err() {
            self.inner.log("Analytics could not shut down.");
            setter.complete(());
        }
        pending
    }

    /// `markCleanExit`: the next launch is not a crash.
    pub fn mark_clean_exit(&self) {
        let timer = std::mem::take(&mut self.inner.lock().timer);
        if timer {
            self.inner.options.scheduler.stop();
        }
        end_run(&self.inner.options.run_directory);
    }

    /// `handleDiagnosticEvent`: crashes and uncaught errors become reports, everything else is
    /// ignored. Runs on the crash path, so it never panics into the caller.
    pub fn handle_diagnostic_event(&self, event: &CrashDiagnosticEvent, detail: Option<&CrashDiagnosticDetail>) {
        let signal = crash_signal_for(event, detail);
        let call = AssertUnwindSafe(|| self.handle_crash_signal(signal));
        if std::panic::catch_unwind(call).is_err() {
            self.inner.log("A crash could not be reported.");
        }
    }

    fn handle_crash_signal(&self, signal: Option<CrashSignal>) {
        let Some(signal) = signal else { return };
        match signal {
            CrashSignal::Fatal { error, origin } => {
                self.report_fatal(error.as_ref(), origin);
            }
            CrashSignal::MainRejection { error } => {
                let mut ctx = ExceptionContext::new(ExceptionSource::Main, ExceptionLevel::Error);
                ctx.process_type = Some(ExceptionProcessType::Browser);
                ctx.origin = Some(ExceptionOrigin::UnhandledRejection);
                ctx.uptime_seconds = Some(self.uptime_seconds());
                self.capture_exception(error.as_ref(), &ctx);
            }
            CrashSignal::RendererError { error, origin } => {
                let mut ctx = ExceptionContext::new(ExceptionSource::Renderer, ExceptionLevel::Error);
                ctx.process_type = Some(ExceptionProcessType::Renderer);
                ctx.origin = Some(origin);
                ctx.uptime_seconds = Some(self.uptime_seconds());
                self.capture_exception(Some(&error), &ctx);
            }
            CrashSignal::ProcessGone { props } => {
                let st = self.inner.lock();
                if let Some(core) = &st.core {
                    core.track_raw("app_crashed", Some(&props));
                }
            }
            CrashSignal::OrderlyExit => {
                end_run(&self.inner.options.run_directory);
            }
        }
    }

    fn uptime_seconds(&self) -> f64 {
        if let Some(uptime) = &self.inner.options.uptime_seconds {
            return uptime();
        }
        // Without an injected process uptime, time since the service was created fills the bucket.
        let now = self.inner.options.clock.now_ms();
        (now - self.inner.launch_epoch_ms()) as f64 / 1_000.0
    }

    /// Wait for crash reports already on their way (tests and a clean shutdown).
    pub fn settle(&self) {
        self.inner.wait_crash_sends(Duration::from_secs(5));
    }

    fn capture_exception(&self, raw: Option<&RawError>, context: &ExceptionContext) {
        let st = self.inner.lock();
        if let Some(core) = &st.core {
            core.capture_exception(&error_input(raw), context);
        }
    }

    fn report_fatal(&self, raw: Option<&RawError>, origin: ExceptionOrigin) {
        let error = error_input(raw);
        let (core_present, install_id) = {
            let st = self.inner.lock();
            (st.core.is_some(), st.install_id.clone())
        };
        if !core_present || install_id.is_none() {
            self.persist_early_fatal(&error, origin);
            return;
        }
        let exception = sanitize_exception(&error, &self.inner.options.app_roots);
        let mut context = self.fatal_context(origin);
        let id = self.inner.options.ids.uuid();
        context.event_id = Some(id.clone());
        let message = {
            let st = self.inner.lock();
            st.core.as_ref().and_then(|core| core.prepare_exception(&exception, &context))
        };
        let Some(message) = message else { return };
        write_pending_crash_sync(
            &self.inner.options.run_directory,
            &exception,
            &context,
            self.inner.options.clock.now_ms(),
            &PendingCrashIdentity {
                id: Some(id.clone()),
                install_id: install_id.clone(),
                run_id: self.current_run_id(),
            },
        );
        self.send_crash(message, id);
    }

    fn persist_early_fatal(&self, error: &ErrorInput, origin: ExceptionOrigin) {
        let (early_written, generation, state) = {
            let st = self.inner.lock();
            (st.early_crash_written, st.generation, self.inner.options.read_state_sync.as_ref().and_then(|read| read()))
        };
        let _ = early_written;
        if generation != 0 {
            return;
        }
        let Some(state) = state else { return };
        let Some(install_id) = state.install_id.clone() else { return };
        if !self.inner.send_status(&state).can_send() {
            return;
        }
        {
            let mut st = self.inner.lock();
            if st.early_crash_written {
                return;
            }
            st.early_crash_written = true;
        }
        let exception = sanitize_exception(error, &self.inner.options.app_roots);
        write_pending_crash_sync(
            &self.inner.options.run_directory,
            &exception,
            &self.fatal_context(origin),
            self.inner.options.clock.now_ms(),
            &PendingCrashIdentity {
                id: Some(self.inner.options.ids.uuid()),
                install_id: Some(install_id),
                run_id: self.current_run_id(),
            },
        );
    }

    fn fatal_context(&self, origin: ExceptionOrigin) -> ExceptionContext {
        let mut context = ExceptionContext::new(ExceptionSource::Main, ExceptionLevel::Fatal);
        context.process_type = Some(ExceptionProcessType::Browser);
        context.origin = Some(origin);
        context.uptime_seconds = Some(self.uptime_seconds());
        context.app_version = Some(self.inner.options.super_properties.app_version.clone());
        context
    }

    fn current_run_id(&self) -> Option<String> {
        self.inner.lock().run.as_ref().and_then(|run| run.run_id.clone())
    }

    fn send_crash(&self, message: AnalyticsMessage, record_id: String) {
        let Some(transport) = self.inner.lock().transport.clone() else { return };
        // The decision happens now (like the synchronous call that returns the TS promise); the
        // wait happens on the worker.
        let completion = transport.capture_now_begin(message);
        let inner = Arc::clone(&self.inner);
        let guard = inner.crash_send_started();
        let spawned = std::thread::Builder::new().name("aiden-analytics-crash".to_owned()).spawn(move || {
            let _guard = guard;
            let sent = std::panic::catch_unwind(std::panic::AssertUnwindSafe(completion)).unwrap_or(false);
            if sent {
                crate::crash::acknowledge_pending_crash(&inner.options.run_directory, &record_id);
            }
        });
        if spawned.is_err() {
            self.inner.log("A crash report could not be sent.");
        }
    }
}

impl Pending<Result<AnalyticsStatus, ConsentError>> {
    fn complete_consent_error(&self) {
        self.set(Err(ConsentError("The usage data setting could not be saved.")));
    }
}

/// Hold an action while `start` runs, or send it through the live core.
fn hold_or_track(st: &mut State, action: HeldAction) {
    if st.shutdown_requested || st.pending_consent_changes != 0 {
        return;
    }
    if let Some(held) = st.held.as_mut()
        && held.len() < MAX_HELD_EVENTS
    {
        held.push(action);
        return;
    }
    if let Some(core) = &st.core {
        match action {
            HeldAction::Event(event) => {
                core.track(&event);
            }
            HeldAction::Raw(event, props) => {
                core.track_raw(&event, props.as_ref());
            }
        }
    }
}

/// An action in flight keeps the consent it began under (the TS action reporter).
#[derive(Clone)]
pub struct ActionReporter {
    inner: Weak<Inner>,
    epoch: u64,
    generation: u64,
    eligible: bool,
}

impl ActionReporter {
    /// Report one feature event if this action still holds the consent it began under.
    pub fn report(&self, event: Event) {
        let Some(inner) = self.inner.upgrade() else { return };
        if !self.eligible {
            return;
        }
        let mut st = inner.lock();
        if st.shutdown_requested || st.pending_consent_changes != 0 {
            return;
        }
        if st.action_epoch != self.epoch || st.generation != self.generation {
            return;
        }
        let service = AnalyticsService { inner: Arc::clone(&inner) };
        service.track_locked(&mut st, event);
    }

    /// A shared-seam report under the consent this action began with.
    pub fn report_raw(&self, event: &str, props: Option<&Object>) {
        let Some(inner) = self.inner.upgrade() else { return };
        if !self.eligible {
            return;
        }
        let mut st = inner.lock();
        if st.shutdown_requested || st.pending_consent_changes != 0 {
            return;
        }
        if st.action_epoch != self.epoch || st.generation != self.generation {
            return;
        }
        hold_or_track(&mut st, HeldAction::Raw(event.to_owned(), props.cloned()));
    }
}

/// A crash waiting to be sent. Returns whether it explains the previous run's unclean exit.
fn replay_pending_crash(
    inner: &Arc<Inner>,
    core: &AnalyticsCore,
    transport: &Arc<dyn ServiceTransport>,
    install_id: &str,
    previous_run_id: Option<&str>,
) -> bool {
    let Some(pending) = read_pending_crash(&inner.options.run_directory) else { return false };
    if pending.install_id.as_deref() != Some(install_id) {
        delete_pending_crash(&inner.options.run_directory);
        return false;
    }
    let mut context = pending.context.clone();
    context.origin = Some(ExceptionOrigin::PendingCrash);
    context.event_id = Some(pending.id.clone());
    context.occurred_at = Some(pending.captured_at.clone());
    if let Some(message) = core.prepare_exception(&pending.exception, &context) {
        let completion = transport.capture_now_begin(message);
        let inner = Arc::clone(inner);
        let record_id = pending.id.clone();
        let guard = inner.crash_send_started();
        let _spawned = std::thread::Builder::new().name("aiden-analytics-replay".to_owned()).spawn(move || {
            let _guard = guard;
            if completion() {
                crate::crash::acknowledge_pending_crash(&inner.options.run_directory, &record_id);
            }
        });
    }
    pending.run_id.is_some() && pending.run_id.as_deref() == previous_run_id
}

/// Whether the hourly check was running and whether anything was sent. The caller stops the
/// check once the lock is free: the check takes this lock, and stopping it waits for it.
fn stop_locked(st: &mut State) -> (bool, bool) {
    st.generation += 1;
    let timer = std::mem::take(&mut st.timer);
    st.active_day = None;
    st.unclean_exit_owed = false;
    // A consent change cancels any activation still in flight (TS `stop()` clears `activation`).
    st.activating = None;
    if let Some(transport) = st.transport.take() {
        transport.revoke_queue();
    }
    st.install_id = None;
    (timer, st.core.take().is_some())
}

fn turn_off(
    inner: &Arc<Inner>,
    notice_answered: bool,
    is_current: Option<&dyn Fn() -> bool>,
) -> Result<(), StoreError> {
    let (stopping, final_message, (timer, was_sending)) = {
        let mut st = inner.lock();
        let stopping = st.transport.clone();
        let final_message = st.core.as_ref().and_then(|core| core.prepare("analytics_disabled", Some(&Object::new())));
        (stopping, final_message, stop_locked(&mut st))
    };
    if timer {
        inner.options.scheduler.stop();
    }
    if was_sending {
        inner.sending_changed(false);
    }
    let version = inner.options.super_properties.app_version.clone();
    let now = inner.options.clock.now_ms();
    let result = inner.options.store.update(
        &mut |current| {
            let off = AnalyticsState {
                last_active_day: None,
                last_version: Some(version.clone()),
                ..disable_analytics(current)
            };
            if notice_answered { mark_notice_shown(off, now) } else { off }
        },
        is_current,
    );
    if result.is_ok() {
        {
            let mut st = inner.lock();
            st.pending_update = None;
        }
        delete_pending_crash(&inner.options.run_directory);
        if let (Some(transport), Some(message)) = (stopping.as_ref(), final_message) {
            transport.capture_opt_out(message);
        }
    } else if is_current.is_some_and(|current| !current()) {
        // Publication lost its owner: resume only under the still-saved consent.
        activate_if_allowed(inner);
    }
    if let Some(transport) = stopping {
        transport.discard();
    }
    result.map(|_| ())
}

fn check_active_day(inner: &Arc<Inner>) {
    let (has_core, today) = {
        let st = inner.lock();
        if st.core.is_none() {
            return;
        }
        (true, inner.today())
    };
    if !has_core {
        return;
    }
    {
        let mut st = inner.lock();
        if st.core.is_none() || st.active_day.as_deref() == Some(today.as_str()) {
            return;
        }
        st.active_day = Some(today.clone());
    }
    let state = match inner.options.store.read() {
        Ok(state) => state,
        Err(_) => {
            inner.log("Daily activity could not be recorded.");
            let mut st = inner.lock();
            if st.active_day.as_deref() == Some(today.as_str()) {
                st.active_day = None;
            }
            return;
        }
    };
    if state.last_active_day.as_deref() == Some(today.as_str()) {
        return;
    }
    let sent = {
        let st = inner.lock();
        st.core.as_ref().is_some_and(|core| core.track(&Event::AppActive))
    };
    if !sent {
        let mut st = inner.lock();
        if st.active_day.as_deref() == Some(today.as_str()) {
            st.active_day = None;
        }
        return;
    }
    let day = today.clone();
    if inner.options.store.update(&mut |s| AnalyticsState { last_active_day: Some(day.clone()), ..s }, None).is_err() {
        inner.log("Daily activity could not be recorded.");
    }
}

fn activate_if_allowed(inner: &Arc<Inner>) -> bool {
    let (generation, token) = {
        let mut st = inner.lock();
        if st.core.is_some() || st.activating.is_some() {
            return false;
        }
        st.activation_counter += 1;
        let token = st.activation_counter;
        st.activating = Some(token);
        (st.generation, token)
    };
    let outcome = activate_inner(inner, generation);
    {
        let mut st = inner.lock();
        if st.activating == Some(token) {
            st.activating = None;
        }
        inner.state_changed.notify_all();
    }
    outcome
}

fn activate_inner(inner: &Arc<Inner>, generation: u64) -> bool {
    let state = match inner.options.store.read() {
        Ok(state) => state,
        Err(_) => {
            inner.log("Analytics could not start.");
            return false;
        }
    };
    if !inner.send_status(&state).can_send() {
        return false;
    }
    {
        let st = inner.lock();
        if st.core.is_some() || st.generation != generation {
            return false;
        }
    }
    let ids = Arc::clone(&inner.options.ids);
    let mut invalid = false;
    let with_id = inner
        .options
        .store
        .update(
            &mut |s| match ensure_install_id(s.clone(), ids.as_ref()) {
                Ok(next) => next,
                Err(_) => {
                    invalid = true;
                    s
                }
            },
            None,
        )
        .map_err(|e| e.0);
    let with_id = match with_id {
        Ok(state) if !invalid => state,
        _ => {
            inner.log("Analytics could not start.");
            return false;
        }
    };
    let (Some(install_id), Some(factory)) = (with_id.install_id.clone(), inner.options.create_transport.as_ref())
    else {
        return false;
    };
    let created = match factory() {
        Ok(created) => created,
        Err(_) => {
            inner.log("Analytics could not start.");
            return false;
        }
    };
    {
        let st = inner.lock();
        if st.generation != generation {
            drop(st);
            created.discard();
            return false;
        }
    }
    let core = AnalyticsCore::new(CoreOptions {
        transport: Box::new(Adapter(Arc::clone(&created))),
        distinct_id: {
            let distinct = install_id.clone();
            Box::new(move || Some(distinct.clone()))
        },
        super_properties: inner.options.super_properties.clone(),
        app_roots: inner.options.app_roots.clone(),
        limits: None,
        on_internal_error: None,
    });
    {
        let mut st = inner.lock();
        if st.generation != generation {
            drop(st);
            created.discard();
            return false;
        }
        if !st.opened_sent {
            st.opened_sent = true;
            let launch_kind = match st.launch_kind {
                LaunchKindState::Cold => crate::event::LaunchKind::Cold,
                LaunchKindState::AfterUpdate => crate::event::LaunchKind::AfterUpdate,
                LaunchKindState::AfterCrash => crate::event::LaunchKind::AfterCrash,
            };
            core.track(&Event::AppOpened { launch_kind });
        }
        st.transport = Some(Arc::clone(&created));
        st.install_id = Some(install_id.clone());
        st.core = Some(core);
    }
    let explained = {
        let (transport, previous_run_id) = {
            let st = inner.lock();
            (st.transport.clone(), st.run.as_ref().and_then(|run| run.previous_run_id.clone()))
        };
        match transport {
            Some(transport) => {
                let st = inner.lock();
                match st.core.as_ref() {
                    Some(core) => {
                        replay_pending_crash(inner, core, &transport, &install_id, previous_run_id.as_deref())
                    }
                    None => false,
                }
            }
            None => false,
        }
    };
    let unclean = {
        let mut st = inner.lock();
        let owed = st.unclean_exit_owed;
        st.unclean_exit_owed = false;
        owed
    };
    if unclean && !explained {
        let sent = {
            let st = inner.lock();
            st.core
                .as_ref()
                .is_some_and(|core| core.track(&Event::AppCrashed { kind: crate::event::CrashKind::UncleanExit }))
        };
        if sent {
            created.flush();
        }
    }
    inner.sending_changed(true);
    let pending_update = {
        let mut st = inner.lock();
        st.pending_update.take()
    };
    if let Some((from_version, to_version)) = pending_update {
        let sent = {
            let st = inner.lock();
            st.core
                .as_ref()
                .is_some_and(|core| core.track(&Event::AppUpdated { from_version, to_version: to_version.clone() }))
        };
        if sent {
            let _ignored = inner
                .options
                .store
                .update(&mut |s| AnalyticsState { last_version: Some(to_version.clone()), ..s }, None);
        }
    }
    check_active_day(inner);
    let weak = Arc::downgrade(inner);
    inner.options.scheduler.start(
        Box::new(move || {
            if let Some(inner) = weak.upgrade() {
                check_active_day(&inner);
            }
        }),
        ACTIVE_CHECK_INTERVAL_MS,
    );
    {
        let mut st = inner.lock();
        st.timer = true;
    }
    true
}

impl Inner {
    fn launch_epoch_ms(&self) -> i64 {
        self.launch_epoch_ms
    }

    fn startup_body(&self, previous_run_unclean: bool) -> Result<(), ()> {
        let version = self.options.super_properties.app_version.clone();
        let state = self.options.store.read().map_err(|_| ())?;
        let updated = state.last_version.as_ref().is_some_and(|last| *last != version);
        let send_status = self.send_status(&state);
        let waiting_for_notice = send_status == SendStatus::Blocked(BlockReason::NoticePending);
        {
            let mut st = self.lock();
            if updated && let Some(last) = &state.last_version {
                st.pending_update = Some((last.clone(), version.clone()));
            }
            if !send_status.can_send() {
                st.held = None;
            }
            st.launch_kind = if previous_run_unclean && send_status.can_send() {
                LaunchKindState::AfterCrash
            } else if updated {
                LaunchKindState::AfterUpdate
            } else {
                LaunchKindState::Cold
            };
            st.unclean_exit_owed = send_status.can_send() && previous_run_unclean;
        }
        if !send_status.can_send() {
            delete_pending_crash(&self.options.run_directory);
        }
        if state.last_version.as_deref() != Some(version.as_str()) && !(updated && waiting_for_notice) {
            self.options
                .store
                .update(&mut |s| AnalyticsState { last_version: Some(version.clone()), ..s }, None)
                .map_err(|_| ())?;
        }
        Ok(())
    }
}

/// One startup: the run marker, the launch label, activation, then whatever was held.
fn run_startup(inner: &Arc<Inner>) {
    let previous = {
        let mut st = inner.lock();
        inner.start_run(&mut st)
    };
    if inner.startup_body(previous.previous_run_unclean).is_err() {
        inner.log("Analytics could not start.");
    }
    activate_if_allowed(inner);
    let held = {
        let mut st = inner.lock();
        st.held.take()
    };
    if let Some(held) = held {
        let st = inner.lock();
        if let Some(core) = &st.core {
            for action in &held {
                match action {
                    HeldAction::Event(event) => {
                        core.track(event);
                    }
                    HeldAction::Raw(event, props) => {
                        core.track_raw(event, props.as_ref());
                    }
                }
            }
        }
    }
    let mut st = inner.lock();
    st.startup_complete = true;
    inner.state_changed.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempfile_dir() -> PathBuf {
        let root = aiden_testkit::TempRoot::new();
        let dir = root.path().join("run");
        std::mem::forget(root);
        dir
    }

    #[test]
    fn the_run_marker_survives_an_unclean_exit_only() {
        let dir = tempfile_dir();
        assert!(!begin_run(&dir, "00000000-0000-4000-8000-000000000001").previous_run_unclean);
        assert!(begin_run(&dir, "00000000-0000-4000-8000-000000000002").previous_run_unclean);
        end_run(&dir);
        assert!(!begin_run(&dir, "00000000-0000-4000-8000-000000000003").previous_run_unclean);
        end_run(&dir);
        end_run(&dir);
        let _ignored = std::fs::remove_dir_all(&dir);
    }
}
