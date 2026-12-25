//! port-of: main/services/analytics/analytics-service.test.ts
//!
//! The service runs consent changes one at a time in request order on their own threads, with
//! `Pending` handles for the TS promises: a parked settings write, startup transport creation, a
//! final opt-out request and a delayed metadata lookup are all reproduced with gates.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_analytics::event::{MessageOrigin as EventOrigin, ProviderAuth, Thinking};
use aiden_analytics::feature_reports::{ChatMessageSent, MessageOrigin, report_chat_message_sent};
use aiden_analytics::report::{report_analytics_event, set_analytics_reporter, settled};
use aiden_analytics::service::{
    AnalyticsStateStore, IntervalScheduler, PENDING_CRASH_FILE, RUN_MARKER_FILE, ServiceOptions, StoreError,
    TransportFactory,
};
use aiden_analytics::{
    AnalyticsMessage, AnalyticsService, AnalyticsState, AnalyticsStatus, Event, ServiceTransport, SuperProperties,
};
use aiden_core::{EnvSnapshot, FakeClock};
use aiden_json::Value;
use aiden_testkit::TempRoot;

/// 2026-10-30T09:00:00Z (the TS harness clock, in UTC).
const OCT_30_0900: i64 = 1_793_350_800_000;
const OCT_30_2359: i64 = 1_793_404_740_000;
const OCT_31_0001: i64 = 1_793_404_860_000;
const OCT_31_0800: i64 = 1_793_433_600_000;
const OCT_31_0900: i64 = 1_793_437_200_000;
const SHOWN: &str = "2026-10-01T00:00:00.000Z";

fn sup() -> SuperProperties {
    SuperProperties {
        app_version: "1.40.0".into(),
        platform: "darwin".into(),
        arch: "arm64".into(),
        os_major: 26,
        surface: "desktop".into(),
        channel: "release".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FakeState {
    Open,
    Shut,
    Discarded,
}

/// A transport that keeps a batch queue, like the real client: queued messages count as sent only
/// once flushed, and discard drops them.
#[derive(Debug)]
struct Fake {
    queued: Mutex<Vec<AnalyticsMessage>>,
    sent: Mutex<Vec<AnalyticsMessage>>,
    immediate: Mutex<Vec<AnalyticsMessage>>,
    state: Mutex<FakeState>,
    opt_out_gate: Mutex<Option<Arc<Gate>>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            queued: Mutex::default(),
            sent: Mutex::default(),
            immediate: Mutex::default(),
            state: Mutex::new(FakeState::Open),
            opt_out_gate: Mutex::default(),
        }
    }
    fn blocking_opt_out(self: &Arc<Self>, gate: Arc<Gate>) {
        *self.opt_out_gate.lock().unwrap() = Some(gate);
    }
    fn queued(&self) -> Vec<AnalyticsMessage> {
        self.queued.lock().unwrap().clone()
    }
    fn sent(&self) -> Vec<AnalyticsMessage> {
        self.sent.lock().unwrap().clone()
    }
    fn immediate(&self) -> Vec<AnalyticsMessage> {
        self.immediate.lock().unwrap().clone()
    }
    fn state(&self) -> FakeState {
        *self.state.lock().unwrap()
    }
    fn drain(&self) {
        let queued: Vec<_> = self.queued.lock().unwrap().drain(..).collect();
        self.sent.lock().unwrap().extend(queued);
    }
}

impl ServiceTransport for Fake {
    fn capture(&self, message: AnalyticsMessage) {
        if self.state() == FakeState::Open {
            self.queued.lock().unwrap().push(message);
        }
    }
    fn revoke_queue(&self) {
        self.queued.lock().unwrap().clear();
    }
    fn capture_opt_out(&self, message: AnalyticsMessage) {
        let gate = self.opt_out_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.enter();
            gate.wait();
        }
        self.immediate.lock().unwrap().push(message);
    }
    fn capture_now(&self, message: AnalyticsMessage) -> bool {
        self.immediate.lock().unwrap().push(message);
        true
    }
    fn flush(&self) {
        self.drain();
    }
    fn shutdown(&self, _timeout: Duration) {
        self.drain();
        *self.state.lock().unwrap() = FakeState::Shut;
    }
    fn discard(&self) {
        self.queued.lock().unwrap().clear();
        *self.state.lock().unwrap() = FakeState::Discarded;
    }
}

type Shared = Arc<Mutex<AnalyticsState>>;

struct MemoryStore(Shared);

impl AnalyticsStateStore for MemoryStore {
    fn read(&self) -> Result<AnalyticsState, StoreError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        _is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError> {
        let next = mutate(self.0.lock().unwrap().clone());
        *self.0.lock().unwrap() = next.clone();
        Ok(next)
    }
}

type Callbacks = Arc<Mutex<Vec<Box<dyn Fn() + Send + Sync>>>>;

struct Ticks(Callbacks);

impl IntervalScheduler for Ticks {
    fn start(&self, callback: Box<dyn Fn() + Send + Sync>, _interval_ms: u64) {
        self.0.lock().unwrap().push(callback);
    }
    fn stop(&self) {
        self.0.lock().unwrap().clear();
    }
}

type FactoryOverride = Box<
    dyn Fn() -> Result<Arc<dyn aiden_analytics::ServiceTransport>, aiden_analytics::core::TransportError> + Send + Sync,
>;

#[derive(Default)]
struct Config {
    initial: Option<AnalyticsState>,
    keyless: bool,
    env: Vec<(&'static str, &'static str)>,
    store: Option<Box<dyn AnalyticsStateStore>>,
    stored: Option<Shared>,
    run_directory: Option<PathBuf>,
    is_builtin_provider: Option<fn(&str) -> bool>,
    create_transport: Option<FactoryOverride>,
    scheduler: Option<Box<dyn IntervalScheduler>>,
}

