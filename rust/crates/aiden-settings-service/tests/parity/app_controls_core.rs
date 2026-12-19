//! port-of: main/services/app-controls-core.test.ts
//!
//! The chat's stored cards are parsed in `aiden-chats` and the system prompt's guidance is written in
//! `aiden-chat-orchestration`; their halves of these cases are in those crates.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_core::SequentialIds;
use aiden_json::{Object, Value, json};
use aiden_settings_service::app_controls::{AppControlOperation, parse_app_control_operation};
use aiden_settings_service::app_controls_service::{
    AppControlContext, AppControlHost, AppControlState, AppControlsService, CommitNote, ControlOption, ModelProvider,
    NewChatModels, ReceiptStatus, StoredAppOperation, new_chat_model_choices, operations_to_value, parse_operations,
};
use aiden_settings_service::app_help::read_aiden_help;
use aiden_settings_service::app_tools::{
    AIDEN_APP_TOOL_NAMES, AidenAppTools, AppControlPanel, AppToolChat, AppToolTurn, aiden_app_tool_declarations,
    aiden_app_tool_unavailable_reason,
};
use pretty_assertions::assert_eq;

#[derive(Default)]
struct Host {
    state: RefCell<AppControlState>,
    /// The ledger as it is on disk.
    durable: RefCell<Option<Value>>,
    commits: Cell<u32>,
    crash: Cell<bool>,
    busy: Cell<bool>,
}

impl AppControlHost for Host {
    fn read(&self, _workspace_id: Option<&str>) -> Result<AppControlState, String> {
        Ok(self.state.borrow().clone())
    }
    fn commit(
        &self,
        operation: &AppControlOperation,
        context: &AppControlContext<'_>,
    ) -> Result<Option<CommitNote>, String> {
        if !(context.is_current)() {
            return Err("revoked".to_owned());
        }
        self.commits.set(self.commits.get() + 1);
        if self.crash.get() {
            return Err("interrupted publication".to_owned());
        }
        self.state.borrow_mut().settings.insert("memoryEnabled", operation.value.clone());
        Ok(None)
    }
    fn load_operations(&self) -> Result<Vec<StoredAppOperation>, String> {
        match &*self.durable.borrow() {
            Some(stored) => parse_operations(stored).ok_or_else(|| "unreadable ledger".to_owned()),
            None => Ok(Vec::new()),
        }
    }
    fn save_operations(&self, operations: &[StoredAppOperation]) -> Result<(), String> {
        *self.durable.borrow_mut() = Some(operations_to_value(operations));
        Ok(())
    }
    fn changed(&self) {}
    fn admit(&self, _operation: &AppControlOperation) -> Result<(), String> {
        if self.busy.get() { Err("Appearance is still saving".to_owned()) } else { Ok(()) }
    }
    fn now(&self) -> i64 {
        1_000_000
    }
}

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

type Service = AppControlsService<Host>;

fn service(state: AppControlState) -> Service {
    AppControlsService::new(Host { state: RefCell::new(state), ..Host::default() })
}

fn fixture() -> Service {
    service(AppControlState {
        settings: object(json!({ "memoryEnabled": true })),
        workspace: Some(object(json!({ "id": "work", "name": "Project", "memoryEnabled": true }))),
        new_chat_models: None,
    })
}

fn set(service: &Service, key: &str, value: impl Into<Value>) {
    service.host().state.borrow_mut().settings.insert(key, value.into());
}

fn memory_enabled(service: &Service) -> Value {
    service.host().state.borrow().value("memory.enabled")
}

/// A person at this computer.
const USER: AppControlContext<'static> = AppControlContext {
    actor: "user",
    workspace_id: Some("work"),
    target: "This desktop",
    human_gesture: true,
    allowed_controls: None,
    remote: false,
    is_current: &|| true,
    authorize: None,
};
const AGENT: AppControlContext<'static> =
    AppControlContext { actor: "agent", workspace_id: None, human_gesture: false, ..USER };

fn change(service: &Service, control: &str, value: impl Into<Value>, operation_id: &str) -> Value {
    json!({
        "control": control,
        "value": value.into(),
        "expectedRevision": service.host().state.borrow().revision(control),
        "operationId": operation_id,
    })
}

fn turn_memory_off(service: &Service) -> Value {
    change(service, "memory.enabled", false, "first")
}

fn status(service: &Service, operation: &Value) -> ReceiptStatus {
    service.apply(operation, &USER).unwrap().status
}

fn refusal(service: &Service, operation: &Value, context: &AppControlContext<'_>) -> String {
    service.apply(operation, context).unwrap_err()
}

