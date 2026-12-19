//! port-of: main/services/analytics/analytics-feature-reports.test.ts
//!
//! Feature reports and the registry filter they go through: ids a person could have chosen leave
//! as `custom`, a workspace is named by its kind, a message's delayed metadata keeps the consent
//! it began under, and every design event keeps only the properties the registry declares.

use std::sync::{Arc, Condvar, Mutex};

use aiden_analytics::events::{AnalyticsEventName, pick_valid_props};
use aiden_analytics::feature_reports::{
    ChatMessageSent, DesignCommentMessage, MessageOrigin, analytics_run_trigger, report_chat_message_sent,
    report_connector_added, report_custom_provider_connected, report_design_comment_count, report_design_comments_sent,
};
use aiden_analytics::ids::{
    BundledCatalog, WorkspaceFlags, analytics_model_id, analytics_provider_id, analytics_workspace_kind,
};
use aiden_analytics::report::{report_analytics_event, set_analytics_reporter, settled};
use aiden_composer_core::agent_slider::{AgentSliderSelection, analytics_slider_stop};
use aiden_json::{Object, Value, json};

struct Catalog;

impl BundledCatalog for Catalog {
    fn has_provider(&self, provider_id: &str) -> bool {
        aiden_pi_ai::catalog::builtin_provider_ids().contains(&provider_id)
    }

    fn has_model(&self, provider_id: &str, model_id: &str) -> bool {
        aiden_pi_ai::catalog::pinned_model(provider_id, model_id).is_some()
    }
}

/// One captured event: the registry's filtered properties, `None` when it would drop the event.
type Captured = Arc<Mutex<Vec<(String, Option<Object>)>>>;

fn capture_events() -> Captured {
    let captured: Captured = Arc::default();
    let sink = Arc::clone(&captured);
    set_analytics_reporter(
        Some(Arc::new(move |event: &str, props: Option<&Object>| {
            let filtered = AnalyticsEventName::parse(event).and_then(|name| pick_valid_props(name.props(), props));
            sink.lock().unwrap().push((event.to_owned(), filtered));
        })),
        None,
    );
    captured
}

/// A reporter that records but is never uninstalled by the test itself.
fn events(captured: &Captured) -> Vec<(String, Option<Object>)> {
    captured.lock().unwrap().clone()
}

fn obj(pairs: &[(&str, Value)]) -> Object {
    let mut object = Object::new();
    for (key, value) in pairs {
        object.insert(*key, value.clone());
    }
    object
}

fn prop<'a>(props: &'a Option<Object>, key: &str) -> Option<&'a Value> {
    props.as_ref().and_then(|object| object.get(key))
}

fn assert_props(actual: &Option<Object>, expected: &[(&str, Value)]) {
    let actual = actual.as_ref().unwrap_or_else(|| panic!("expected props {expected:?}, got none"));
    assert_eq!(actual.len(), expected.len(), "props differ: {actual:?}");
    for (key, value) in expected {
        assert_eq!(actual.get(key), Some(value), "prop {key} in {actual:?}");
    }
}

/// A gate for a metadata lookup that has not finished.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
    entered: Mutex<bool>,
    entered_changed: Condvar,
}