struct Harness {
    service: AnalyticsService,
    run_directory: PathBuf,
    transports: Arc<Mutex<Vec<Arc<Fake>>>>,
    stored: Shared,
    clock: Arc<FakeClock>,
    ticks: Callbacks,
    _root: TempRoot,
}

fn harness(config: Config) -> Harness {
    let root = TempRoot::new();
    let run_directory = config.run_directory.unwrap_or_else(|| root.path().join("run"));
    std::fs::create_dir_all(&run_directory).unwrap();
    let stored = config.stored.unwrap_or_else(|| Arc::new(Mutex::new(config.initial.unwrap_or_default())));
    let transports: Arc<Mutex<Vec<Arc<Fake>>>> = Arc::default();
    let created = Arc::clone(&transports);
    let create_transport: Option<TransportFactory> = if let Some(factory) = config.create_transport {
        Some(factory)
    } else if config.keyless {
        None
    } else {
        Some(Box::new(move || {
            let fake = Arc::new(Fake::new());
            created.lock().unwrap().push(Arc::clone(&fake));
            Ok(fake as Arc<dyn ServiceTransport>)
        }))
    };
    let clock = Arc::new(FakeClock::new(OCT_30_0900));
    let ticks: Callbacks = Arc::default();
    let builtin = config.is_builtin_provider.unwrap_or(|id| id == "anthropic");
    let service = AnalyticsService::new(ServiceOptions {
        store: config.store.unwrap_or_else(|| Box::new(MemoryStore(Arc::clone(&stored)))),
        env: EnvSnapshot::from_pairs(config.env),
        create_transport,
        super_properties: sup(),
        app_roots: Vec::new(),
        run_directory: run_directory.clone(),
        is_builtin_provider: Box::new(builtin),
        clock: clock.clone(),
        ids: Arc::new(aiden_testkit::ids(0)),
        local_offset_ms: None,
        scheduler: config.scheduler.unwrap_or_else(|| Box::new(Ticks(Arc::clone(&ticks)))),
        log: None,
        on_sending_changed: None,
        read_state_sync: None,
        uptime_seconds: None,
    });
    Harness { service, run_directory, transports, stored, clock, ticks, _root: root }
}

impl Harness {
    fn transports(&self) -> Vec<Arc<Fake>> {
        self.transports.lock().unwrap().clone()
    }
    fn events(&self) -> Vec<AnalyticsMessage> {
        self.transports().iter().flat_map(|fake| [fake.queued(), fake.sent(), fake.immediate()].concat()).collect()
    }
    fn names(&self) -> Vec<String> {
        self.events().into_iter().map(|message| message.event).collect()
    }
    fn count(&self, name: &str) -> usize {
        self.names().iter().filter(|event| *event == name).count()
    }
    fn stored(&self) -> AnalyticsState {
        self.stored.lock().unwrap().clone()
    }
    fn set_clock(&self, now_ms: i64) {
        self.clock.set_now_ms(now_ms);
    }
    fn tick(&self) {
        let callbacks: Vec<_> = std::mem::take(&mut *self.ticks.lock().unwrap());
        for callback in &callbacks {
            callback();
        }
        let mut ticks = self.ticks.lock().unwrap();
        if ticks.is_empty() {
            *ticks = callbacks;
        }
    }
    fn prop(&self, event: &str, key: &str) -> Option<Value> {
        self.events().into_iter().find(|m| m.event == event).and_then(|m| m.properties.get(key).cloned())
    }
}

fn shown() -> AnalyticsState {
    AnalyticsState { notice_shown_at: Some(SHOWN.into()), ..AnalyticsState::default() }
}

fn consented() -> Config {
    Config { initial: Some(shown()), ..Config::default() }
}

fn status(enabled: bool, env_disabled: bool, has_key: bool, notice_pending: bool) -> AnalyticsStatus {
    AnalyticsStatus { enabled, env_disabled, has_key, notice_pending }
}

fn s(value: &str) -> Option<Value> {
    Some(Value::from(value))
}

/// ts: nothing is created or sent before the person has seen the notice
#[test]
fn nothing_is_created_or_sent_before_the_person_has_seen_the_notice() {
    let h = harness(Config::default());
    h.service.start();
    assert!(h.transports().is_empty());
    assert_eq!(h.stored().install_id, None);
    assert_eq!(h.service.status(), status(true, false, true, true));

    h.service.mark_notice_shown(None, None).unwrap();
    assert_eq!(h.names(), ["app_opened", "app_active"]);
    let opened = &h.events()[0];
    assert_eq!(Some(opened.distinct_id.clone()), h.stored().install_id);
    assert_eq!(
        (
            opened.properties.get("launch_kind").cloned(),
            opened.properties.get("$process_person_profile").cloned(),
            opened.properties.get("channel").cloned()
        ),
        (s("cold"), Some(Value::Bool(false)), s("release"))
    );
    assert!(!h.service.status().notice_pending);
}

/// ts: a build without a key never creates a transport, even with the notice shown
#[test]
fn a_build_without_a_key_never_creates_a_transport_even_with_the_notice_shown() {
    let h = harness(Config { keyless: true, ..consented() });
    h.service.start();
    h.service.onboarding_finished("completed", Some("anthropic"));
    assert!(h.transports().is_empty());
    assert_eq!(h.stored().install_id, None);
    assert_eq!(h.service.status(), status(true, false, false, false));
}

/// ts: DO_NOT_TRACK and AIDEN_ANALYTICS=0 override an enabled setting
#[test]
fn do_not_track_and_aiden_analytics_0_override_an_enabled_setting() {
    for env in [("DO_NOT_TRACK", "1"), ("AIDEN_ANALYTICS", "0")] {
        let h = harness(Config { env: vec![env], ..consented() });
        h.service.start();
        h.service.set_enabled(true, None).unwrap();
        assert!(h.transports().is_empty(), "{env:?}");
        assert!(h.service.status().env_disabled);
    }
}

