//! The analytics service (`analytics-service.ts`): consent, the launch kind, held actions, the
//! daily `app_active` check, opt-out and shutdown, over an injected settings store and transport
//! factory.
//!
//! Every public call is synchronous and serialized by one lock, so consent changes run one at a
//! time in the order they were asked for (the TS consent queue). A v0.1 app passes no transport
//! factory (no key: nothing is created or sent), or a [`crate::LogTransport`] factory when a
//! development build sets `AIDEN_ANALYTICS_DEBUG=1`.
//!
//! Crash capture (`handleDiagnosticEvent`, exception replay) ports at v0.3; this service keeps the
//! run marker so the launch kind and `app_crashed {kind: unclean_exit}` already work, and deletes a
//! pending crash record whenever consent says it must never be sent.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, IdSource};
use aiden_json::{Object, Value};

use crate::consent::{
    AnalyticsState, BlockReason, SendStatus, analytics_send_status, disable_analytics, enable_analytics,
    ensure_install_id, env_disables_analytics, mark_notice_shown,
};
use crate::core::{AnalyticsCore, AnalyticsMessage, CoreOptions, CoreTransport, SuperProperties, TransportError};
use crate::event::{Event, OnboardingOutcome};
use crate::time::calendar_day;
use crate::transport::ServiceTransport;

/// `RUN_MARKER_FILE`: present while a launch runs; left behind by a crash.
pub const RUN_MARKER_FILE: &str = "analytics-run.marker";
/// `PENDING_CRASH_FILE`: a crash record waiting for the next launch (v0.3 writes it).
pub const PENDING_CRASH_FILE: &str = "analytics-pending-crash.json";
/// `MAX_HELD_EVENTS`: actions held while start is still running.
pub const MAX_HELD_EVENTS: usize = 100;
/// `ACTIVE_CHECK_INTERVAL_MS`: the daily-activity check runs hourly.
pub const ACTIVE_CHECK_INTERVAL_MS: u64 = 60 * 60 * 1_000;
/// `DISABLED_EVENT_TIMEOUT_MS`: how long the final `analytics_disabled` request may take.
pub const DISABLED_EVENT_TIMEOUT: Duration = Duration::from_millis(1_500);
/// The default shutdown budget.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1_500);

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
}

struct Adapter(Arc<dyn ServiceTransport>);