impl Gate {
    fn close() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn wait(&self) -> bool {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
        true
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

/// ts: a built-in provider and its catalog model are sent, folded to the registry's lowercase
#[test]
fn a_built_in_provider_and_its_catalog_model_are_sent_folded_to_the_registry_s_lowercase() {
    assert_eq!(analytics_provider_id("anthropic", &Catalog), "anthropic");
    assert_eq!(analytics_model_id("anthropic", "not-a-listed-model", &Catalog), "custom");
    let listed = aiden_pi_ai::catalog::builtin_provider_ids().into_iter().find_map(|provider| {
        aiden_pi_ai::catalog::pinned_models(provider)
            .into_iter()
            .find(|model| model.id.starts_with(|c: char| c.is_ascii_uppercase()) && model.id.len() < 80)
            .map(|model| (provider, model.id))
    });
    let (provider, id) = listed.expect("the bundled catalog carries a mixed-case model id");
    assert_eq!(analytics_model_id(provider, &id, &Catalog), id.to_lowercase());
}

/// ts: names and addresses a person chose never leave as an id
#[test]
fn names_and_addresses_a_person_chose_never_leave_as_an_id() {
    for value in ["my-private-gateway", "https://llm.example.test/v1", "/Users/person/model", ""] {
        assert_eq!(analytics_provider_id(value, &Catalog), "custom");
        assert_eq!(analytics_model_id("anthropic", value, &Catalog), "custom");
        assert_eq!(analytics_model_id(value, "gpt-5.4", &Catalog), "custom");
    }
}

/// ts: a workspace is named by its kind, and a hidden No workspace folder is not a workspace
#[test]
fn a_workspace_is_named_by_its_kind_and_a_hidden_no_workspace_folder_is_not_a_workspace() {
    assert_eq!(
        analytics_workspace_kind(Some(WorkspaceFlags::default())),
        aiden_analytics::event::WorkspaceKind::Folder
    );
    assert_eq!(
        analytics_workspace_kind(Some(WorkspaceFlags { scratch: true, ..WorkspaceFlags::default() })),
        aiden_analytics::event::WorkspaceKind::Scratch
    );
    assert_eq!(
        analytics_workspace_kind(Some(WorkspaceFlags {
            no_workspace: true,
            scratch: true,
            ..WorkspaceFlags::default()
        })),
        aiden_analytics::event::WorkspaceKind::None
    );
    assert_eq!(analytics_workspace_kind(None), aiden_analytics::event::WorkspaceKind::None);
}

/// ts: an event-started run is named by its source
#[test]
fn an_event_started_run_is_named_by_its_source() {
    assert_eq!(analytics_run_trigger("manual"), "manual");
    assert_eq!(analytics_run_trigger("automatic"), "automatic");
}

/// ts: a sent message reports registry-valid properties and never waits on the workspace lookup
#[test]
fn a_sent_message_reports_registry_valid_properties_and_never_waits_on_the_workspace_lookup() {
    let _seam = crate::lock_seam();
    let gate = Gate::close();
    let captured = capture_events();
    let worker_gate = Arc::clone(&gate);
    report_chat_message_sent(ChatMessageSent {
        provider_id: "my-private-gateway".into(),
        model: "secret-model".into(),
        thinking_level: Some("high".into()),
        origin: MessageOrigin::Known("desktop"),
        in_workspace: Box::new(move || {
            worker_gate.enter();
            worker_gate.wait()
        }),
        agent_slider: None,
    });
    gate.wait_entered();
    assert_eq!(events(&captured), [], "the send has already returned; the report follows the lookup");
    gate.open();
    settled();
    let sent = events(&captured);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "chat_message_sent");
    assert_props(
        &sent[0].1,
        &[
            ("provider_id", Value::from("custom")),
            ("model_id", Value::from("custom")),
            ("in_workspace", Value::Bool(true)),
            ("thinking", Value::from("high")),
            ("origin", Value::from("desktop")),
        ],
    );
    set_analytics_reporter(None, None);
}

/// ts: a workspace lookup that fails still counts the message, as outside a workspace
#[test]
fn a_workspace_lookup_that_fails_still_counts_the_message_as_outside_a_workspace() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_chat_message_sent(ChatMessageSent {
        provider_id: "anthropic".into(),
        model: "unlisted".into(),
        thinking_level: None,
        origin: MessageOrigin::Known("phone"),
        in_workspace: Box::new(|| panic!("config unreadable")),
        agent_slider: None,
    });
    settled();
    let sent = events(&captured);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "chat_message_sent");
    assert_props(
        &sent[0].1,
        &[
            ("provider_id", Value::from("anthropic")),
            ("model_id", Value::from("custom")),
            ("in_workspace", Value::Bool(false)),
            ("thinking", Value::from("other")),
            ("origin", Value::from("phone")),
        ],
    );
    set_analytics_reporter(None, None);
}