/// ts: a launch after an unclean exit or an update is labelled, and the update is reported once
#[test]
fn a_launch_after_an_unclean_exit_or_an_update_is_labelled_and_the_update_is_reported_once() {
    let crashed = harness(Config {
        initial: Some(AnalyticsState { last_version: Some("1.40.0".into()), ..shown() }),
        ..Config::default()
    });
    std::fs::write(crashed.run_directory.join(RUN_MARKER_FILE), "").unwrap();
    crashed.service.start();
    assert_eq!(crashed.prop("app_opened", "launch_kind"), s("after_crash"));

    let updated = harness(Config {
        initial: Some(AnalyticsState { last_version: Some("1.39.2".into()), ..shown() }),
        ..Config::default()
    });
    updated.service.start();
    assert_eq!(updated.prop("app_opened", "launch_kind"), s("after_update"));
    assert_eq!(
        (updated.prop("app_updated", "from_version"), updated.prop("app_updated", "to_version")),
        (s("1.39.2"), s("1.40.0"))
    );
    assert_eq!(updated.stored().last_version.as_deref(), Some("1.40.0"));

    // The next launch of the same version, after a clean quit, is an ordinary one.
    updated.service.mark_clean_exit();
    let again = harness(Config {
        stored: Some(Arc::clone(&updated.stored)),
        run_directory: Some(updated.run_directory.clone()),
        is_builtin_provider: Some(|_| false),
        ..Config::default()
    });
    again.service.start();
    let relaunch = again.transports().last().cloned().unwrap();
    let queued: Vec<_> =
        relaunch.queued().into_iter().map(|m| (m.event, m.properties.get("launch_kind").cloned())).collect();
    assert_eq!(queued, [("app_opened".to_owned(), s("cold"))]);
}

/// ts: an update the person quits on before answering the notice is still reported, and turning off forgets it
#[test]
fn an_update_the_person_quits_on_before_answering_the_notice_is_still_reported() {
    let upgrading = || AnalyticsState { last_version: Some("1.39.2".into()), ..AnalyticsState::default() };
    let first = harness(Config { initial: Some(upgrading()), ..Config::default() });
    first.service.start();
    first.service.mark_clean_exit();
    assert!(first.transports().is_empty());

    let second = harness(Config { initial: Some(first.stored()), ..Config::default() });
    second.service.start();
    second.service.mark_notice_shown(None, None).unwrap();
    assert_eq!(second.prop("app_opened", "launch_kind"), s("after_update"));
    assert_eq!(
        (second.prop("app_updated", "from_version"), second.prop("app_updated", "to_version")),
        (s("1.39.2"), s("1.40.0"))
    );
    assert_eq!(second.stored().last_version.as_deref(), Some("1.40.0"));

    // Answering the notice with Turn off leaves no update owed to a later opt-in.
    let declined = harness(Config { initial: Some(upgrading()), ..Config::default() });
    declined.service.start();
    declined.service.mark_notice_shown(Some(false), None).unwrap();
    declined.service.mark_clean_exit();
    let later = harness(Config { initial: Some(declined.stored()), ..Config::default() });
    later.service.start();
    later.service.set_enabled(true, None).unwrap();
    assert_eq!(later.names(), ["app_opened", "app_active"]);
    assert_eq!(later.events()[0].properties.get("launch_kind").cloned(), s("cold"));
}

/// ts: app_active goes out once per local calendar day, across hourly checks and restarts
#[test]
fn app_active_goes_out_once_per_local_calendar_day_across_hourly_checks_and_restarts() {
    let h = harness(consented());
    h.service.start();
    h.tick();
    h.set_clock(OCT_30_2359);
    h.tick();
    assert_eq!(h.count("app_active"), 1);
    assert_eq!(h.stored().last_active_day.as_deref(), Some("2026-10-30"));

    h.set_clock(OCT_31_0001);
    h.tick();
    assert_eq!(h.count("app_active"), 2);

    let restarted = harness(Config { initial: Some(h.stored()), ..Config::default() });
    restarted.set_clock(OCT_31_0800);
    restarted.service.start();
    assert_eq!(restarted.names(), ["app_opened"]);
}

/// ts: a settings read that fails at the daily check is retried on the next check
#[test]
fn a_settings_read_that_fails_at_the_daily_check_is_retried_on_the_next_check() {
    struct Flaky {
        stored: Shared,
        fail_reads: Arc<Mutex<bool>>,
    }
    impl AnalyticsStateStore for Flaky {
        fn read(&self) -> Result<AnalyticsState, StoreError> {
            if *self.fail_reads.lock().unwrap() {
                return Err(StoreError("disk busy".into()));
            }
            Ok(self.stored.lock().unwrap().clone())
        }
        fn update(
            &self,
            mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
            _is_current: Option<&dyn Fn() -> bool>,
        ) -> Result<AnalyticsState, StoreError> {
            let next = mutate(self.stored.lock().unwrap().clone());
            *self.stored.lock().unwrap() = next.clone();
            Ok(next)
        }
    }
    let stored: Shared = Arc::new(Mutex::new(shown()));
    let fail_reads = Arc::new(Mutex::new(false));
    let h = harness(Config {
        store: Some(Box::new(Flaky { stored: Arc::clone(&stored), fail_reads: Arc::clone(&fail_reads) })),
        stored: Some(Arc::clone(&stored)),
        ..Config::default()
    });
    h.service.start();
    h.set_clock(OCT_31_0800);

    *fail_reads.lock().unwrap() = true;
    h.tick();
    assert_eq!(h.count("app_active"), 1);

    *fail_reads.lock().unwrap() = false;
    h.tick();
    assert_eq!(h.count("app_active"), 2);
    assert_eq!(stored.lock().unwrap().last_active_day.as_deref(), Some("2026-10-31"));
}

