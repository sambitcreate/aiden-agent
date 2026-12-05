//! port-of: main/services/analytics/analytics-core.test.ts
//!
//! The exception cases (`captureException`, `$exception_list`, crash replay, fingerprint caps)
//! port with the crash sanitiser at v0.3; see the ledger's excludedCases.

use std::sync::{Arc, Mutex};

use aiden_analytics::core::{AnalyticsLimits, CoreOptions, CoreTransport, TransportError};
use aiden_analytics::event::{MessageOrigin, Thinking};
use aiden_analytics::{AnalyticsCore, AnalyticsMessage, Event, SuperProperties, validate_outgoing_event};
use aiden_json::{Object, Value, json};
use aiden_testkit::assert_json_eq;

const INSTALL_ID: &str = "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b";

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

fn obj(value: Value) -> Object {
    match value {
        Value::Object(o) => o,
        other => panic!("not an object: {other:?}"),
    }
}

#[derive(Clone, Default)]
struct Sent(Arc<Mutex<Vec<AnalyticsMessage>>>);

impl Sent {
    fn all(&self) -> Vec<AnalyticsMessage> {
        self.0.lock().unwrap().clone()
    }
}

impl CoreTransport for Sent {
    fn capture(&self, message: AnalyticsMessage) -> Result<(), TransportError> {
        self.0.lock().unwrap().push(message);
        Ok(())
    }
}

fn harness(distinct_id: Option<&'static str>, super_properties: SuperProperties) -> (AnalyticsCore, Sent) {
    let sent = Sent::default();
    let core = AnalyticsCore::new(CoreOptions {
        transport: Box::new(sent.clone()),
        distinct_id: Box::new(move || distinct_id.map(str::to_owned)),
        super_properties,
        limits: Some(AnalyticsLimits { max_exceptions_per_session: 5, max_per_fingerprint: 2 }),
        on_internal_error: None,
    });
    (core, sent)
}

fn default_harness() -> (AnalyticsCore, Sent) {
    harness(Some(INSTALL_ID), sup())
}

fn untyped(core: &AnalyticsCore, event: &str, props: Value) -> bool {
    core.track_raw(event, Some(&obj(props)))
}

/// ts: a tracked event carries its props, the super properties and no person profile
#[test]
fn a_tracked_event_carries_its_props_the_super_properties_and_no_person_profile() {
    let (core, sent) = default_harness();
    assert!(core.track(&Event::ChatMessageSent {
        provider_id: "anthropic".into(),
        model_id: "claude-sonnet".into(),
        in_workspace: true,
        thinking: Thinking::Medium,
        origin: MessageOrigin::Phone,
        slider_stop: None,
        slider_stop_count: None,
    }));
    let all = sent.all();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].distinct_id, INSTALL_ID);
    assert_eq!(all[0].event, "chat_message_sent");
    assert_eq!((all[0].uuid.as_deref(), all[0].timestamp.as_deref()), (None, None));
    assert_json_eq(
        &Value::Object(all[0].properties.clone()),
        &json!({
            "provider_id": "anthropic",
            "model_id": "claude-sonnet",
            "in_workspace": true,
            "thinking": "medium",
            "origin": "phone",
            "app_version": "1.40.0",
            "platform": "darwin",
            "arch": "arm64",
            "os_major": 26,
            "surface": "desktop",
            "channel": "release",
            "$process_person_profile": false
        }),
    );
}

/// ts: nothing is sent without a distinct id
#[test]
fn nothing_is_sent_without_a_distinct_id() {
    let (core, sent) = harness(None, sup());
    assert!(!core.track(&Event::AppActive));
    assert!(sent.all().is_empty());
}

/// ts: an event with a bad or missing required prop is dropped, and unknown props never leave
#[test]
fn an_event_with_a_bad_or_missing_required_prop_is_dropped_and_unknown_props_never_leave() {
    let (core, sent) = default_harness();
    assert!(!untyped(&core, "chat_created", json!({ "workspace_kind": "/Users/jane/project" })));
    assert!(!untyped(&core, "chat_created", json!({})));
    assert!(!untyped(&core, "not_an_event", json!({})));
    assert!(untyped(&core, "chat_created", json!({ "workspace_kind": "folder", "path": "/Users/jane/project" })));
    let all = sent.all();
    assert_eq!(all.len(), 1);
    assert!(!all[0].properties.contains_key("path"));
}

