//! port-of: main/services/analytics/analytics-core.test.ts
//!
//! Exception capture goes through `aiden_analytics::sanitize` (the Rust crash sanitiser) and then
//! the same outgoing guard the transports run.

use std::sync::{Arc, Mutex};

use aiden_analytics::core::{
    AnalyticsLimits, CoreOptions, CoreTransport, ExceptionContext, ExceptionLevel, ExceptionOrigin,
    ExceptionProcessType, ExceptionSource, TransportError,
};
use aiden_analytics::event::{MessageOrigin, Thinking};
use aiden_analytics::sanitize::{ErrorInput, SanitizedError, SanitizedException, WITHHELD_MESSAGE};
use aiden_analytics::{AnalyticsCore, AnalyticsMessage, Event, SuperProperties, validate_outgoing_event};
use aiden_json::{Object, Value, json};
use aiden_testkit::assert_json_eq;

const APP_ROOT: &str = "/Applications/Aiden.app/Contents/Resources/app.asar";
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
        app_roots: vec![APP_ROOT.to_owned()],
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
        app_roots: vec![APP_ROOT.to_owned()],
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

fn failing(message: &str, function: &str) -> ErrorInput {
    ErrorInput::error(
        "Error",
        message,
        format!(
            "Error: {message}\n    at {function} ({APP_ROOT}/dist/main/store.js:12:3)\n    at run ({APP_ROOT}/dist/main/index.js:1:1)"
        ),
    )
}

fn context(source: ExceptionSource, level: ExceptionLevel) -> ExceptionContext {
    ExceptionContext::new(source, level)
}

fn entry_value(message: &AnalyticsMessage) -> Object {
    let list = message.properties.get("$exception_list").unwrap().as_array().unwrap();
    list[0].as_object().unwrap().clone()
}

/// ts: an exception is sent in PostHog's format with the outermost frame first
#[test]
fn an_exception_is_sent_in_posthog_s_format_with_the_outermost_frame_first() {
    let (core, sent) = default_harness();
    let mut ctx = context(ExceptionSource::Main, ExceptionLevel::Fatal);
    ctx.process_type = Some(ExceptionProcessType::Browser);
    ctx.origin = Some(ExceptionOrigin::UncaughtException);
    ctx.uptime_seconds = Some(120.0);
    assert!(core.capture_exception(&failing("Maximum call stack size exceeded", "save"), &ctx));

    let all = sent.all();
    assert_eq!(all.len(), 1);
    let message = &all[0];
    assert_eq!(message.event, "$exception");
    assert_eq!(message.properties.get("$process_person_profile"), Some(&Value::Bool(false)));
    assert_eq!(message.properties.get("uptime_bucket"), Some(&Value::from("1-10m")));
    assert_eq!(message.properties.get("$exception_level"), Some(&Value::from("fatal")));
    let entry = entry_value(message);
    assert_eq!(entry.get("value"), Some(&Value::from("Maximum call stack size exceeded")));
    assert_eq!(entry.get("mechanism").unwrap().as_object().unwrap().get("handled"), Some(&Value::Bool(false)));
    let stacktrace = entry.get("stacktrace").unwrap().as_object().unwrap();
    assert_eq!(stacktrace.get("type"), Some(&Value::from("raw")));
    let frames = stacktrace.get("frames").unwrap().as_array().unwrap();
    let functions: Vec<&str> = frames.iter().map(|frame| frame.get("function").unwrap().as_str().unwrap()).collect();
    assert_eq!(functions, ["run", "save"]);
    assert_eq!(frames[0].get("platform"), Some(&Value::from("node:javascript")));
}

/// ts: a replayed crash is reported against the version that crashed
#[test]
fn a_replayed_crash_is_reported_against_the_version_that_crashed() {
    let (core, sent) = default_harness();
    let mut crashed = context(ExceptionSource::Main, ExceptionLevel::Fatal);
    crashed.origin = Some(ExceptionOrigin::PendingCrash);
    crashed.app_version = Some("1.39.2".into());
    let mut invalid = context(ExceptionSource::Main, ExceptionLevel::Fatal);
    invalid.app_version = Some("not a version".into());
    assert!(core.capture_exception(&failing("x", "save"), &crashed));
    assert!(core.capture_exception(&failing("x", "save"), &invalid));
    let all = sent.all();
    let versions: Vec<&str> =
        all.iter().map(|message| message.properties.get("app_version").unwrap().as_str().unwrap()).collect();
    assert_eq!(versions, ["1.39.2", "1.40.0"]);
}

/// ts: repeats of one error are capped per session, but fatal errors are not
#[test]
fn repeats_of_one_error_are_capped_per_session_but_fatal_errors_are_not() {
    let (core, sent) = default_harness();
    for i in 0..4 {
        core.capture_exception(
            &failing(&format!("same {i}"), "save"),
            &context(ExceptionSource::Renderer, ExceptionLevel::Error),
        );
    }
    assert_eq!(sent.all().len(), 2);
    assert!(core.capture_exception(&failing("same", "save"), &context(ExceptionSource::Main, ExceptionLevel::Fatal)));
    assert_eq!(sent.all().len(), 3);
}

