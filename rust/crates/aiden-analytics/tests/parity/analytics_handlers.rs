//! port-of: main/handlers/analytics.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_analytics::commands::{MARK_NOTICE_SHOWN, REGISTRY, SET_ENABLED, STATUS, handle};
use aiden_analytics::service::{AnalyticsStateStore, IntervalScheduler, ServiceOptions, StoreError};
use aiden_analytics::{AnalyticsService, AnalyticsState, SuperProperties};
use aiden_core::{EnvSnapshot, FakeClock};
use aiden_json::{Value, json};
use aiden_testkit::{TempRoot, assert_json_eq};

type Hook = Arc<dyn Fn() + Send + Sync>;

struct Store {
    stored: Arc<Mutex<AnalyticsState>>,
    before_publish: Hook,
}

impl AnalyticsStateStore for Store {
    fn read(&self) -> Result<AnalyticsState, StoreError> {
        Ok(self.stored.lock().unwrap().clone())
    }
    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError> {
        let next = mutate(self.stored.lock().unwrap().clone());
        (self.before_publish)();
        if is_current.is_some_and(|current| !current()) {
            return Err(StoreError("Owner lost".into()));
        }
        *self.stored.lock().unwrap() = next.clone();
        Ok(next)
    }
}

struct NoTimer;
impl IntervalScheduler for NoTimer {
    fn start(&self, _callback: Box<dyn Fn() + Send + Sync>, _interval_ms: u64) {}
    fn stop(&self) {}
}

struct Registered {
    service: AnalyticsService,
    stored: Arc<Mutex<AnalyticsState>>,
    _root: TempRoot,
}

impl Registered {
    fn invoke(&self, channel: &str, args: &[Value], current: &dyn Fn() -> bool) -> Result<Value, String> {
        handle(&self.service, channel, args, current).map_err(|e| e.0)
    }
    fn stored(&self) -> AnalyticsState {
        self.stored.lock().unwrap().clone()
    }
}

fn register(initial: AnalyticsState, before_publish: Hook) -> Registered {
    let root = TempRoot::new();
    let stored = Arc::new(Mutex::new(initial));
    let service = AnalyticsService::new(ServiceOptions {
        store: Box::new(Store { stored: Arc::clone(&stored), before_publish }),
        env: EnvSnapshot::from_pairs(Vec::<(String, String)>::new()),
        create_transport: None,
        app_roots: Vec::new(),
        super_properties: SuperProperties {
            app_version: "1.40.0".into(),
            platform: "darwin".into(),
            arch: "arm64".into(),
            os_major: 26,
            surface: "desktop".into(),
            channel: "dev".into(),
        },
        run_directory: root.path().join("run"),
        is_builtin_provider: Box::new(|_| true),
        clock: Arc::new(FakeClock::new(1_793_361_600_000)),
        ids: Arc::new(aiden_testkit::ids(1)),
        local_offset_ms: None,
        scheduler: Box::new(NoTimer),
        log: None,
        on_sending_changed: None,
        read_state_sync: None,
        uptime_seconds: None,
    });
    Registered { service, stored, _root: root }
}

fn on() -> AnalyticsState {
    AnalyticsState::default()
}

fn off() -> AnalyticsState {
    AnalyticsState { enabled: false, ..AnalyticsState::default() }
}

fn no_hook() -> Hook {
    Arc::new(|| {})
}

fn enabled(value: &Value) -> bool {
    value.get("enabled") == Some(&Value::Bool(true))
}

const ALWAYS: &dyn Fn() -> bool = &|| true;

/// ts: the switch turns usage data off and on, and only a boolean is accepted
#[test]
fn the_switch_turns_usage_data_off_and_on_and_only_a_boolean_is_accepted() {
    let h = register(on(), no_hook());
    assert_json_eq(
        &h.invoke(STATUS, &[], ALWAYS).unwrap(),
        &json!({ "enabled": true, "envDisabled": false, "hasKey": false, "noticePending": false }),
    );
    assert!(!enabled(&h.invoke(SET_ENABLED, &[Value::Bool(false)], ALWAYS).unwrap()));
    assert!(!h.stored().enabled);
    assert!(enabled(&h.invoke(SET_ENABLED, &[Value::Bool(true)], ALWAYS).unwrap()));
    for bad in [json!("false"), json!(0), json!(null)] {
        let error = h.invoke(SET_ENABLED, std::slice::from_ref(&bad), ALWAYS).unwrap_err();
        assert!(error.contains("Invalid usage data setting"), "{bad:?}");
    }
    assert!(h.invoke(SET_ENABLED, &[], ALWAYS).unwrap_err().contains("Invalid usage data setting"));
    assert!(h.stored().enabled);
}