/// ts: viewing controls and restoring descriptors never writes preferences
#[test]
fn viewing_controls_never_writes_preferences() {
    let service = fixture();
    let snapshot = service.snapshot("memory", &USER).unwrap();
    let rows: Vec<_> = snapshot.rows.iter().map(|row| (row.label, row.value.clone(), row.scope.as_str())).collect();
    assert_eq!(
        rows,
        [("Memory", Value::Bool(true), "This desktop"), ("Workspace memory", Value::Bool(true), "Workspace — Project"),]
    );
    assert_eq!(service.host().commits.get(), 0);
    assert_eq!(*service.host().durable.borrow(), None);
}

/// ts: a duplicate operation returns its durable result without flipping again
#[test]
fn a_duplicate_operation_returns_its_durable_result_without_flipping_again() {
    let service = fixture();
    let operation = turn_memory_off(&service);
    assert_eq!(status(&service, &operation), ReceiptStatus::Applied);
    assert_eq!(memory_enabled(&service), Value::Bool(false));
    assert_eq!(status(&service, &operation), ReceiptStatus::Applied);
    let reordered = json!({
        "operationId": operation.get("operationId").cloned().unwrap(),
        "expectedRevision": operation.get("expectedRevision").cloned().unwrap(),
        "value": false,
        "control": "memory.enabled",
    });
    assert_eq!(status(&service, &reordered), ReceiptStatus::Applied);
    assert_eq!(service.host().commits.get(), 1);
    let mut other = object(operation);
    other.insert("value", Value::Bool(true));
    assert!(refusal(&service, &Value::Object(other), &USER).contains("already used"));
}

/// ts: unknown effects retain intent and cannot run again after interrupted publication
#[test]
fn unknown_effects_retain_intent_and_cannot_run_again_after_interrupted_publication() {
    let service = fixture();
    let operation = turn_memory_off(&service);
    service.host().crash.set(true);
    assert!(refusal(&service, &operation, &USER).contains("interrupted"));
    service.host().crash.set(false);
    assert_eq!(status(&service, &operation), ReceiptStatus::OutcomeUnknown);
    assert_eq!(service.host().commits.get(), 1);
}

/// ts: a change the host can't take right now is refused before any intent is stored
#[test]
fn a_change_the_host_cannot_take_right_now_is_refused_before_any_intent_is_stored() {
    let service = fixture();
    service.host().busy.set(true);
    let operation = turn_memory_off(&service);
    assert!(refusal(&service, &operation, &USER).contains("still saving"));
    assert_eq!(service.host().commits.get(), 0);
    assert_eq!(memory_enabled(&service), Value::Bool(true));
    service.host().busy.set(false);
    // The same operation applies once the host is ready; nothing was left half-done.
    assert_eq!(status(&service, &operation), ReceiptStatus::Applied);
    assert_eq!(service.host().commits.get(), 1);
}

/// ts: stale revisions, revoked owners and read-only device grants deny effects
#[test]
fn stale_revisions_revoked_owners_and_read_only_device_grants_deny_effects() {
    let service = fixture();
    let stale = turn_memory_off(&service);
    set(&service, "memoryEnabled", false);
    assert!(refusal(&service, &stale, &USER).contains("Settings changed"));
    let read_only = AppControlContext { allowed_controls: Some(&[]), ..USER };
    assert!(refusal(&service, &turn_memory_off(&service), &read_only).contains("not authorized"));
    let revoked = AppControlContext { is_current: &|| false, ..USER };
    assert!(refusal(&service, &turn_memory_off(&service), &revoked).contains("no longer available"));
    assert_eq!(service.host().commits.get(), 0);
}

/// ts: Ask policy and enablement require a human gesture independently of workspace access
#[test]
fn ask_policy_and_enablement_require_a_human_gesture() {
    let service = fixture();
    let no_gesture = AppControlContext { human_gesture: false, ..USER };
    set(&service, "appControlPolicy", "ask");
    assert!(refusal(&service, &turn_memory_off(&service), &no_gesture).contains("confirmation"));
    set(&service, "appControlPolicy", "safe");
    set(&service, "memoryEnabled", false);
    let turn_on = change(&service, "memory.enabled", true, "first");
    assert!(refusal(&service, &turn_on, &no_gesture).contains("confirmation"));
    set(&service, "appControlPolicy", "disabled");
    let snapshot = service.snapshot("memory", &USER).unwrap();
    assert!(snapshot.rows.iter().all(|row| row.disabled_reason.is_some()));
    assert!(refusal(&service, &turn_memory_off(&service), &USER).contains("not authorized"));
}