/// ts: a person's own provider is only ever custom, and a loopback or keyless one is local
#[test]
fn a_person_s_own_provider_is_only_ever_custom_and_a_loopback_or_keyless_one_is_local() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_custom_provider_connected(true, false);
    report_custom_provider_connected(true, true);
    report_custom_provider_connected(false, false);
    let sent = events(&captured);
    let props: Vec<Option<Object>> = sent.into_iter().map(|(_, props)| props).collect();
    assert_eq!(props.len(), 3);
    assert_props(&props[0], &[("provider_id", Value::from("custom")), ("auth", Value::from("key"))]);
    assert_props(&props[1], &[("provider_id", Value::from("custom")), ("auth", Value::from("local"))]);
    assert_props(&props[2], &[("provider_id", Value::from("custom")), ("auth", Value::from("local"))]);
    let text = format!("{:?}", props);
    assert!(!text.contains("Office gateway") && !text.contains("example.test"), "no name or address");
    set_analytics_reporter(None, None);
}

/// ts: a connector from the catalog sends its preset id, and a person's own sends custom
#[test]
fn a_connector_from_the_catalog_sends_its_preset_id_and_a_person_s_own_sends_custom() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    let known = |id: &str| id == "exa";
    report_connector_added(Some("exa"), "http", &known);
    report_connector_added(Some("my-own-server"), "stdio", &known);
    let sent = events(&captured);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, "connector_added");
    assert_props(&sent[0].1, &[("preset_id", Value::from("exa")), ("transport", Value::from("http"))]);
    assert_eq!(sent[1].0, "connector_added");
    assert_props(&sent[1].1, &[("preset_id", Value::from("custom")), ("transport", Value::from("stdio"))]);
    set_analytics_reporter(None, None);
}

/// The TS fixture: two efforts of one model, an unassigned stop and a second model.
fn four_stop_slider() -> Value {
    json!({
        "version": 1,
        "stops": [
            {"id": "stop_00000001", "label": "Quick", "providerId": "anthropic", "model": "claude-sonnet-4-5", "thinkingLevel": "low"},
            {"id": "stop_00000002", "label": "Careful", "providerId": "anthropic", "model": "claude-sonnet-4-5", "thinkingLevel": "high"},
            {"id": "stop_00000003", "label": "Later"},
            {"id": "stop_00000004", "label": "Private", "providerId": "my-private-gateway", "model": "secret-model"}
        ],
        "homeStopId": "stop_00000002"
    })
}

fn slider_props(
    provider_id: &str,
    model: &str,
    thinking_level: Option<&str>,
    chat_level: Option<&str>,
    read: Option<Result<Value, ()>>,
) -> Option<Object> {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    let provider = provider_id.to_owned();
    let model_id = model.to_owned();
    let level = thinking_level.map(str::to_owned);
    let chat = chat_level.map(str::to_owned);
    report_chat_message_sent(ChatMessageSent {
        provider_id: provider.clone(),
        model: model_id.clone(),
        thinking_level: level,
        origin: MessageOrigin::Known("desktop"),
        in_workspace: Box::new(|| false),
        agent_slider: Some(Box::new(move || match read {
            Some(Ok(slider)) => analytics_slider_stop(
                &slider,
                &AgentSliderSelection { provider_id: provider, model: model_id, thinking_level: chat },
            ),
            _ => None,
        })),
    });
    settled();
    let sent = events(&captured);
    set_analytics_reporter(None, None);
    assert_eq!(sent.len(), 1, "the message is still counted");
    sent[0].1.clone()
}