/// ts: the notice's OK keeps usage data on and Turn off turns it off; both record the notice
#[test]
fn the_notices_ok_keeps_usage_data_on_and_turn_off_turns_it_off() {
    let ok = register(on(), no_hook());
    assert!(enabled(&ok.invoke(MARK_NOTICE_SHOWN, &[json!("ok")], ALWAYS).unwrap()));
    assert!(ok.stored().notice_shown_at.is_some());

    let turned_off = register(on(), no_hook());
    assert!(!enabled(&turned_off.invoke(MARK_NOTICE_SHOWN, &[json!("turn-off")], ALWAYS).unwrap()));
    assert_eq!((turned_off.stored().enabled, turned_off.stored().notice_shown_at.is_some()), (false, true));

    let error = turned_off.invoke(MARK_NOTICE_SHOWN, &[json!("dismiss")], ALWAYS).unwrap_err();
    assert!(error.contains("Invalid usage data notice choice"));
}

/// ts: the What's sent list comes from the registry, with allowed values and every-event fields
#[test]
fn the_whats_sent_list_comes_from_the_registry() {
    let h = register(on(), no_hook());
    let registry = h.invoke(REGISTRY, &[], ALWAYS).unwrap();
    let Some(Value::Array(events)) = registry.get("events") else { panic!("no events") };
    let find = |name: &str| events.iter().find(|e| e.get("name") == Some(&Value::from(name))).cloned().unwrap();
    assert_json_eq(
        find("app_opened").get("properties").unwrap(),
        &json!([{ "name": "launch_kind", "kind": "enum", "values": ["cold", "after_update", "after_crash"], "optional": false }]),
    );
    let Some(Value::Array(finished)) = find("onboarding_finished").get("properties").cloned() else { panic!() };
    let provider = finished.iter().find(|p| p.get("name") == Some(&Value::from("provider_id"))).unwrap();
    assert_eq!(provider.get("optional"), Some(&Value::Bool(true)));
    let names = |key: &str| match registry.get(key) {
        Some(Value::Array(props)) => props.clone(),
        _ => panic!("{key}"),
    };
    assert!(names("superProperties").iter().any(|p| p.get("name") == Some(&Value::from("app_version"))));
    assert!(names("exceptionProperties").iter().any(|p| p.get("name") == Some(&Value::from("source"))));
    let all_props = events
        .iter()
        .flat_map(|e| match e.get("properties") {
            Some(Value::Array(props)) => props.clone(),
            _ => Vec::new(),
        })
        .chain(names("superProperties"));
    for prop in all_props {
        assert_ne!(prop.get("kind"), Some(&Value::from("string")), "{prop:?}");
    }
}

fn choices() -> [(&'static str, Value); 4] {
    [
        (SET_ENABLED, Value::Bool(true)),
        (MARK_NOTICE_SHOWN, json!("ok")),
        (SET_ENABLED, Value::Bool(false)),
        (MARK_NOTICE_SHOWN, json!("turn-off")),
    ]
}

/// ts: a replaced document cannot change the switch or answer the notice from the consent queue
#[test]
fn a_replaced_document_cannot_change_the_switch_or_answer_the_notice() {
    for (channel, choice) in choices() {
        let h = register(off(), no_hook());
        // The window was replaced before its queued request ran.
        let gone: &dyn Fn() -> bool = &|| false;
        assert!(h.invoke(channel, std::slice::from_ref(&choice), gone).is_err());
        assert_eq!(h.stored(), off());
        assert!(h.invoke(channel, std::slice::from_ref(&choice), gone).is_err());
    }
}

/// ts: replacement while settings publication is pending preserves the saved consent
#[test]
fn replacement_while_settings_publication_is_pending_preserves_the_saved_consent() {
    for (channel, choice) in choices() {
        let current = Arc::new(AtomicBool::new(true));
        let flip = Arc::clone(&current);
        let initial = if choice == Value::Bool(false) || choice == json!("turn-off") { on() } else { off() };
        // The window is replaced while the settings write is being published.
        let h = register(initial.clone(), Arc::new(move || flip.store(false, Ordering::SeqCst)));
        let is_current = || current.load(Ordering::SeqCst);
        assert!(h.invoke(channel, std::slice::from_ref(&choice), &is_current).is_err());
        assert_eq!(h.stored(), initial);
    }
}