/// ts: turning off says so once, drops the queue, and forgets the install id and pending crash
#[test]
fn turning_off_says_so_once_drops_the_queue_and_forgets_the_install_id_and_pending_crash() {
    let h = harness(consented());
    h.service.start();
    let first_id = h.stored().install_id;
    std::fs::write(h.run_directory.join(PENDING_CRASH_FILE), "{}").unwrap();
    let fake = h.transports()[0].clone();

    let result = h.service.set_enabled(false, None).unwrap();

    let immediate: Vec<_> = fake.immediate().into_iter().map(|m| (m.event, Some(m.distinct_id))).collect();
    assert_eq!(immediate, [("analytics_disabled".to_owned(), first_id.clone())]);
    assert!(fake.sent().is_empty(), "queued events were sent instead of dropped");
    assert_eq!(fake.state(), FakeState::Discarded);
    assert_eq!(
        h.stored(),
        AnalyticsState {
            enabled: false,
            install_id: None,
            notice_shown_at: Some(SHOWN.into()),
            last_active_day: None,
            last_version: Some("1.40.0".into()),
        }
    );
    assert!(!h.run_directory.join(PENDING_CRASH_FILE).exists());
    assert!(!result.enabled);

    h.tick();
    h.service.onboarding_finished("completed", Some("anthropic"));
    assert_eq!(h.transports().len(), 1, "a stopped service started sending again");

    h.service.set_enabled(true, None).unwrap();
    let second = h.transports()[1].clone();
    assert_ne!(h.stored().install_id, first_id);
    let queued = second.queued();
    assert_eq!(queued.iter().map(|m| m.event.as_str()).collect::<Vec<_>>(), ["app_active"]);
    assert_eq!(Some(queued[0].distinct_id.clone()), h.stored().install_id);
}

/// ts: quit drains queued consent changes and shuts down the re-enabled transport
#[test]
fn quit_drains_queued_consent_changes_and_shuts_down_the_re_enabled_transport() {
    let h = harness(consented());
    h.service.start();
    let original_id = h.stored().install_id.unwrap();

    // Issued together in TS; the consent queue runs them in this order.
    h.service.set_enabled(false, None).unwrap();
    h.service.set_enabled(true, None).unwrap();
    h.service.shutdown(None);

    let new_id = h.stored().install_id.unwrap();
    assert_ne!(new_id, original_id);
    assert_eq!(h.transports().iter().map(|t| t.state()).collect::<Vec<_>>(), [FakeState::Discarded, FakeState::Shut]);
    let immediate: Vec<_> =
        h.transports().iter().flat_map(|t| t.immediate()).map(|m| (m.event, m.distinct_id)).collect();
    assert_eq!(immediate, [("analytics_disabled".to_owned(), original_id)]);
    assert!(h.transports()[0].sent().is_empty());
    let sent: Vec<_> = h.transports()[1].sent().into_iter().map(|m| (m.event, m.distinct_id)).collect();
    assert_eq!(sent, [("app_active".to_owned(), new_id)]);

    // No hourly callback records another day once shutdown has finished.
    let last_active_day = h.stored().last_active_day;
    h.set_clock(OCT_31_0900);
    h.tick();
    assert_eq!(h.stored().last_active_day, last_active_day);
}

/// ts: switching usage data back on in Settings while the notice waits answers it and starts sending
#[test]
fn switching_usage_data_back_on_in_settings_while_the_notice_waits_answers_it() {
    let h = harness(Config::default());
    h.service.start();
    h.service.set_enabled(false, None).unwrap();
    assert!(h.transports().is_empty());

    let result = h.service.set_enabled(true, None).unwrap();
    assert_eq!(result, status(true, false, true, false));
    assert_eq!(h.names(), ["app_opened", "app_active"]);
}

/// ts: the notice's Turn off records the notice as seen and sends nothing
#[test]
fn the_notices_turn_off_records_the_notice_as_seen_and_sends_nothing() {
    let h = harness(Config::default());
    h.service.start();
    let result = h.service.mark_notice_shown(Some(false), None).unwrap();
    assert!(h.transports().is_empty());
    assert_eq!(result, status(false, false, true, false));
    assert!(h.stored().notice_shown_at.is_some());
}

/// ts: finishing onboarding starts sending and reports a custom provider without its id
#[test]
fn finishing_onboarding_starts_sending_and_reports_a_custom_provider_without_its_id() {
    let h = harness(Config::default());
    h.service.start();

    h.service.onboarding_finished("incomplete", None);
    assert!(h.transports().is_empty());

    h.service.onboarding_finished("deferred", None);
    assert!(h.transports().is_empty(), "completion alone cannot acknowledge an unread row");
    assert_eq!(h.stored().notice_shown_at, None);
    h.service.mark_notice_shown(None, None).unwrap();
    h.service.onboarding_finished("completed", Some("my-company-gateway"));
    assert_eq!(
        (h.prop("onboarding_finished", "outcome"), h.prop("onboarding_finished", "provider_id")),
        (s("completed"), s("custom"))
    );
    assert!(!format!("{:?}", h.events()).contains("my-company-gateway"));
}

/// ts: onboarding finished with the switch turned off sends nothing
#[test]
fn onboarding_finished_with_the_switch_turned_off_sends_nothing() {
    let h = harness(Config::default());
    h.service.start();
    h.service.set_enabled(false, None).unwrap();
    h.service.onboarding_finished("deferred", None);
    assert!(h.transports().is_empty());
    assert!(!h.service.status().notice_pending);
}