/// ts: a chat on a stop reports that stop, 1-based, and how many stops there are
#[test]
fn a_chat_on_a_stop_reports_that_stop_1_based_and_how_many_stops_there_are() {
    let props =
        slider_props("anthropic", "claude-sonnet-4-5", Some("high"), Some("high"), Some(Ok(four_stop_slider())));
    assert_eq!(prop(&props, "slider_stop"), Some(&Value::from("2")));
    assert_eq!(prop(&props, "slider_stop_count"), Some(&Value::from(4.0)));
    assert_eq!(prop(&props, "thinking"), Some(&Value::from("high")));
    let text = format!("{props:?}");
    assert!(!text.contains("Careful") && !text.contains("stop_0"));
}

/// ts: the chat's own level picks the stop, and a private model's stop sends only its number
#[test]
fn the_chat_s_own_level_picks_the_stop_and_a_private_model_s_stop_sends_only_its_number() {
    // Sent with the per-model level, but the chat itself has no level: no stop of this model matches.
    let custom = slider_props("anthropic", "claude-sonnet-4-5", Some("low"), None, Some(Ok(four_stop_slider())));
    assert_eq!(prop(&custom, "slider_stop"), Some(&Value::from("custom")));
    assert_eq!(prop(&custom, "slider_stop_count"), Some(&Value::from(4.0)));

    let private = slider_props("my-private-gateway", "secret-model", None, None, Some(Ok(four_stop_slider())));
    assert_eq!(prop(&private, "slider_stop"), Some(&Value::from("4")));
    assert_eq!(prop(&private, "provider_id"), Some(&Value::from("custom")));
    let text = format!("{private:?}");
    assert!(!text.contains("my-private-gateway") && !text.contains("secret-model") && !text.contains("Private"));
}

/// ts: without a readable slider the message is still counted, with no slider properties
#[test]
fn without_a_readable_slider_the_message_is_still_counted_with_no_slider_properties() {
    let one_stop = json!({
        "version": 1,
        "stops": [{"id": "stop_00000001", "label": "Only one"}],
        "homeStopId": "stop_00000001"
    });
    for read in [None, Some(Ok(Value::Null)), Some(Ok(one_stop)), Some(Err(()))] {
        let props = slider_props("anthropic", "claude-sonnet-4-5", None, None, read);
        assert_eq!(prop(&props, "origin"), Some(&Value::from("desktop")));
        assert!(prop(&props, "slider_stop").is_none());
        assert!(prop(&props, "slider_stop_count").is_none());
    }
}

/// ts: a delayed message cannot move to a replacement analytics sender
#[test]
fn a_delayed_message_cannot_move_to_a_replacement_analytics_sender() {
    let _seam = crate::lock_seam();
    let first = capture_events();
    let gate = Gate::close();
    let worker_gate = Arc::clone(&gate);
    report_chat_message_sent(ChatMessageSent {
        provider_id: "anthropic".into(),
        model: "unlisted".into(),
        thinking_level: None,
        origin: MessageOrigin::Known("desktop"),
        in_workspace: Box::new(move || {
            worker_gate.enter();
            worker_gate.wait()
        }),
        agent_slider: None,
    });
    gate.wait_entered();
    let replacement = capture_events();
    gate.open();
    settled();
    assert_eq!(events(&first), []);
    assert_eq!(events(&replacement), []);
    report_chat_message_sent(ChatMessageSent {
        provider_id: "anthropic".into(),
        model: "unlisted".into(),
        thinking_level: None,
        origin: MessageOrigin::Known("desktop"),
        in_workspace: Box::new(|| false),
        agent_slider: None,
    });
    settled();
    assert_eq!(events(&replacement).len(), 1);
    set_analytics_reporter(None, None);
}