/// ts: an invalid optional prop is omitted rather than dropping the event
#[test]
fn an_invalid_optional_prop_is_omitted_rather_than_dropping_the_event() {
    let (core, sent) = default_harness();
    assert!(untyped(&core, "onboarding_finished", json!({ "outcome": "completed", "provider_id": "Has Spaces" })));
    assert!(!sent.all()[0].properties.contains_key("provider_id"));
}

/// ts: invalid super properties disable sending entirely
#[test]
fn invalid_super_properties_disable_sending_entirely() {
    let (core, sent) = harness(Some(INSTALL_ID), SuperProperties { app_version: "/Users/jane".into(), ..sup() });
    assert!(!core.track(&Event::AppActive));
    assert!(sent.all().is_empty());
}

/// ts: a failing transport never throws into the caller
#[test]
fn a_failing_transport_never_throws_into_the_caller() {
    struct Failing;
    impl CoreTransport for Failing {
        fn capture(&self, _message: AnalyticsMessage) -> Result<(), TransportError> {
            Err(TransportError("socket closed".into()))
        }
    }
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&errors);
    let core = AnalyticsCore::new(CoreOptions {
        transport: Box::new(Failing),
        distinct_id: Box::new(|| Some(INSTALL_ID.to_owned())),
        super_properties: sup(),
        limits: None,
        on_internal_error: Some(Box::new(move |error| sink.lock().unwrap().push(error.0.clone()))),
    });
    assert!(!core.track(&Event::AppActive));
    assert_eq!(*errors.lock().unwrap(), vec!["socket closed".to_owned()]);
}

/// ts: the outgoing guard strips person, group and undeclared data
#[test]
fn the_outgoing_guard_strips_person_group_and_undeclared_data() {
    let properties = obj(json!({
        "app_version": "1.40.0",
        "platform": "darwin",
        "arch": "arm64",
        "os_major": 26,
        "surface": "desktop",
        "channel": "release",
        "$set": { "email": "jane@example.com" },
        "$set_once": { "name": "Jane" },
        "$groups": { "company": "acme" },
        "$feature_flag": "beta",
        "$exception_list": [],
        "$lib": "posthog-node",
        "cwd": "/Users/jane",
        "$process_person_profile": true
    }));
    let mut properties = properties;
    properties.insert("app_version", "/Users/jane".into());
    let cleaned = validate_outgoing_event("terminal_opened", Some(&properties)).expect("a registry event passes");
    assert_json_eq(
        &Value::Object(cleaned),
        &json!({
            "platform": "darwin",
            "arch": "arm64",
            "os_major": 26,
            "surface": "desktop",
            "channel": "release",
            "$process_person_profile": false
        }),
    );
}

/// ts: server_started passes with a known launch and is dropped with anything else
#[test]
fn server_started_passes_with_a_known_launch_and_is_dropped_with_anything_else() {
    let (core, sent) = harness(Some(INSTALL_ID), SuperProperties { surface: "server".into(), ..sup() });
    assert!(untyped(&core, "server_started", json!({ "launch": "service" })));
    let first = sent.all()[0].clone();
    assert_eq!(first.properties.get("launch"), Some(&Value::from("service")));
    assert_eq!(first.properties.get("surface"), Some(&Value::from("server")));
    let checked = validate_outgoing_event(&first.event, Some(&first.properties)).expect("passes");
    assert_eq!(checked.get("launch"), Some(&Value::from("service")));

    assert!(!untyped(&core, "server_started", json!({ "launch": "/Users/jane/secret-plan.json" })));
    assert_eq!(sent.all().len(), 1);
}

/// ts: the outgoing guard rejects events outside the registry
#[test]
fn the_outgoing_guard_rejects_events_outside_the_registry() {
    assert_eq!(validate_outgoing_event("$identify", Some(&Object::new())), None);
    assert_eq!(validate_outgoing_event("$pageview", Some(&Object::new())), None);
    let exception = obj(json!({ "source": "main", "level": "error" }));
    assert_eq!(validate_outgoing_event("$exception", Some(&exception)), None);
}