/// ts: a failing settings store never throws out of start, onboarding or status
#[test]
fn a_failing_settings_store_never_throws_out_of_start_onboarding_or_status() {
    struct Broken;
    impl AnalyticsStateStore for Broken {
        fn read(&self) -> Result<AnalyticsState, StoreError> {
            Err(StoreError("disk gone".into()))
        }
        fn update(
            &self,
            _mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
            _is_current: Option<&dyn Fn() -> bool>,
        ) -> Result<AnalyticsState, StoreError> {
            Err(StoreError("disk gone".into()))
        }
    }
    let h = harness(Config { store: Some(Box::new(Broken)), ..Config::default() });
    h.service.start();
    h.service.onboarding_finished("completed", Some("anthropic"));
    assert!(!h.service.status().enabled);
    let error = h.service.set_enabled(false, None).unwrap_err();
    assert!(error.to_string().contains("could not be saved"));
    assert!(h.transports().is_empty());
}

/// ts: quitting flushes what is queued and a clean exit clears the run marker
#[test]
fn quitting_flushes_what_is_queued_and_a_clean_exit_clears_the_run_marker() {
    let h = harness(consented());
    h.service.start();
    h.service.shutdown(None);
    h.service.mark_clean_exit();
    let sent: Vec<_> = h.transports()[0].sent().into_iter().map(|m| m.event).collect();
    assert_eq!(sent, ["app_opened", "app_active"]);
    assert!(!marker(&h.run_directory).exists());
}

fn marker(run_directory: &Path) -> PathBuf {
    run_directory.join(RUN_MARKER_FILE)
}

/// ts: an action while start is still reading settings is sent once sending is allowed
#[test]
fn an_action_while_start_is_still_reading_settings_is_sent_once_sending_is_allowed() {
    let h = harness(consented());
    h.service.track(Event::TerminalOpened);
    assert!(h.names().is_empty());
    h.service.start();
    assert_eq!(h.names(), ["app_opened", "app_active", "terminal_opened"]);
}

/// ts: an action held during start is dropped when sending isn't allowed, even after a later yes
#[test]
fn an_action_held_during_start_is_dropped_when_sending_isnt_allowed() {
    let h = harness(Config::default());
    h.service.track(Event::TerminalOpened);
    h.service.start();
    h.service.mark_notice_shown(None, None).unwrap();
    assert_eq!(h.names(), ["app_opened", "app_active"]);
}

/// ts: turning usage data off during start drops what was held
#[test]
fn turning_usage_data_off_during_start_drops_what_was_held() {
    let h = harness(consented());
    h.service.track(Event::TerminalOpened);
    h.service.set_enabled(false, None).unwrap();
    h.service.start();
    assert_eq!(h.count("terminal_opened"), 0);
}

/// ts: a burst before start is held only up to its limit
#[test]
fn a_burst_before_start_is_held_only_up_to_its_limit() {
    let h = harness(consented());
    for _ in 0..500 {
        h.service.track(Event::TerminalOpened);
    }
    h.service.start();
    assert_eq!(h.count("terminal_opened"), 100);
}

/// ts: a feature event reaches the transport only while sending is allowed
#[test]
fn a_feature_event_reaches_the_transport_only_while_sending_is_allowed() {
    let h = harness(Config::default());
    h.service.start();
    h.service.track(Event::TerminalOpened);
    assert!(h.names().is_empty(), "nothing is sent before the notice has been shown");

    h.service.mark_notice_shown(None, None).unwrap();
    h.service.track(Event::TerminalOpened);
    h.service.track(Event::ProviderConnected { provider_id: "anthropic".into(), auth: ProviderAuth::Key });
    assert_eq!(h.names(), ["app_opened", "app_active", "terminal_opened", "provider_connected"]);
    assert!(h.events().iter().all(|m| m.properties.get("$process_person_profile") == Some(&Value::Bool(false))));
}

/// A one-shot barrier a blocking store or transport parks on.
#[derive(Debug, Default)]
struct Gate {
    open: Mutex<bool>,
    opened: std::sync::Condvar,
    entered: Mutex<bool>,
    entered_changed: std::sync::Condvar,
}

impl Gate {
    fn close() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
    fn enter(&self) {
        *self.entered.lock().unwrap() = true;
        self.entered_changed.notify_all();
    }
    fn wait_entered(&self) {
        let mut entered = self.entered.lock().unwrap();
        while !*entered {
            entered = self.entered_changed.wait(entered).unwrap();
        }
    }
}

/// A store whose next `update` parks until a gate opens (and says it entered).
struct GatedStore {
    stored: Shared,
    gate: Arc<Gate>,
    hold_update: Arc<Mutex<bool>>,
    hold_read: Arc<Mutex<bool>>,
}

fn gated_store(stored: &Shared, gate: &Arc<Gate>) -> (GatedStore, Arc<Mutex<bool>>, Arc<Mutex<bool>>) {
    let hold_update = Arc::new(Mutex::new(false));
    let hold_read = Arc::new(Mutex::new(false));
    (
        GatedStore {
            stored: Arc::clone(stored),
            gate: Arc::clone(gate),
            hold_update: Arc::clone(&hold_update),
            hold_read: Arc::clone(&hold_read),
        },
        hold_update,
        hold_read,
    )
}

impl AnalyticsStateStore for GatedStore {
    fn read(&self) -> Result<AnalyticsState, StoreError> {
        let hold = {
            let mut hold_read = self.hold_read.lock().unwrap();
            if *hold_read {
                *hold_read = false;
                true
            } else {
                false
            }
        };
        if hold {
            self.gate.enter();
            self.gate.wait();
        }
        Ok(self.stored.lock().unwrap().clone())
    }
    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        _is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError> {
        let hold = {
            let mut hold_update = self.hold_update.lock().unwrap();
            if *hold_update {
                *hold_update = false;
                true
            } else {
                false
            }
        };
        if hold {
            self.gate.enter();
            self.gate.wait();
        }
        let next = mutate(self.stored.lock().unwrap().clone());
        *self.stored.lock().unwrap() = next.clone();
        Ok(next)
    }
}