/// ts: an action before any sender exists cannot be reported by a sender registered later
#[test]
fn an_action_before_any_sender_exists_cannot_be_reported_by_a_sender_registered_later() {
    let _seam = crate::lock_seam();
    set_analytics_reporter(None, None);
    let gate = Gate::close();
    let worker_gate = Arc::clone(&gate);
    report_chat_message_sent(ChatMessageSent {
        provider_id: "anthropic".into(),
        model: "unlisted".into(),
        thinking_level: None,
        origin: MessageOrigin::Known("desktop"),
        in_workspace: Box::new(move || {
            worker_gate.enter();
            worker_gate.wait()
        }),
        agent_slider: None,
    });
    gate.wait_entered();
    let later = capture_events();
    gate.open();
    settled();
    assert_eq!(events(&later), []);
    set_analytics_reporter(None, None);
}

/// ts: goal events carry only their source, outcome and round bucket
#[test]
fn goal_events_carry_only_their_source_outcome_and_round_bucket() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event("goal_started", Some(&obj(&[("source", Value::from("menu"))])));
    report_analytics_event(
        "goal_settled",
        Some(&obj(&[("outcome", Value::from("paused")), ("rounds", Value::from("50"))])),
    );
    report_analytics_event(
        "goal_settled",
        Some(&obj(&[("outcome", Value::from("done")), ("rounds", Value::from("6-10"))])),
    );
    // An objective or a raw count is never a property the registry keeps.
    report_analytics_event("goal_started", Some(&obj(&[("source", Value::from("Ship the release"))])));
    report_analytics_event(
        "goal_settled",
        Some(&obj(&[("outcome", Value::from("done")), ("rounds", Value::from("37"))])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 5);
    assert_props(&sent[0].1, &[("source", Value::from("menu"))]);
    assert_props(&sent[1].1, &[("outcome", Value::from("paused")), ("rounds", Value::from("50"))]);
    assert_props(&sent[2].1, &[("outcome", Value::from("done")), ("rounds", Value::from("6-10"))]);
    assert_eq!(sent[3], ("goal_started".to_owned(), None));
    assert_eq!(sent[4], ("goal_settled".to_owned(), None));
    set_analytics_reporter(None, None);
}

/// ts: design_md_linted carries only its two count buckets
#[test]
fn design_md_linted_carries_only_its_two_count_buckets() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_md_linted",
        Some(&obj(&[("errors_bucket", Value::from("0")), ("warnings_bucket", Value::from("2-3"))])),
    );
    // A raw count or a file path is never a value the registry keeps.
    report_analytics_event(
        "design_md_linted",
        Some(&obj(&[("errors_bucket", Value::from("7")), ("warnings_bucket", Value::from("0"))])),
    );
    report_analytics_event(
        "design_md_linted",
        Some(&obj(&[
            ("errors_bucket", Value::from("0")),
            ("warnings_bucket", Value::from("0")),
            ("path", Value::from("/Users/person/DESIGN.md")),
        ])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 3);
    assert_props(&sent[0].1, &[("errors_bucket", Value::from("0")), ("warnings_bucket", Value::from("2-3"))]);
    assert_eq!(sent[1], ("design_md_linted".to_owned(), None));
    assert_props(&sent[2].1, &[("errors_bucket", Value::from("0")), ("warnings_bucket", Value::from("0"))]);
    set_analytics_reporter(None, None);
}

/// ts: design_md_drafted carries only where the draft came from
#[test]
fn design_md_drafted_carries_only_where_the_draft_came_from() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event("design_md_drafted", Some(&obj(&[("source", Value::from("app"))])));
    // 3d: a design app's DESIGN.md drafted from the project it mocks.
    report_analytics_event("design_md_drafted", Some(&obj(&[("source", Value::from("mock"))])));
    report_analytics_event("design_md_drafted", Some(&obj(&[("source", Value::from("design-app/DESIGN.md"))])));
    let sent = events(&captured);
    assert_eq!(sent.len(), 3);
    assert_props(&sent[0].1, &[("source", Value::from("app"))]);
    assert_props(&sent[1].1, &[("source", Value::from("mock"))]);
    assert_eq!(sent[2], ("design_md_drafted".to_owned(), None));
    set_analytics_reporter(None, None);
}