impl CoreTransport for Adapter {
    fn capture(&self, message: AnalyticsMessage) -> Result<(), TransportError> {
        self.0.capture(message);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchKindState {
    Cold,
    AfterUpdate,
    AfterCrash,
}

struct State {
    started: bool,
    run: Option<bool>,
    unclean_exit_owed: bool,
    launch_kind: LaunchKindState,
    pending_update: Option<(String, String)>,
    opened_sent: bool,
    transport: Option<Arc<dyn ServiceTransport>>,
    core: Option<AnalyticsCore>,
    timer: bool,
    active_day: Option<String>,
    held: Option<Vec<Event>>,
    shutdown_requested: bool,
}

struct Inner {
    options: ServiceOptions,
    has_key: bool,
    env_disabled: bool,
    state: Mutex<State>,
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

/// A consent change failed; the message is safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConsentError(pub &'static str);

/// `beginRun`: whether the previous run left its marker behind, then a fresh marker.
pub fn begin_run(run_directory: &Path, run_id: &str) -> std::io::Result<bool> {
    let marker = run_directory.join(RUN_MARKER_FILE);
    let previous_run_unclean = marker.exists();
    std::fs::create_dir_all(run_directory)?;
    write_private(&marker, run_id)?;
    Ok(previous_run_unclean)
}

#[cfg(unix)]
fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(contents.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    std::fs::write(path, contents)
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `endRun`: a clean exit removes the marker.
pub fn end_run(run_directory: &Path) -> std::io::Result<()> {
    remove_if_present(&run_directory.join(RUN_MARKER_FILE))
}

/// `deletePendingCrash`.
pub fn delete_pending_crash(run_directory: &Path) -> std::io::Result<()> {
    remove_if_present(&run_directory.join(PENDING_CRASH_FILE))
}

impl AnalyticsService {
    /// A service over `options`. Nothing is read, created or sent until [`Self::start`].
    pub fn new(options: ServiceOptions) -> Self {
        let has_key = options.create_transport.is_some();
        let env_disabled = env_disables_analytics(&options.env);
        let state = State {
            started: false,
            run: None,
            unclean_exit_owed: false,
            launch_kind: LaunchKindState::Cold,
            pending_update: None,
            opened_sent: false,
            transport: None,
            core: None,
            timer: false,
            active_day: None,
            held: Some(Vec::new()),
            shutdown_requested: false,
        };
        Self { inner: Arc::new(Inner { options, has_key, env_disabled, state: Mutex::new(state) }) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.inner.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// `beginRun`: write the run marker (idempotent).
    pub fn begin_run(&self) {
        let mut st = self.lock();
        self.inner.start_run(&mut st);
    }

    /// `start`: read consent, label the launch, activate if allowed, then release held actions.
    pub fn start(&self) {
        let mut st = self.lock();
        if st.started {
            return;
        }
        st.started = true;
        self.inner.run_startup(&mut st, Arc::downgrade(&self.inner));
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
        self.change_consent(
            is_current,
            "The analytics setting could not be saved.",
            "The usage data setting could not be saved.",
            |inner, st| {
                if enabled {
                    let now = inner.options.clock.now_ms();
                    inner.options.store.update(&mut |s| mark_notice_shown(enable_analytics(s), now), is_current)?;
                    inner.activate_if_allowed(st, Arc::downgrade(&self.inner));
                    Ok(())
                } else {
                    inner.turn_off(st, false, is_current, Arc::downgrade(&self.inner))
                }
            },
        )
    }

    /// `markNoticeShown`: `enabled: Some(false)` is the notice's Turn off.
    pub fn mark_notice_shown(
        &self,
        enabled: Option<bool>,
        is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsStatus, ConsentError> {
        self.change_consent(
            is_current,
            "The analytics notice could not be recorded.",
            "The usage data notice could not be saved.",
            |inner, st| {
                if enabled == Some(false) {
                    inner.turn_off(st, true, is_current, Arc::downgrade(&self.inner))
                } else {
                    let now = inner.options.clock.now_ms();
                    inner.options.store.update(&mut |s| mark_notice_shown(s, now), is_current)?;
                    inner.activate_if_allowed(st, Arc::downgrade(&self.inner));
                    Ok(())
                }
            },
        )
    }

    fn change_consent(
        &self,
        is_current: Option<&dyn Fn() -> bool>,
        log_message: &str,
        public_message: &'static str,
        work: impl FnOnce(&Inner, &mut State) -> Result<(), StoreError>,
    ) -> Result<AnalyticsStatus, ConsentError> {
        let mut st = self.lock();
        st.held = None;
        if is_current.is_some_and(|current| !current()) {
            return Err(ConsentError("Inactive usage data request."));
        }
        let result = work(&self.inner, &mut st);
        drop(st);
        match result {
            Ok(()) => Ok(self.status()),
            Err(_) => {
                self.inner.log(log_message);
                Err(ConsentError(public_message))
            }
        }
    }

    /// `onboardingFinished`: only `completed` and `deferred` are reported; a provider that is not
    /// built in leaves as `custom`.
    pub fn onboarding_finished(&self, outcome: &str, provider_id: Option<&str>) {
        let outcome = match outcome {
            "completed" => OnboardingOutcome::Completed,
            "deferred" => OnboardingOutcome::Deferred,
            _ => return,
        };
        let provider_id = provider_id.map(|id| {
            if (self.inner.options.is_builtin_provider)(id) { id.to_owned() } else { crate::ids::CUSTOM.to_owned() }
        });
        let st = self.lock();
        if let Some(core) = &st.core {
            core.track(&Event::OnboardingFinished { outcome, provider_id });
        }
    }

    /// `track` for a feature event: held while start runs (up to [`MAX_HELD_EVENTS`]), sent only
    /// while sending is allowed.
    pub fn track(&self, event: Event) {
        let mut st = self.lock();
        if st.shutdown_requested {
            return;
        }
        if let Some(held) = st.held.as_mut()
            && held.len() < MAX_HELD_EVENTS
        {
            held.push(event);
            return;
        }
        if let Some(core) = &st.core {
            core.track(&event);
        }
    }

    /// Whether a transport is live (the renderer's error-detail switch).
    pub fn sends_error_details(&self) -> bool {
        self.lock().core.is_some()
    }

    /// The hourly daily-activity check (called by the scheduler).
    pub fn check_active_day(&self) {
        let mut st = self.lock();
        self.inner.check_active_day(&mut st);
    }

    /// `shutdown`: flush what is queued within `timeout`, then stop.
    pub fn shutdown(&self, timeout: Option<Duration>) {
        let mut st = self.lock();
        st.shutdown_requested = true;
        st.held = None;
        if st.timer {
            self.inner.options.scheduler.stop();
            st.timer = false;
        }
        if let Some(transport) = &st.transport {
            transport.shutdown(timeout.unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT));
        }
    }

    /// `markCleanExit`: the next launch is not a crash.
    pub fn mark_clean_exit(&self) {
        let mut st = self.lock();
        if st.timer {
            self.inner.options.scheduler.stop();
            st.timer = false;
        }
        if end_run(&self.inner.options.run_directory).is_err() {
            self.inner.log("The analytics run marker could not be removed.");
        }
    }
}

impl Inner {
    fn log(&self, message: &str) {
        if let Some(log) = &self.options.log {
            let call = std::panic::AssertUnwindSafe(|| log(message));
            let _ignored = std::panic::catch_unwind(call);
        }
    }

    fn sending_changed(&self, sending: bool) {
        if let Some(notify) = &self.options.on_sending_changed {
            let call = std::panic::AssertUnwindSafe(|| notify(sending));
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

    fn start_run(&self, st: &mut State) -> bool {
        if let Some(previous) = st.run {
            return previous;
        }
        let previous = match begin_run(&self.options.run_directory, &self.options.ids.uuid()) {
            Ok(previous) => previous,
            Err(_) => {
                self.log("The analytics run marker could not be written.");
                false
            }
        };
        st.run = Some(previous);
        previous
    }

    fn today(&self) -> String {
        let now = self.options.clock.now_ms();
        let offset = self.options.local_offset_ms.as_ref().map_or(0, |f| f(now));
        calendar_day(now, offset)
    }

    fn check_active_day(&self, st: &mut State) {
        if st.core.is_none() {
            return;
        }
        let today = self.today();
        if st.active_day.as_deref() == Some(today.as_str()) {
            return;
        }
        st.active_day = Some(today.clone());
        let state = match self.options.store.read() {
            Ok(state) => state,
            Err(_) => {
                self.log("Daily activity could not be recorded.");
                st.active_day = None;
                return;
            }
        };
        if state.last_active_day.as_deref() == Some(today.as_str()) {
            return;
        }
        if !st.core.as_ref().is_some_and(|core| core.track(&Event::AppActive)) {
            st.active_day = None;
            return;
        }
        let day = today.clone();
        if self.options.store.update(&mut |s| AnalyticsState { last_active_day: Some(day.clone()), ..s }, None).is_err()
        {
            self.log("Daily activity could not be recorded.");
        }
    }

    fn activate(&self, st: &mut State, weak: Weak<Inner>) -> Result<(), String> {
        let ids = Arc::clone(&self.options.ids);
        let mut invalid = false;
        let with_id = self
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
            .map_err(|e| e.0)?;
        if invalid {
            return Err("invalid install id".to_owned());
        }
        let (Some(install_id), Some(factory)) = (with_id.install_id, self.options.create_transport.as_ref()) else {
            return Ok(());
        };
        let created = factory().map_err(|e| e.0)?;
        let core = AnalyticsCore::new(CoreOptions {
            transport: Box::new(Adapter(Arc::clone(&created))),
            distinct_id: Box::new(move || Some(install_id.clone())),
            super_properties: self.options.super_properties.clone(),
            limits: None,
            on_internal_error: None,
        });
        if !st.opened_sent {
            st.opened_sent = true;
            let launch_kind = match st.launch_kind {
                LaunchKindState::Cold => crate::event::LaunchKind::Cold,
                LaunchKindState::AfterUpdate => crate::event::LaunchKind::AfterUpdate,
                LaunchKindState::AfterCrash => crate::event::LaunchKind::AfterCrash,
            };
            core.track(&Event::AppOpened { launch_kind });
        }
        if st.unclean_exit_owed {
            st.unclean_exit_owed = false;
            if core.track(&Event::AppCrashed { kind: crate::event::CrashKind::UncleanExit }) {
                created.flush();
            }
        }
        let pending_update = st.pending_update.take();
        st.transport = Some(Arc::clone(&created));
        st.core = Some(core);
        self.sending_changed(true);
        if let Some((from_version, to_version)) = pending_update {
            let sent = st
                .core
                .as_ref()
                .is_some_and(|core| core.track(&Event::AppUpdated { from_version, to_version: to_version.clone() }));
            if sent {
                self.options
                    .store
                    .update(&mut |s| AnalyticsState { last_version: Some(to_version.clone()), ..s }, None)
                    .map_err(|e| e.0)?;
            }
        }
        self.check_active_day(st);
        let callback_weak = weak;
        self.options.scheduler.start(
            Box::new(move || {
                if let Some(inner) = callback_weak.upgrade() {
                    let service = AnalyticsService { inner };
                    service.check_active_day();
                }
            }),
            ACTIVE_CHECK_INTERVAL_MS,
        );
        st.timer = true;
        Ok(())
    }

    fn activate_if_allowed(&self, st: &mut State, weak: Weak<Inner>) {
        if st.core.is_some() || st.shutdown_requested {
            return;
        }
        let state = match self.options.store.read() {
            Ok(state) => state,
            Err(_) => {
                self.log("Analytics could not start.");
                return;
            }
        };
        if !self.send_status(&state).can_send() {
            return;
        }
        if self.activate(st, weak).is_err() {
            self.log("Analytics could not start.");
        }
    }

    fn stop(&self, st: &mut State) {
        if st.timer {
            self.options.scheduler.stop();
        }
        st.timer = false;
        st.active_day = None;
        st.unclean_exit_owed = false;
        if let Some(transport) = st.transport.take() {
            transport.revoke_queue();
        }
        let was_sending = st.core.take().is_some();
        if was_sending {
            self.sending_changed(false);
        }
    }

    fn turn_off(
        &self,
        st: &mut State,
        notice_answered: bool,
        is_current: Option<&dyn Fn() -> bool>,
        weak: Weak<Inner>,
    ) -> Result<(), StoreError> {
        let stopping = st.transport.clone();
        let final_message = st.core.as_ref().and_then(|core| core.prepare("analytics_disabled", Some(&Object::new())));
        self.stop(st);
        let version = self.options.super_properties.app_version.clone();
        let now = self.options.clock.now_ms();
        let result = self.options.store.update(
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
            st.pending_update = None;
            if delete_pending_crash(&self.options.run_directory).is_err() {
                self.log("The pending crash report could not be deleted.");
            }
            if let (Some(transport), Some(message)) = (stopping.as_ref(), final_message) {
                send_opt_out(Arc::clone(transport), message);
            }
        } else if is_current.is_some_and(|current| !current()) {
            // Publication lost its owner: resume only under the still-saved consent.
            self.activate_if_allowed(st, weak);
        }
        if let Some(transport) = stopping {
            transport.discard();
        }
        result.map(|_| ())
    }

    fn run_startup(&self, st: &mut State, weak: Weak<Inner>) {
        let previous_run_unclean = self.start_run(st);
        if let Err(()) = self.startup_body(st, previous_run_unclean, weak) {
            self.log("Analytics could not start.");
        }
        if let Some(held) = st.held.take()
            && let Some(core) = &st.core
        {
            for event in &held {
                core.track(event);
            }
        }
    }

    fn startup_body(&self, st: &mut State, previous_run_unclean: bool, weak: Weak<Inner>) -> Result<(), ()> {
        let version = self.options.super_properties.app_version.clone();
        let state = self.options.store.read().map_err(|_| ())?;
        let updated = state.last_version.as_ref().is_some_and(|last| *last != version);
        if updated && let Some(last) = &state.last_version {
            st.pending_update = Some((last.clone(), version.clone()));
        }
        let send_status = self.send_status(&state);
        if !send_status.can_send() {
            st.held = None;
        }
        let waiting_for_notice = send_status == SendStatus::Blocked(BlockReason::NoticePending);
        st.launch_kind = if previous_run_unclean && send_status.can_send() {
            LaunchKindState::AfterCrash
        } else if updated {
            LaunchKindState::AfterUpdate
        } else {
            LaunchKindState::Cold
        };
        if send_status.can_send() {
            st.unclean_exit_owed = previous_run_unclean;
        } else if delete_pending_crash(&self.options.run_directory).is_err() {
            self.log("The pending crash report could not be deleted.");
        }
        if state.last_version.as_deref() != Some(version.as_str()) && !(updated && waiting_for_notice) {
            self.options
                .store
                .update(&mut |s| AnalyticsState { last_version: Some(version.clone()), ..s }, None)
                .map_err(|_| ())?;
        }
        self.activate_if_allowed(st, weak);
        Ok(())
    }
}

/// The final `analytics_disabled` goes out on its own request, bounded by
/// [`DISABLED_EVENT_TIMEOUT`] so a slow network never holds the switch.
fn send_opt_out(transport: Arc<dyn ServiceTransport>, message: AnalyticsMessage) {
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let spawned = std::thread::Builder::new().name("aiden-analytics-opt-out".to_owned()).spawn(move || {
        transport.capture_opt_out(message);
        let _ignored = done_tx.send(());
    });
    if spawned.is_ok() {
        let _ignored = done_rx.recv_timeout(DISABLED_EVENT_TIMEOUT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_marker_survives_an_unclean_exit_only() {
        let dir = tempfile_dir();
        assert_eq!(begin_run(&dir, "run-1").ok(), Some(false));
        assert_eq!(begin_run(&dir, "run-2").ok(), Some(true));
        assert!(end_run(&dir).is_ok());
        assert_eq!(begin_run(&dir, "run-3").ok(), Some(false));
        assert!(end_run(&dir).is_ok());
        assert!(end_run(&dir).is_ok(), "a missing marker is not an error");
        let _ignored = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir() -> PathBuf {
        let root = aiden_testkit::TempRoot::new();
        let dir = root.path().join("run");
        std::mem::forget(root);
        dir
    }
}