fn event_from(name: &str, props: Option<&aiden_json::Object>) -> Event {
    let prop = |key: &str| props.and_then(|p| p.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned();
    match name {
        "terminal_opened" => Event::TerminalOpened,
        "provider_connected" => Event::ProviderConnected { provider_id: prop("provider_id"), auth: ProviderAuth::Key },
        "chat_message_sent" => Event::ChatMessageSent {
            provider_id: prop("provider_id"),
            model_id: prop("model_id"),
            in_workspace: props.and_then(|p| p.get("in_workspace")).and_then(Value::as_bool).unwrap_or(false),
            thinking: match prop("thinking").as_str() {
                "off" => Thinking::Off,
                "minimal" => Thinking::Minimal,
                "low" => Thinking::Low,
                "medium" => Thinking::Medium,
                "high" => Thinking::High,
                "xhigh" => Thinking::Xhigh,
                "max" => Thinking::Max,
                _ => Thinking::Other,
            },
            origin: match prop("origin").as_str() {
                "phone" => EventOrigin::Phone,
                "peer" => EventOrigin::Peer,
                "bot" => EventOrigin::Bot,
                "schedule" => EventOrigin::Schedule,
                _ => EventOrigin::Desktop,
            },
            slider_stop: None,
            slider_stop_count: None,
        },
        other => panic!("unexpected event {other}"),
    }
}

/// The report seam crosses tests; the feature-report cases take it one at a time.
fn lock_seam() -> std::sync::MutexGuard<'static, ()> {
    crate::lock_seam()
}

fn bind(service: &AnalyticsService) {
    let tracked = service.clone();
    let actions = service.clone();
    set_analytics_reporter(
        Some(Arc::new(move |event: &str, props: Option<&aiden_json::Object>| tracked.track(event_from(event, props)))),
        Some(Arc::new(move || {
            let report = actions.action_reporter();
            Arc::new(move |event: &str, props: Option<&aiden_json::Object>| report.report(event_from(event, props)))
                as Arc<dyn Fn(&str, Option<&aiden_json::Object>) + Send + Sync>
        })),
    );
}

fn unbind() {
    set_analytics_reporter(None, None);
}

/// `delayedMessageReport`: a message whose workspace lookup has not finished.
fn delayed_message() -> std::sync::mpsc::Sender<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    report_chat_message_sent(ChatMessageSent {
        provider_id: "custom:private".into(),
        model: "private-model".into(),
        thinking_level: None,
        origin: MessageOrigin::Known("desktop"),
        in_workspace: Box::new(move || rx.recv().unwrap_or(false)),
        agent_slider: None,
    });
    tx
}

/// ts: switching off then back on while the opt-out is still sending leaves it on
#[test]
fn switching_off_then_back_on_while_the_opt_out_is_still_sending_leaves_it_on() {
    let gate = Gate::close();
    let created: Arc<Mutex<Vec<Arc<Fake>>>> = Arc::default();
    let made = Arc::clone(&created);
    let hold = Arc::clone(&gate);
    let h = harness(Config {
        create_transport: Some(Box::new(move || {
            let fake = Arc::new(Fake::new());
            if made.lock().unwrap().is_empty() {
                fake.blocking_opt_out(Arc::clone(&hold));
            }
            made.lock().unwrap().push(Arc::clone(&fake));
            Ok(fake as Arc<dyn aiden_analytics::ServiceTransport>)
        })),
        ..consented()
    });
    h.service.start();

    let off_service = h.service.clone();
    let turning_off = std::thread::spawn(move || off_service.set_enabled(false, None));
    gate.wait_entered();
    let on_service = h.service.clone();
    let turning_on = std::thread::spawn(move || on_service.set_enabled(true, None));
    gate.open();
    let off = turning_off.join().unwrap().unwrap();
    let on = turning_on.join().unwrap().unwrap();

    assert!(!off.enabled);
    assert!(on.enabled);
    assert!(h.stored().enabled);
    assert!(h.service.status().enabled);
    let all = created.lock().unwrap().clone();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].state(), FakeState::Discarded);
    assert_eq!(all[1].state(), FakeState::Open);
}

/// ts: switching off and back on while startup is still connecting leaves sending on
#[test]
fn switching_off_and_back_on_while_startup_is_still_connecting_leaves_sending_on() {
    let gate = Gate::close();
    let created: Arc<Mutex<Vec<Arc<Fake>>>> = Arc::default();
    let made = Arc::clone(&created);
    let hold = Arc::clone(&gate);
    let calls = Arc::new(Mutex::new(0usize));
    let count = Arc::clone(&calls);
    let h = harness(Config {
        create_transport: Some(Box::new(move || {
            let mut calls = count.lock().unwrap();
            *calls += 1;
            if *calls == 1 {
                drop(calls);
                hold.wait();
            }
            let fake = Arc::new(Fake::new());
            made.lock().unwrap().push(Arc::clone(&fake));
            Ok(fake as Arc<dyn aiden_analytics::ServiceTransport>)
        })),
        ..consented()
    });

    let starting = h.service.start_async();
    while *calls.lock().unwrap() == 0 {
        std::thread::yield_now();
    }
    h.service.set_enabled(false, None).unwrap();
    let turning_on = std::thread::spawn({
        let service = h.service.clone();
        move || service.set_enabled(true, None)
    });
    std::thread::yield_now();
    gate.open();
    starting.wait();
    turning_on.join().unwrap().unwrap();

    let all = created.lock().unwrap().clone();
    let live: Vec<_> = all.iter().filter(|fake| fake.state() == FakeState::Open).collect();
    assert_eq!(live.len(), 1, "exactly one transport is left sending");
    assert!(live[0].queued().iter().any(|message| message.event == "app_opened"));
}