/// ts: design_app_scaffolded carries only the kind and the outcome
#[test]
fn design_app_scaffolded_carries_only_the_kind_and_the_outcome() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_app_scaffolded",
        Some(&obj(&[("kind", Value::from("react-nonweb")), ("outcome", Value::from("added"))])),
    );
    report_analytics_event(
        "design_app_scaffolded",
        Some(&obj(&[("kind", Value::from("starter")), ("outcome", Value::from("declined"))])),
    );
    // A folder is stripped, and an outcome the registry doesn't name drops the properties.
    report_analytics_event(
        "design_app_scaffolded",
        Some(&obj(&[
            ("kind", Value::from("starter")),
            ("outcome", Value::from("failed")),
            ("folder", Value::from("design-app")),
        ])),
    );
    report_analytics_event(
        "design_app_scaffolded",
        Some(&obj(&[("kind", Value::from("starter")), ("outcome", Value::from("existing"))])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 4);
    assert_props(&sent[0].1, &[("kind", Value::from("react-nonweb")), ("outcome", Value::from("added"))]);
    assert_props(&sent[1].1, &[("kind", Value::from("starter")), ("outcome", Value::from("declined"))]);
    assert_props(&sent[2].1, &[("kind", Value::from("starter")), ("outcome", Value::from("failed"))]);
    assert_eq!(sent[3], ("design_app_scaffolded".to_owned(), None));
    set_analytics_reporter(None, None);
}

/// ts: design_point_used accepts inspect, ask and comment and drops anything else
#[test]
fn design_point_used_accepts_inspect_ask_and_comment_and_drops_anything_else() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    for action in ["inspect", "ask", "comment"] {
        report_analytics_event("design_point_used", Some(&obj(&[("action", Value::from(action))])));
    }
    // A selector is stripped, and an action the registry doesn't name drops the properties.
    report_analytics_event(
        "design_point_used",
        Some(&obj(&[("action", Value::from("ask")), ("selector", Value::from("main > h1"))])),
    );
    report_analytics_event("design_point_used", Some(&obj(&[("action", Value::from("measure"))])));
    let sent = events(&captured);
    assert_eq!(sent.len(), 5);
    assert_props(&sent[0].1, &[("action", Value::from("inspect"))]);
    assert_props(&sent[1].1, &[("action", Value::from("ask"))]);
    assert_props(&sent[2].1, &[("action", Value::from("comment"))]);
    assert_props(&sent[3].1, &[("action", Value::from("ask"))]);
    assert_eq!(sent[4], ("design_point_used".to_owned(), None));
    set_analytics_reporter(None, None);
}

/// ts: design_drift_checked accepts only count_bucket from COUNT_BUCKETS
#[test]
fn design_drift_checked_accepts_only_count_bucket_from_count_buckets() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    for bucket in ["0", "1", "2-3", "4-10", "11+"] {
        report_analytics_event("design_drift_checked", Some(&obj(&[("count_bucket", Value::from(bucket))])));
    }
    // A token name or route is stripped, and a raw count drops the properties.
    report_analytics_event(
        "design_drift_checked",
        Some(&obj(&[
            ("count_bucket", Value::from("1")),
            ("token", Value::from("colors.primary")),
            ("route", Value::from("/pricing")),
        ])),
    );
    report_analytics_event("design_drift_checked", Some(&obj(&[("count_bucket", Value::from("7"))])));
    let sent = events(&captured);
    assert_eq!(sent.len(), 7);
    for (index, bucket) in ["0", "1", "2-3", "4-10", "11+"].iter().enumerate() {
        assert_props(&sent[index].1, &[("count_bucket", Value::from(*bucket))]);
    }
    assert_props(&sent[5].1, &[("count_bucket", Value::from("1"))]);
    assert_eq!(sent[6], ("design_drift_checked".to_owned(), None));
    set_analytics_reporter(None, None);
}