/// ts: the session cap covers exceptions and app_crashed together, and resets
#[test]
fn the_session_cap_covers_exceptions_and_app_crashed_together_and_resets() {
    let (core, sent) = default_harness();
    for i in 0..4 {
        core.capture_exception(
            &failing("x", &format!("fn{i}")),
            &context(ExceptionSource::Main, ExceptionLevel::Error),
        );
    }
    assert!(untyped(&core, "app_crashed", json!({ "kind": "gpu" })));
    assert!(!untyped(&core, "app_crashed", json!({ "kind": "gpu" })));
    assert!(!core.capture_exception(&failing("x", "late"), &context(ExceptionSource::Main, ExceptionLevel::Fatal)));
    assert_eq!(sent.all().len(), 5);

    core.reset_session();
    assert!(untyped(&core, "app_crashed", json!({ "kind": "renderer" })));
}

/// ts: the outgoing guard admits a real exception unchanged and drops undeclared dollar fields
#[test]
fn the_outgoing_guard_admits_a_real_exception_unchanged_and_drops_undeclared_dollar_fields() {
    let (core, sent) = default_harness();
    assert!(
        core.capture_exception(
            &failing("disk full", "save"),
            &context(ExceptionSource::Renderer, ExceptionLevel::Error)
        )
    );
    let message = sent.all()[0].clone();
    let mut properties = message.properties.clone();
    properties.insert("$email", "jane.doe@example.com".into());
    properties.insert("$ip", "192.0.2.1".into());
    properties.insert("$exception_secret", "private".into());
    let cleaned = validate_outgoing_event(&message.event, Some(&properties)).expect("a real exception passes");
    assert_json_eq(&Value::Object(cleaned), &Value::Object(message.properties.clone()));
}

/// ts: the outgoing guard rejects an exception whose fields were not built by the sanitizer
#[test]
fn the_outgoing_guard_rejects_an_exception_whose_fields_were_not_built_by_the_sanitizer() {
    let (core, sent) = default_harness();
    assert!(
        core.capture_exception(&failing("disk full", "save"), &context(ExceptionSource::Main, ExceptionLevel::Error))
    );
    let valid = sent.all()[0].properties.clone();
    let entry = valid.get("$exception_list").unwrap().as_array().unwrap()[0].as_object().unwrap().clone();
    let frame = |frame: Value| {
        vec![Value::Object({
            let mut o = entry.clone();
            let mut stacktrace = Object::new();
            stacktrace.insert("type", "raw".into());
            stacktrace.insert("frames", Value::Array(vec![frame]));
            o.insert("stacktrace", Value::Object(stacktrace));
            o
        })]
    };
    let mut cases: Vec<Object> = Vec::new();
    let mut bad_frame = valid.clone();
    bad_frame.insert(
        "$exception_list",
        Value::Array(frame(json!({ "platform": "node:javascript", "filename": "/Users/jane/secret.js", "function": "f", "in_app": false }))),
    );
    cases.push(bad_frame);
    let mut extra_entry = valid.clone();
    extra_entry.insert(
        "$exception_list",
        Value::Array(vec![
            Value::Object({
                let mut o = entry.clone();
                o.insert("extra", "private content".into());
                o
            }),
            Value::Object({
                let mut o = Object::new();
                o.insert("nope", true.into());
                o
            }),
        ]),
    );
    cases.push(extra_entry);
    let mut bad_level = valid.clone();
    bad_level.insert("$exception_level", "private".into());
    cases.push(bad_level);
    let mut bad_fingerprint = valid.clone();
    bad_fingerprint.insert("$exception_fingerprint", "jane.doe@example.com".into());
    cases.push(bad_fingerprint);
    let mut missing_list = valid.clone();
    missing_list.remove("$exception_list");
    cases.push(missing_list);

    for properties in cases {
        assert_eq!(validate_outgoing_event("$exception", Some(&properties)), None, "{properties:?}");
    }
}

/// ts: the outgoing guard keeps a listed system error code on a server's report and nowhere else
#[test]
fn the_outgoing_guard_keeps_a_listed_system_error_code_on_a_servers_report_and_nowhere_else() {
    fn report(source: ExceptionSource, value: &str) -> String {
        let (core, sent) = default_harness();
        let exception = SanitizedException {
            errors: vec![SanitizedError { type_name: "Error".into(), value: value.into(), frames: Vec::new() }],
            fingerprint: "0123456789abcdef0123456789abcdef".into(),
        };
        assert!(core.capture_sanitized_exception(&exception, &context(source, ExceptionLevel::Fatal)));
        let message = sent.all()[0].clone();
        let checked = validate_outgoing_event(&message.event, Some(&message.properties)).expect("passes");
        checked
            .get("$exception_list")
            .unwrap()
            .as_array()
            .unwrap()
            .first()
            .unwrap()
            .get("value")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    assert_eq!(report(ExceptionSource::Server, "EACCES"), "EACCES");
    assert_eq!(report(ExceptionSource::Server, "ECONNRESET"), "ECONNRESET");
    assert_eq!(report(ExceptionSource::Main, "EACCES"), WITHHELD_MESSAGE);
    assert_eq!(report(ExceptionSource::Renderer, "ENOSPC"), WITHHELD_MESSAGE);
    for text in ["ACME_MERGER_Q3", "EVERYONE_KNOWS_BOB", "eacces", "EACCES acme-merger-q3.md"] {
        assert_eq!(report(ExceptionSource::Server, text), WITHHELD_MESSAGE);
    }
}
