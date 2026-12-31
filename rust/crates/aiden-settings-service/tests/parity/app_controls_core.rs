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
use aiden_settings_service::appearance::check_appearance_control;
use pretty_assertions::assert_eq;

#[derive(Default)]
struct Host {
    state: RefCell<AppControlState>,
    /// The ledger as it is on disk.
    durable: RefCell<Option<Value>>,
    commits: Cell<u32>,
    crash: Cell<bool>,
    busy: Cell<bool>,
    /// Checks a look before it is written down, as the app does.
    checks_looks: Cell<bool>,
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
        let mut state = self.state.borrow_mut();
        if operation.control.starts_with("appearance.") {
            state.settings = committed(&state.settings, operation);
        } else {
            state.settings.insert("memoryEnabled", operation.value.clone());
        }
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
    fn admit(&self, operation: &AppControlOperation) -> Result<(), String> {
        if self.checks_looks.get() {
            let settings = &self.state.borrow().settings;
            check_appearance_control(settings, &operation.control, &operation.value)?;
        }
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
        ..AppControlState::default()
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

/// The settings after `operation`; `config_store_core.rs` tests the real store.
fn committed(settings: &Object, operation: &AppControlOperation) -> Object {
    let mut appearance = object(aiden_theme::normalize(settings.get("appearance").unwrap_or(&Value::Null)).to_value());
    let field = operation.control.strip_prefix("appearance.").unwrap();
    let text = operation.value.as_str();
    if let ("theme", Some(preset)) = (field, text.and_then(aiden_theme::PresetId::parse)) {
        for scheme in [aiden_theme::Scheme::Light, aiden_theme::Scheme::Dark] {
            let key = if scheme == aiden_theme::Scheme::Light { "light" } else { "dark" };
            appearance.insert(key, aiden_theme::preset_variant(preset, scheme).to_value());
        }
    } else if let Some((scheme, field)) = field.split_once('.') {
        let mut variant = object(appearance.get(scheme).cloned().unwrap());
        if text.is_some_and(|text| text.starts_with('#')) {
            variant.insert("preset", "custom".into());
        }
        variant.insert(field, operation.value.clone());
        appearance.insert(scheme, Value::Object(variant));
    } else {
        let number = text.and_then(|text| text.parse::<f64>().ok());
        appearance.insert(field, number.map_or_else(|| operation.value.clone(), Value::from));
    }
    let mut out = settings.clone();
    out.insert("appearance", Value::Object(appearance));
    out
}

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

/// main v0.74 rewrote five topics (`resources/aiden-help/manifest.json`). Every Settings page a topic
/// names is one this app's Settings has, and what chat can do now is not denied any more.
#[test]
fn the_help_names_pages_that_exist_and_what_chat_can_change_now() {
    use aiden_settings_core::search_rows::SETTINGS_ROWS;
    use aiden_settings_core::section::{SETTINGS_PAGES, SETTINGS_SECTIONS, settings_tab_label};
    let names: Vec<&str> = SETTINGS_SECTIONS
        .iter()
        .flat_map(|section| [section.destination().title, settings_tab_label(*section)])
        .chain(SETTINGS_PAGES.iter().map(|page| page.title))
        .chain(SETTINGS_ROWS.iter().map(|row| row.group))
        .chain(["What Aiden remembers"]) // a group of the Memory page (features/settings/src/memory.rs)
        .collect();
    let topics = read_aiden_help("no such topic").unwrap().available;
    let mut pages = 0;
    for id in topics {
        let help = read_aiden_help(id).unwrap();
        for path in help.topics[0].text.split("Settings → ").skip(1) {
            let path = path.split(['.', ';', ',', '(', ')', ':']).next().unwrap();
            for page in path.split(" → ") {
                assert!(names.iter().any(|name| page.starts_with(name)), "{id}: Settings has no {page:?}");
                pages += 1;
            }
        }
    }
    assert!(pages >= 10, "{pages}");
    let text = |id| read_aiden_help(id).unwrap().topics[0].text;
    for (topic, said) in [
        ("appearance", "Aiden can change the color mode (System, Light or Dark), theme presets, custom light/dark"),
        ("changing-settings", "1-click confirmation cards for MCP connectors, custom providers"),
        ("models", "custom provider proposal card"),
        ("voice", "Aiden can read replies aloud"),
        ("bots", "Settings → Devices & Bots → Bots → Messaging"),
    ] {
        assert!(text(topic).contains(said), "{topic}");
    }
    assert!(!text("models").contains("cannot add providers"));
    assert!(!text("voice").contains("not changed from chat"));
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
        new_chat_models: Some(choices),
        ..AppControlState::default()
    });
    let embed = change(&service, "models.newChat", format!("custom::{EMBEDDING}"), "op-embed");
    assert!(refusal(&service, &embed, &USER).contains("not available for new chats"));
    assert_eq!(service.host().commits.get(), 0);
}