/// ts: design_direction_adopted carries no properties
#[test]
fn design_direction_adopted_carries_no_properties() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event("design_direction_adopted", Some(&Object::new()));
    // A route, a file count or the direction's number is stripped; the event is still kept.
    report_analytics_event(
        "design_direction_adopted",
        Some(&obj(&[("route", Value::from("/pricing")), ("files", Value::from(2.0))])),
    );
    report_analytics_event("design_direction_adopted", Some(&obj(&[("n", Value::from(2.0))])));
    let sent = events(&captured);
    assert_eq!(sent.len(), 3);
    for (event, props) in &sent {
        assert_eq!(event, "design_direction_adopted");
        assert_props(props, &[]);
    }
    set_analytics_reporter(None, None);
}

/// ts: design_app_started is sent with framework, manager and outcome
#[test]
fn design_app_started_is_sent_with_framework_manager_and_outcome() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[
            ("framework", Value::from("vite")),
            ("manager", Value::from("pnpm")),
            ("outcome", Value::from("running")),
        ])),
    );
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[
            ("framework", Value::from("next")),
            ("manager", Value::from("npm")),
            ("outcome", Value::from("crashed")),
        ])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 2);
    assert_props(
        &sent[0].1,
        &[("framework", Value::from("vite")), ("manager", Value::from("pnpm")), ("outcome", Value::from("running"))],
    );
    assert_props(
        &sent[1].1,
        &[("framework", Value::from("next")), ("manager", Value::from("npm")), ("outcome", Value::from("crashed"))],
    );
    set_analytics_reporter(None, None);
}

/// ts: design_app_started is sent without manager
#[test]
fn design_app_started_is_sent_without_manager() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[("framework", Value::from("astro")), ("outcome", Value::from("failed"))])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 1);
    assert_props(&sent[0].1, &[("framework", Value::from("astro")), ("outcome", Value::from("failed"))]);
    set_analytics_reporter(None, None);
}

/// ts: design_app_frame_added is sent with its source and device bucket
#[test]
fn design_app_frame_added_is_sent_with_its_source_and_device_bucket() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_app_frame_added",
        Some(&obj(&[("source", Value::from("person")), ("device_bucket", Value::from("phone"))])),
    );
    report_analytics_event(
        "design_app_frame_added",
        Some(&obj(&[("source", Value::from("aiden")), ("device_bucket", Value::from("desktop"))])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 2);
    assert_props(&sent[0].1, &[("source", Value::from("person")), ("device_bucket", Value::from("phone"))]);
    assert_props(&sent[1].1, &[("source", Value::from("aiden")), ("device_bucket", Value::from("desktop"))]);
    set_analytics_reporter(None, None);
}

/// ts: design_app_frame_added drops the payload for a source or device outside its lists
#[test]
fn design_app_frame_added_drops_the_payload_for_a_source_or_device_outside_its_lists() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_app_frame_added",
        Some(&obj(&[("source", Value::from("bot")), ("device_bucket", Value::from("phone"))])),
    );
    report_analytics_event(
        "design_app_frame_added",
        Some(&obj(&[("source", Value::from("person")), ("device_bucket", Value::from("watch"))])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], ("design_app_frame_added".to_owned(), None));
    assert_eq!(sent[1], ("design_app_frame_added".to_owned(), None));
    set_analytics_reporter(None, None);
}

/// ts: design_app_frame_added never carries the route, app or framework
#[test]
fn design_app_frame_added_never_carries_the_route_app_or_framework() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_analytics_event(
        "design_app_frame_added",
        Some(&obj(&[
            ("source", Value::from("aiden")),
            ("device_bucket", Value::from("laptop")),
            ("route", Value::from("/x")),
            ("appRoot", Value::from("apps/web")),
            ("framework", Value::from("next")),
        ])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 1);
    assert_props(&sent[0].1, &[("source", Value::from("aiden")), ("device_bucket", Value::from("laptop"))]);
    set_analytics_reporter(None, None);
}