/// ts: a yes that arrives during start doesn't cover what was held before it
#[test]
fn a_yes_that_arrives_during_start_doesnt_cover_what_was_held_before_it() {
    let gate = Gate::close();
    let stored: Shared = Arc::new(Mutex::new(AnalyticsState::default()));
    let (store, _hold_update, hold_read) = gated_store(&stored, &gate);
    let h = harness(Config { store: Some(Box::new(store)), stored: Some(stored), ..Config::default() });
    h.service.track(Event::TerminalOpened);
    *hold_read.lock().unwrap() = true;
    let starting = h.service.start_async();
    gate.wait_entered();
    h.service.mark_notice_shown(None, None).unwrap();
    gate.open();
    starting.wait();
    assert_eq!(h.count("terminal_opened"), 0);
}

/// ts: quitting during start still sends what was held
#[test]
fn quitting_during_start_still_sends_what_was_held() {
    let gate = Gate::close();
    let fake = Arc::new(Fake::new());
    let made = Arc::clone(&fake);
    let hold = Arc::clone(&gate);
    let h = harness(Config {
        create_transport: Some(Box::new(move || {
            hold.wait();
            Ok(Arc::clone(&made) as Arc<dyn aiden_analytics::ServiceTransport>)
        })),
        ..consented()
    });
    h.service.track(Event::TerminalOpened);
    let starting = h.service.start_async();
    let quit = h.service.shutdown_async(Some(Duration::from_millis(30)));
    gate.open();
    quit.wait();
    starting.wait();
    assert!(fake.sent().iter().any(|message| message.event == "terminal_opened"));
}

/// ts: a startup that outlives quitting makes no transport and sends nothing
#[test]
fn a_startup_that_outlives_quitting_makes_no_transport_and_sends_nothing() {
    let gate = Gate::close();
    let fake = Arc::new(Fake::new());
    let made = Arc::clone(&fake);
    let hold = Arc::clone(&gate);
    let h = harness(Config {
        create_transport: Some(Box::new(move || {
            hold.wait();
            Ok(Arc::clone(&made) as Arc<dyn aiden_analytics::ServiceTransport>)
        })),
        ..consented()
    });
    h.service.track(Event::TerminalOpened);
    let starting = h.service.start_async();
    let quit = h.service.shutdown_async(Some(Duration::from_millis(30)));
    quit.wait();
    gate.open();
    starting.wait();
    assert_eq!(fake.state(), FakeState::Discarded);
    assert!(fake.sent().is_empty());
}

/// ts: a pre-disclosure message cannot borrow a later notice while its metadata lookup waits
#[test]
fn a_pre_disclosure_message_cannot_borrow_a_later_notice_while_its_metadata_lookup_waits() {
    let _seam = lock_seam();
    let h = harness(Config::default());
    h.service.start();
    bind(&h.service);
    let finish = delayed_message();
    assert!(h.service.status().notice_pending);
    h.service.mark_notice_shown(None, None).unwrap();
    finish.send(true).unwrap();
    settled();
    unbind();
    assert_eq!(h.names(), ["app_opened", "app_active"]);
}

/// ts: a disabled message cannot borrow a later opt-in while its metadata lookup waits
#[test]
fn a_disabled_message_cannot_borrow_a_later_opt_in_while_its_metadata_lookup_waits() {
    let _seam = lock_seam();
    let h = harness(Config {
        initial: Some(AnalyticsState {
            enabled: false,
            notice_shown_at: Some(SHOWN.into()),
            ..AnalyticsState::default()
        }),
        ..Config::default()
    });
    h.service.start();
    bind(&h.service);
    let finish = delayed_message();
    h.service.set_enabled(true, None).unwrap();
    finish.send(false).unwrap();
    settled();
    unbind();
    assert_eq!(h.names(), ["app_opened", "app_active"]);
}

/// ts: an opt-out request invalidates held metadata immediately and a later opt-in cannot restore it
#[test]
fn an_opt_out_request_invalidates_held_metadata_immediately_and_a_later_opt_in_cannot_restore_it() {
    let _seam = lock_seam();
    let h = harness(consented());
    h.service.start();
    bind(&h.service);
    let old = delayed_message();
    let off = h.service.set_enabled_async(false, None);
    let on = h.service.set_enabled_async(true, None);
    old.send(true).unwrap();
    off.wait().unwrap();
    on.wait().unwrap();
    settled();
    assert_eq!(h.count("chat_message_sent"), 0);

    let fresh = delayed_message();
    fresh.send(false).unwrap();
    settled();
    let sent: Vec<_> = h.events().into_iter().filter(|message| message.event == "chat_message_sent").collect();
    unbind();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].properties.get("in_workspace"), Some(&Value::Bool(false)));
    assert_eq!(sent[0].properties.get("model_id"), Some(&Value::from("custom")));
}

/// ts: a consented message begun during startup may finish its metadata after startup
#[test]
fn a_consented_message_begun_during_startup_may_finish_its_metadata_after_startup() {
    let _seam = lock_seam();
    let h = harness(consented());
    bind(&h.service);
    let finish = delayed_message();
    h.service.start();
    finish.send(true).unwrap();
    settled();
    let sent: Vec<_> = h.events().into_iter().filter(|message| message.event == "chat_message_sent").collect();
    unbind();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].properties.get("in_workspace"), Some(&Value::Bool(true)));
}

/// ts: shutdown discards unfinished metadata without changing the action or sending after shutdown
#[test]
fn shutdown_discards_unfinished_metadata_without_changing_the_action_or_sending_after_shutdown() {
    let _seam = lock_seam();
    let h = harness(consented());
    h.service.start();
    bind(&h.service);
    let finish = delayed_message();
    h.service.shutdown(None);
    finish.send(true).unwrap();
    settled();
    unbind();
    assert_eq!(h.count("chat_message_sent"), 0);
}