fn custom_light_state() -> AppControlState {
    let mut appearance = object(aiden_theme::normalize(&Value::Null).to_value());
    let mut light = object(appearance.get("light").cloned().unwrap());
    light.insert("preset", "custom".into());
    light.insert("accent", "#123456".into());
    appearance.insert("light", Value::Object(light));
    AppControlState {
        settings: object(json!({
            "appControlPolicy": "safe",
            "lastProviderId": "lmstudio",
            "lastModel": "qwen3-8b",
            "appearance": Value::Object(appearance),
        })),
        new_chat_models: Some(NewChatModels {
            options: vec![choice("lmstudio::qwen3-8b", "LM Studio · qwen3-8b")],
            selectable: ["lmstudio::qwen3-8b".to_owned()].into(),
        }),
        ..AppControlState::default()
    }
}

/// ts: theme, custom colors, appearance studio, and new-chat model controls work freely on desktop while phones stay on v1 rows
/// rust-only: a case main had until v0.75.0, "theme and new-chat model controls: custom colors need a click, unknown models are refused, phones never see them"
///
/// main renamed and rewrote this case (`app-controls-core.test.ts:376`): the color rows are on the
/// card, so a preset over custom colors, a color, a size and a switch all apply without a click.
#[test]
fn appearance_controls_apply_freely_here_unknown_models_are_refused_and_phones_stay_on_the_first_rows() {
    let service = service(custom_light_state());
    let row = |id: &str| {
        let topic = aiden_settings_service::app_controls::topic_for_app_control(id);
        service.snapshot(topic, &AGENT).unwrap().rows.into_iter().find(|row| row.id == id).unwrap()
    };
    let theme = row("appearance.theme");
    assert_eq!(theme.value, Value::from("custom"));
    assert!(theme.options.iter().flatten().any(|option| option.value == "moss"));
    let apply = |control: &str, value: Value, id: &str| {
        let operation = change(&service, control, value, id);
        let receipt = service.apply(&operation, &AGENT).unwrap();
        assert_eq!(receipt.status, ReceiptStatus::Applied, "{control}");
        receipt.value
    };
    apply("appearance.theme", "moss".into(), "t-preset");
    assert_eq!(row("appearance.theme").value, Value::from("moss"));
    assert!(row("appearance.dark.accent").color);
    assert_eq!(apply("appearance.dark.accent", "#FF6600".into(), "t-color"), Value::from("#ff6600"));
    assert_eq!(row("appearance.theme").value, Value::from("custom"), "a color of your own is a custom theme");
    apply("appearance.uiFontSize", "16".into(), "t-font");
    apply("appearance.light.translucentSidebar", false.into(), "t-sidebar");
    assert_eq!(service.host().commits.get(), 4);

    assert_eq!(service.snapshot("models", &AGENT).unwrap().rows[0].value, Value::from("lmstudio::qwen3-8b"));
    let unknown = change(&service, "models.newChat", "openai::nope", "m");
    assert!(refusal(&service, &unknown, &AGENT).contains("not available for new chats"));
    assert_eq!(service.host().commits.get(), 4);
    // Paired phones reject cards with rows they do not know, so they get the v1 rows only.
    let phone = AppControlContext { remote: true, ..AGENT };
    let ids = |topic| service.snapshot(topic, &phone).unwrap().rows.iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(ids("appearance"), ["appearance.mode", "appearance.chatWidth", "appearance.reduceMotion"]);
    assert_eq!(ids("appearance-details"), Vec::<&str>::new());
    assert_eq!(ids("models"), Vec::<&str>::new());
}

/// rust-only: main writes the change down first, so a color the theme refuses stays an unknown outcome
/// for good and counts against the history's limit (`app-controls-core.ts:577-630`).
#[test]
fn a_color_nobody_could_read_is_refused_and_leaves_no_operation_behind() {
    let service = service(custom_light_state());
    service.host().checks_looks.set(true);
    let white = change(&service, "appearance.light.foreground", "#ffffff", "white-on-white");
    for _ in 0..2 {
        assert!(refusal(&service, &white, &USER).to_lowercase().contains("contrast"));
    }
    assert_eq!(service.host().commits.get(), 0);
    assert_eq!(*service.host().durable.borrow(), None, "nothing to check again, and nothing kept");
}