/// ts: design_app_started drops an unknown framework, manager or outcome, and any other property
#[test]
fn design_app_started_drops_an_unknown_framework_manager_or_outcome_and_any_other_property() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    // A framework, manager or outcome outside the registry's lists is never kept.
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[("framework", Value::from("my-framework")), ("outcome", Value::from("running"))])),
    );
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[
            ("framework", Value::from("vite")),
            ("manager", Value::from("deno")),
            ("outcome", Value::from("running")),
        ])),
    );
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[("framework", Value::from("vite")), ("outcome", Value::from("stopped"))])),
    );
    // An app root, a script or a port is never sent.
    report_analytics_event(
        "design_app_started",
        Some(&obj(&[
            ("framework", Value::from("vite")),
            ("outcome", Value::from("running")),
            ("appRoot", Value::from("apps/web")),
            ("script", Value::from("dev")),
            ("port", Value::from(5173.0)),
        ])),
    );
    let sent = events(&captured);
    assert_eq!(sent.len(), 4);
    // A required property out of its list drops the payload; an optional one drops only itself.
    assert_eq!(sent[0], ("design_app_started".to_owned(), None));
    assert_props(&sent[1].1, &[("framework", Value::from("vite")), ("outcome", Value::from("running"))]);
    assert_eq!(sent[2], ("design_app_started".to_owned(), None));
    assert_props(&sent[3].1, &[("framework", Value::from("vite")), ("outcome", Value::from("running"))]);
    set_analytics_reporter(None, None);
}

/// ts: a message carrying design comments reports only how many, from the person's latest message
#[test]
fn a_message_carrying_design_comments_reports_only_how_many_from_the_person_s_latest_message() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    let block = |count: usize| {
        let items: Vec<Value> = (0..count)
            .map(|index| {
                json!({
                    "commentId": format!("c{index}"),
                    "note": "Make the button primary at /Users/person"
                })
            })
            .collect();
        let encoded = aiden_json::to_string(&Value::Array(items));
        format!("<attached-design-comments>\nComments the person made.\n{encoded}\n</attached-design-comments>")
    };
    let first_content = format!("Fix these\n\n{}", block(3));
    let earlier_content = block(12);
    let single_content = block(1);
    report_design_comments_sent(&[DesignCommentMessage { role: "user", content: &first_content }]);
    report_design_comments_sent(&[
        DesignCommentMessage { role: "user", content: &earlier_content },
        DesignCommentMessage { role: "assistant", content: "Done." },
        DesignCommentMessage { role: "user", content: "Thanks, nothing attached this time" },
    ]);
    report_design_comments_sent(&[DesignCommentMessage { role: "user", content: &single_content }]);
    let sent = events(&captured);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, "design_comments_sent");
    assert_props(&sent[0].1, &[("count_bucket", Value::from("2-3"))]);
    assert_eq!(sent[1].0, "design_comments_sent");
    assert_props(&sent[1].1, &[("count_bucket", Value::from("1"))]);
    set_analytics_reporter(None, None);
}

/// The analytics half of the design-comments case: the count is bucketed and zero sends nothing.
#[test]
fn design_comment_counts_are_bucketed_and_zero_sends_nothing() {
    let _seam = crate::lock_seam();
    let captured = capture_events();
    report_design_comment_count(3);
    report_design_comment_count(12);
    report_design_comment_count(1);
    report_design_comment_count(0);
    let sent = events(&captured);
    assert_eq!(sent.len(), 3);
    assert_props(&sent[0].1, &[("count_bucket", Value::from("2-3"))]);
    assert_props(&sent[1].1, &[("count_bucket", Value::from("11+"))]);
    assert_props(&sent[2].1, &[("count_bucket", Value::from("1"))]);
    set_analytics_reporter(None, None);
}