/// ts: paired clients need current serving-owner consent even with a valid control
#[test]
fn paired_clients_need_current_serving_owner_consent_even_with_a_valid_control() {
    let service = fixture();
    let paired = AppControlContext { remote: true, ..USER };
    assert!(refusal(&service, &turn_memory_off(&service), &paired).contains("paired devices are disabled"));
    assert_eq!(service.host().commits.get(), 0);
}

/// ts: portable profile rejects executable or malformed descriptors and operations
#[test]
fn portable_profile_rejects_malformed_operations() {
    let error = |control: &str, value: Value| {
        parse_app_control_operation(
            &json!({ "control": control, "value": value, "expectedRevision": "r", "operationId": "o" }),
        )
        .unwrap_err()
    };
    assert!(error("provider.key", "secret".into()).contains("Invalid"));
    assert!(error("memory.enabled", "false".into()).contains("boolean"));
    assert!(error("appearance.mode", "script".into()).contains("Unsupported"));
}

/// ts: offline product help is bounded and cannot read arbitrary paths
#[test]
fn offline_product_help_is_bounded_and_cannot_read_arbitrary_paths() {
    let help = read_aiden_help("how-agents-work").unwrap();
    assert_eq!(help.topics.len(), 1);
    assert!(help.topics[0].text.contains("Pi"));
    assert_eq!(read_aiden_help("unknown product topic").unwrap().topics, []);
    assert!(read_aiden_help("../../secrets").unwrap_err().contains("topic"));
    assert!(read_aiden_help(&"a".repeat(257)).unwrap_err().contains("topic"));
}

/// ts: product help finds topics from everyday wording, not only exact words
#[test]
fn product_help_finds_topics_from_everyday_wording_not_only_exact_words() {
    for (query, topic) in [
        ("Turn on dark mode please", "appearance"),
        ("how do I change the text size", "appearance"),
        ("what do you remember about me", "memory"),
        ("which model am I using", "models"),
        ("can you turn on voice dictation", "voice"),
        ("set up a bot routine", "bots"),
    ] {
        assert_eq!(read_aiden_help(query).unwrap().topics.first().map(|found| found.id), Some(topic), "{query}");
    }
    // "mode" is not "model": matching is by whole word.
    assert!(!read_aiden_help("dark mode").unwrap().topics.iter().any(|topic| topic.id == "models"));
    // A miss still tells the agent which topics exist.
    assert!(read_aiden_help("unknown product topic").unwrap().available.contains(&"changing-settings"));
    let changing = read_aiden_help("changing-settings").unwrap();
    assert!(changing.topics[0].text.contains("Everything else stays in Settings"));
}

/// ts: authorization is rechecked after the durable intent and unknown policy fails closed
#[test]
fn authorization_is_rechecked_after_the_durable_intent_and_unknown_policy_fails_closed() {
    let service = fixture();
    let operation = turn_memory_off(&service);
    let checks = Cell::new(0);
    let authorize = || {
        checks.set(checks.get() + 1);
        if checks.get() == 2 { Err("authority changed".to_owned()) } else { Ok(()) }
    };
    let context = AppControlContext { authorize: Some(&authorize), ..USER };
    assert_eq!(refusal(&service, &operation, &context), "authority changed");
    assert_eq!(service.host().commits.get(), 0);
    assert_eq!(status(&service, &operation), ReceiptStatus::OutcomeUnknown);

    let legacy = fixture();
    let policy = || legacy.snapshot("memory", &USER).unwrap().policy;
    set(&legacy, "assistant", json!({ "settingsPermission": "none" }));
    assert_eq!(policy(), "disabled");
    set(&legacy, "remoteAppControlsEnabled", true);
    assert_eq!(policy(), "disabled");
    assert!(refusal(&legacy, &turn_memory_off(&legacy), &USER).contains("not authorized"));
    assert_eq!(legacy.host().commits.get(), 0);
    set(&legacy, "appControlPolicy", "safe");
    assert_eq!(policy(), "safe");

    let unknown = fixture();
    set(&unknown, "appControlPolicy", "future-policy");
    assert!(refusal(&unknown, &turn_memory_off(&unknown), &USER).contains("not authorized"));
}

fn provider(id: &str, label: &str, models: &[&str], has_key: bool, needs_key: bool) -> ModelProvider {
    ModelProvider {
        id: id.to_owned(),
        label: label.to_owned(),
        models: models.iter().map(|model| ((*model).to_owned(), None)).collect(),
        has_key,
        needs_key,
    }
}

fn choice(value: &str, label: &str) -> ControlOption {
    ControlOption { value: value.to_owned(), label: label.to_owned() }
}