/// ts: browser_element_grabbed and browser_grab_sent pass content-free props and reject invalid or free-text fields
#[test]
fn browser_element_grabbed_and_browser_grab_sent_pass_content_free_props() {
    let (core, sent) = default_harness();
    assert!(untyped(
        &core,
        "browser_element_grabbed",
        json!({ "kind": "react", "source": "toolbar", "pageUrl": "https://private.example/app", "selector": ".secret-card" }),
    ));
    assert!(untyped(&core, "browser_element_grabbed", json!({ "kind": "dom", "source": "shortcut" })));
    assert!(!untyped(&core, "browser_element_grabbed", json!({ "kind": "vue", "source": "toolbar" })));
    assert!(!untyped(&core, "browser_element_grabbed", json!({ "kind": "react", "source": "menu" })));
    assert!(untyped(
        &core,
        "browser_grab_sent",
        json!({ "count_bucket": "2-3", "with_screenshot": true, "html": "<div>secret</div>" }),
    ));
    assert!(!untyped(&core, "browser_grab_sent", json!({ "count_bucket": "99", "with_screenshot": false })));
    assert!(!untyped(&core, "browser_grab_sent", json!({ "count_bucket": "1" })));

    let all = sent.all();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].event, "browser_element_grabbed");
    assert_eq!(all[0].properties.get("kind"), Some(&Value::from("react")));
    assert_eq!(all[0].properties.get("source"), Some(&Value::from("toolbar")));
    assert!(!all[0].properties.contains_key("pageUrl"));
    assert!(!all[0].properties.contains_key("selector"));
    assert!(validate_outgoing_event(&all[0].event, Some(&all[0].properties)).is_some());
    assert_eq!(all[2].event, "browser_grab_sent");
    assert_eq!(all[2].properties.get("count_bucket"), Some(&Value::from("2-3")));
    assert_eq!(all[2].properties.get("with_screenshot"), Some(&Value::Bool(true)));
    assert!(!all[2].properties.contains_key("html"));
    assert!(validate_outgoing_event(&all[2].event, Some(&all[2].properties)).is_some());
}

/// ts: floating Quick Chat events accept allowlisted enums/booleans and drop invalid payloads
#[test]
fn floating_quick_chat_events_accept_allowlisted_enums_and_booleans() {
    let (core, sent) = default_harness();
    assert!(untyped(&core, "floating_chat_opened", json!({ "source": "hotkey" })));
    assert!(untyped(&core, "floating_chat_expanded", json!({ "during_stream": true, "was_ephemeral": true })));
    assert!(untyped(&core, "floating_chat_promoted", json!({ "target": "workspace" })));
    let all = sent.all();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].properties.get("source"), Some(&Value::from("hotkey")));
    assert_eq!(all[1].properties.get("during_stream"), Some(&Value::Bool(true)));
    assert_eq!(all[1].properties.get("was_ephemeral"), Some(&Value::Bool(true)));
    assert_eq!(all[2].properties.get("target"), Some(&Value::from("workspace")));

    assert!(!untyped(&core, "floating_chat_opened", json!({ "source": "secret" })));
    assert!(!untyped(&core, "floating_chat_promoted", json!({ "target": "/Users/dev/secret" })));
    assert_eq!(sent.all().len(), 3);
}

/// ts: subagent background launch and management events enforce closed enums and strip free text
#[test]
fn subagent_background_launch_and_management_events_enforce_closed_enums() {
    let (core, sent) = default_harness();
    assert!(untyped(&core, "subagent_launched", json!({ "role": "implementer", "execution": "background" })));
    assert!(untyped(&core, "subagent_managed", json!({ "action": "detach" })));
    assert!(untyped(
        &core,
        "subagent_managed",
        json!({ "action": "steer", "instruction": "secret prompt", "runId": "run-123" }),
    ));
    assert!(!untyped(&core, "subagent_managed", json!({ "action": "arbitrary" })));
    let all = sent.all();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].properties.get("execution"), Some(&Value::from("background")));
    assert_eq!(all[1].properties.get("action"), Some(&Value::from("detach")));
    assert_eq!(all[2].properties.get("action"), Some(&Value::from("steer")));
    assert!(!all[2].properties.contains_key("instruction"));
    assert!(!all[2].properties.contains_key("runId"));
    for message in &all {
        assert!(validate_outgoing_event(&message.event, Some(&message.properties)).is_some());
    }
}