/// `parseAppControlOperation` (`app-controls.ts:330`): the value comes back as it is saved.
#[test]
fn a_value_is_checked_and_comes_back_as_it_is_saved() {
    let parse = |control: &str, value: Value| {
        parse_app_control_operation(
            &json!({ "control": control, "value": value, "expectedRevision": "r", "operationId": "o" }),
        )
        .map(|operation| operation.value)
    };
    assert_eq!(parse("appearance.dark.accent", " #3B82F6 ".into()), Ok("#3b82f6".into()));
    assert_eq!(parse("appearance.light.contrast", " 007 ".into()), Ok("7".into()));
    assert!(parse("appearance.dark.accent", "red".into()).unwrap_err().contains("hex color"));
    assert!(parse("appearance.dark.accent", "#fff".into()).unwrap_err().contains("hex color"));
    assert!(parse("appearance.uiFontSize", "30".into()).unwrap_err().contains("integer from 12 to 18"));
    assert!(parse("appearance.uiFontSize", "1e1".into()).unwrap_err().contains("integer from 12 to 18"));
    assert!(parse("appearance.pointerCursors", "true".into()).unwrap_err().contains("boolean"));
    assert!(parse("appearance.workDetails", "all".into()).unwrap_err().contains("Unsupported"));
}

/// `app-controls-core.ts:593`: only a computer with a Dock has the Dock icon row.
#[test]
fn the_dock_icon_is_offered_only_where_there_is_a_dock() {
    let service = service(custom_light_state());
    let rows = service.snapshot("appearance-details", &USER).unwrap().rows;
    assert!(rows.iter().all(|row| row.id != "appearance.dockIcon"));
    let change = change(&service, "appearance.dockIcon", "monochrome", "dock");
    assert!(refusal(&service, &change, &USER).contains("only available on macOS"));
    service.host().state.borrow_mut().dock_icon = true;
    assert_eq!(status(&service, &change), ReceiptStatus::Applied);
}

/// A change saved by Electron v0.74 stays in the ledger both apps share.
#[test]
fn a_ledger_with_the_newer_controls_is_read() {
    let service = service(custom_light_state());
    let operation = change(&service, "appearance.dark.accent", "#ff6600", "t-color");
    service.apply(&operation, &USER).unwrap();
    let ledger = service.host().durable.borrow().clone().unwrap();
    assert_eq!(parse_operations(&ledger).unwrap()[0].operation.control, "appearance.dark.accent");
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

/// ts: aiden_set_preference shows a one-step confirmation card when enabling a capability or under Ask policy
#[test]
fn a_change_that_needs_a_click_shows_its_card_in_the_same_call() {
    let service = fixture();
    let chat = Chat::default();
    let ask = |operation: &Value| call(&service, &chat, HERE, "aiden_set_preference", operation);
    set(&service, "memoryEnabled", false);
    let shown = ask(&change(&service, "memory.enabled", true, "op-enable")).unwrap();
    assert_eq!(
        shown,
        json!({
            "status": "foreground_required",
            "panelShown": true,
            "control": "memory.enabled",
            "requestedValue": true,
            "reason": "Enabling this capability requires a foreground click. Shown the control card for one-click confirmation.",
        })
    );
    {
        let panels = chat.panels.borrow();
        assert_eq!((panels.len(), panels[0].topic.as_str()), (1, "memory"));
        assert_eq!(panels[0].fallback, "Memory — This desktop. Click the control to confirm this change.");
    }
    // Ask every time: how Aiden looks needs the click too, on the card that has the control.
    set(&service, "appControlPolicy", "ask");
    let shown = ask(&change(&service, "appearance.pointerCursors", true, "op-cursor")).unwrap();
    assert!(shown.get("reason").and_then(Value::as_str).unwrap().contains("Ask every time"));
    assert_eq!(chat.panels.borrow()[1].topic, "appearance-details");
    // Nothing to click: the value is already so, or the policy allows no change at all.
    assert!(ask(&change(&service, "memory.enabled", false, "op-same")).unwrap_err().contains("confirmation"));
    set(&service, "appControlPolicy", "disabled");
    assert!(ask(&change(&service, "memory.enabled", true, "op-off")).unwrap_err().contains("not authorized"));
    assert_eq!(chat.panels.borrow().len(), 2);
    assert_eq!(service.host().commits.get(), 0);
}