/// ts: new-chat model choices list ready, visible models with pinned and recent first
#[test]
fn new_chat_model_choices_list_ready_visible_models_with_pinned_and_recent_first() {
    let choices = new_chat_model_choices(
        &[
            provider("lmstudio", "LM Studio", &["qwen3-8b", "llama-4"], false, false),
            provider("openai", "OpenAI", &["gpt-5.5"], true, true),
            provider("anthropic", "Anthropic", &["claude-x"], false, true),
        ],
        &object(json!({
            "hiddenModelsByProvider": { "lmstudio": ["llama-4"] },
            "pinnedModels": ["openai::gpt-5.5"],
            "recentModels": ["anthropic::claude-x", "lmstudio::qwen3-8b"],
        })),
    );
    assert_eq!(
        choices.options,
        [choice("openai::gpt-5.5", "OpenAI · gpt-5.5"), choice("lmstudio::qwen3-8b", "LM Studio · qwen3-8b")]
    );
    // A provider without its key is not ready; a hidden model is not offered.
    assert!(!choices.selectable.contains("anthropic::claude-x"));
}

/// ts: new-chat model choices leave out embedding and reranking models
#[test]
fn new_chat_model_choices_leave_out_embedding_and_reranking_models() {
    const EMBEDDING: &str = "text-embedding-nomic-embed-text-v1.5";
    let mut custom = provider("custom", "Custom", &["chat-a", EMBEDDING, "bge-reranker-v2-m3"], true, true);
    custom.models.push(("vision-x".to_owned(), Some("image".to_owned())));
    let choices = new_chat_model_choices(&[custom], &Object::new());
    assert_eq!(choices.selectable.iter().collect::<Vec<_>>(), ["custom::chat-a"]);
    assert_eq!(choices.options, [choice("custom::chat-a", "Custom · chat-a")]);
    // And the control refuses one even when asked by value.
    let service = service(AppControlState {
        settings: object(json!({ "appControlPolicy": "safe" })),
        workspace: None,
        new_chat_models: Some(choices),
    });
    let embed = change(&service, "models.newChat", format!("custom::{EMBEDDING}"), "op-embed");
    assert!(refusal(&service, &embed, &USER).contains("not available for new chats"));
    assert_eq!(service.host().commits.get(), 0);
}

/// ts: theme and new-chat model controls: custom colors need a click, unknown models are refused, phones never see them
#[test]
fn custom_colors_need_a_click_unknown_models_are_refused_and_phones_never_see_either() {
    let mut appearance = object(aiden_theme::normalize(&Value::Null).to_value());
    let mut light = object(appearance.get("light").cloned().unwrap());
    light.insert("preset", "custom".into());
    light.insert("accent", "#123456".into());
    appearance.insert("light", Value::Object(light));
    let service = service(AppControlState {
        settings: object(json!({
            "appControlPolicy": "safe",
            "lastProviderId": "lmstudio",
            "lastModel": "qwen3-8b",
            "appearance": Value::Object(appearance),
        })),
        workspace: None,
        new_chat_models: Some(NewChatModels {
            options: vec![choice("lmstudio::qwen3-8b", "LM Studio · qwen3-8b")],
            selectable: ["lmstudio::qwen3-8b".to_owned()].into(),
        }),
    });
    let rows = service.snapshot("appearance", &AGENT).unwrap().rows;
    let theme = rows.iter().find(|row| row.id == "appearance.theme").unwrap();
    assert_eq!(theme.value, Value::from("custom"));
    assert!(theme.options.iter().flatten().any(|option| option.value == "moss"));
    let moss = change(&service, "appearance.theme", "moss", "t");
    assert!(refusal(&service, &moss, &AGENT).contains("foreground confirmation"));
    assert_eq!(service.snapshot("models", &AGENT).unwrap().rows[0].value, Value::from("lmstudio::qwen3-8b"));
    let unknown = change(&service, "models.newChat", "openai::nope", "m");
    assert!(refusal(&service, &unknown, &AGENT).contains("not available for new chats"));
    assert_eq!(service.host().commits.get(), 0);
    // Paired phones reject cards with rows they do not know, so they get the v1 rows only.
    let phone = AppControlContext { remote: true, ..AGENT };
    let ids = |topic| service.snapshot(topic, &phone).unwrap().rows.iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(ids("appearance"), ["appearance.mode", "appearance.chatWidth", "appearance.reduceMotion"]);
    assert_eq!(ids("models"), Vec::<&str>::new());
}

#[derive(Default)]
struct Chat {
    panels: Rc<RefCell<Vec<AppControlPanel>>>,
    opened: RefCell<Vec<String>>,
}