/// ts: a message after a queued disable cannot use the prior core while an earlier consent write is held
#[test]
fn a_message_after_a_queued_disable_cannot_use_the_prior_core_while_an_earlier_consent_write_is_held() {
    let _seam = lock_seam();
    let gate = Gate::close();
    let stored: Shared = Arc::new(Mutex::new(shown()));
    let (store, hold_update, _hold_read) = gated_store(&stored, &gate);
    let h = harness(Config { store: Some(Box::new(store)), stored: Some(stored), ..Config::default() });
    h.service.start();
    bind(&h.service);
    *hold_update.lock().unwrap() = true;
    let prior = h.service.set_enabled_async(true, None);
    gate.wait_entered();
    let disabled = h.service.set_enabled_async(false, None);
    let finish = delayed_message();
    finish.send(true).unwrap();
    settled();
    assert_eq!(h.count("chat_message_sent"), 0);
    gate.open();
    prior.wait().unwrap();
    disabled.wait().unwrap();
    h.service.set_enabled(true, None).unwrap();
    settled();
    unbind();
    assert_eq!(h.count("chat_message_sent"), 0);
}

/// ts: metadata completed under initial consent keeps the existing startup-and-quit flush
#[test]
fn metadata_completed_under_initial_consent_keeps_the_existing_startup_and_quit_flush() {
    let _seam = lock_seam();
    let gate = Gate::close();
    let fake = Arc::new(Fake::new());
    let made = Arc::clone(&fake);
    let hold = Arc::clone(&gate);
    let h = harness(Config {
        create_transport: Some(Box::new(move || {
            hold.wait();
            Ok(Arc::clone(&made) as Arc<dyn aiden_analytics::ServiceTransport>)
        })),
        ..consented()
    });
    bind(&h.service);
    let start = h.service.start_async();
    delayed_message().send(true).unwrap();
    settled();
    let quit = h.service.shutdown_async(None);
    gate.open();
    start.wait();
    quit.wait();
    unbind();
    assert_eq!(fake.sent().iter().filter(|message| message.event == "chat_message_sent").count(), 1);
}

/// ts: a direct feature hook cannot reach a background flush after a queued disable request
#[test]
fn a_direct_feature_hook_cannot_reach_a_background_flush_after_a_queued_disable_request() {
    let _seam = lock_seam();
    let gate = Gate::close();
    let stored: Shared = Arc::new(Mutex::new(shown()));
    let (store, hold_update, _hold_read) = gated_store(&stored, &gate);
    let h = harness(Config { store: Some(Box::new(store)), stored: Some(stored), ..Config::default() });
    h.service.start();
    bind(&h.service);
    let transport = h.transports()[0].clone();
    transport.flush();
    *hold_update.lock().unwrap() = true;
    let prior = h.service.set_enabled_async(true, None);
    gate.wait_entered();
    let disabled = h.service.set_enabled_async(false, None);
    report_analytics_event("terminal_opened", None);
    transport.flush();
    assert_eq!(transport.sent().iter().filter(|message| message.event == "terminal_opened").count(), 0);
    gate.open();
    prior.wait().unwrap();
    disabled.wait().unwrap();
    h.service.set_enabled(true, None).unwrap();
    report_analytics_event("terminal_opened", None);
    h.transports().last().unwrap().flush();
    unbind();
    assert_eq!(h.count("terminal_opened"), 1);
}

/// ts: shutdown immediately rejects new direct feature hooks while preserving the existing queued flush
#[test]
fn shutdown_immediately_rejects_new_direct_feature_hooks_while_preserving_the_existing_queued_flush() {
    let _seam = lock_seam();
    let h = harness(consented());
    h.service.start();
    bind(&h.service);
    report_analytics_event("terminal_opened", None);
    let quit = h.service.shutdown_async(None);
    report_analytics_event("terminal_opened", None);
    quit.wait();
    unbind();
    assert_eq!(h.count("terminal_opened"), 1);
}

/// The app's scheduler as it stands when the hourly check is due at the moment it is stopped: its
/// thread runs the check, and `stop` waits for that thread.
struct CheckDueWhenStopped(Callbacks);

impl IntervalScheduler for CheckDueWhenStopped {
    fn start(&self, callback: Box<dyn Fn() + Send + Sync>, _interval_ms: u64) {
        self.0.lock().unwrap().push(callback);
    }
    fn stop(&self) {
        let checks = std::mem::take(&mut *self.0.lock().unwrap());
        assert_eq!(checks.len(), 1, "the check was running");
        std::thread::spawn(move || checks.iter().for_each(|check| check())).join().unwrap();
    }
}

/// `stop` on a service that is sending, on its own thread: a hang fails the test.
fn stops_while_the_check_is_due(what: &str, stop: impl FnOnce(&AnalyticsService) + Send + 'static) -> Harness {
    let h = harness(Config { scheduler: Some(Box::new(CheckDueWhenStopped(Arc::default()))), ..consented() });
    h.service.start();
    assert!(h.service.sends_error_details());
    let service = h.service.clone();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        stop(&service);
        drop(done.send(()));
    });
    assert!(wait.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "{what} hangs");
    h
}

/// No TS twin: Node has one thread, so its timer cannot run while consent changes.
#[test]
fn turning_usage_sharing_off_waits_for_the_hourly_check_without_holding_its_lock() {
    let h = stops_while_the_check_is_due("turning usage sharing off", |service| {
        assert!(!service.set_enabled(false, None).unwrap().enabled);
    });
    assert!(!h.service.sends_error_details());
    let h = stops_while_the_check_is_due("the notice's Turn off", |service| {
        assert!(!service.mark_notice_shown(Some(false), None).unwrap().enabled);
    });
    assert!(!h.service.sends_error_details());
}

#[test]
fn quitting_waits_for_the_hourly_check_without_holding_its_lock() {
    // `shutdown` waits on the thread that stops the check.
    stops_while_the_check_is_due("shutting down", |service| service.shutdown(None));
    stops_while_the_check_is_due("a clean exit", AnalyticsService::mark_clean_exit);
}