impl AppToolChat for Chat {
    fn present(&self, panel: AppControlPanel) -> Result<(), String> {
        self.panels.borrow_mut().push(panel);
        Ok(())
    }
    fn open(&self, destination: &str) -> Result<Value, String> {
        self.opened.borrow_mut().push(destination.to_owned());
        Ok(json!({ "status": "opened", "destination": destination }))
    }
}

const HERE: AppToolTurn = AppToolTurn { live_state: true, can_open: true };
const PAIRED: AppToolTurn = AppToolTurn { live_state: false, can_open: false };

fn call(service: &Service, chat: &Chat, turn: AppToolTurn, name: &str, args: &Value) -> Result<Value, String> {
    let context = AppControlContext { workspace_id: Some("work"), ..AGENT };
    AidenAppTools { service, context, turn, chat, ids: &SequentialIds::new(7, 0) }.execute(name, args)
}

/// ts: a chat declares the same app tools on this computer and from a paired device
#[test]
fn a_chat_declares_the_same_app_tools_on_this_computer_and_from_a_paired_device() {
    // The declaration takes no turn, so it cannot differ between the two.
    let names: Vec<&str> = aiden_app_tool_declarations().iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["aiden_help", "aiden_get_state", "aiden_show_controls", "aiden_open", "aiden_set_preference"]);
    assert_eq!(names, AIDEN_APP_TOOL_NAMES);
}

/// ts: from a paired device, settings reads, changes and other panels are refused before they run
#[test]
fn from_a_paired_device_settings_reads_changes_and_other_panels_are_refused_before_they_run() {
    let service = fixture();
    let chat = Chat::default();
    let memory = json!({ "topic": "memory" });
    let models = json!({ "topic": "models" });
    let refused = |name: &str, args: &Value| call(&service, &chat, PAIRED, name, args).unwrap_err();
    assert!(
        refused("aiden_set_preference", &turn_memory_off(&service))
            .contains("not available in this turn: the request came from a paired device")
    );
    assert!(refused("aiden_get_state", &memory).contains("paired device"));
    assert!(refused("aiden_open", &json!({ "destination": "memory" })).contains("paired device"));
    assert!(refused("aiden_show_controls", &models).contains("only these panels"));
    assert_eq!(service.host().commits.get(), 0);
    assert_eq!(chat.panels.borrow().len(), 0);
    // A panel phones show still works.
    call(&service, &chat, PAIRED, "aiden_show_controls", &memory).unwrap();
    assert_eq!(chat.panels.borrow().iter().map(|panel| panel.topic.as_str()).collect::<Vec<_>>(), ["memory"]);
    // The host refuses the same calls with the same reason before they reach a tool.
    let reason = |name: &str, args: &Value| aiden_app_tool_unavailable_reason(name, args, PAIRED);
    assert!(reason("aiden_set_preference", &Value::Null).unwrap().contains("paired device"));
    assert!(reason("aiden_show_controls", &models).unwrap().contains("memory"));
    assert_eq!(reason("aiden_show_controls", &memory), None);
    assert_eq!(reason("aiden_help", &json!({ "query": "x" })), None);
    assert_eq!(reason("read_file", &Value::Null), None);
}

/// ts: on this computer every app tool runs, and aiden_open needs a window that asked
#[test]
fn on_this_computer_every_app_tool_runs_and_aiden_open_needs_a_window_that_asked() {
    let service = fixture();
    let chat = Chat::default();
    let result = call(&service, &chat, HERE, "aiden_set_preference", &turn_memory_off(&service)).unwrap();
    assert_eq!(result.get("status").and_then(Value::as_str), Some("applied"));
    assert_eq!(service.host().commits.get(), 1);
    call(&service, &chat, HERE, "aiden_open", &json!({ "destination": "memory" })).unwrap();
    assert_eq!(*chat.opened.borrow(), ["memory"]);
    let state = call(&service, &chat, HERE, "aiden_get_state", &json!({ "topic": "memory" })).unwrap();
    assert_eq!(state.get("title").and_then(Value::as_str), Some("Memory"));
    let models = json!({ "topic": "models" });
    for name in ["aiden_get_state", "aiden_set_preference", "aiden_show_controls"] {
        assert_eq!(aiden_app_tool_unavailable_reason(name, &models, HERE), None);
    }
    let no_window = AppToolTurn { live_state: true, can_open: false };
    let reason = aiden_app_tool_unavailable_reason("aiden_open", &Value::Null, no_window);
    assert!(reason.unwrap().contains("no Aiden window asked"));
}
