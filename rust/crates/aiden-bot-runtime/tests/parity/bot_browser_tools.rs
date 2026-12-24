//! port-of: main/services/bot-runtime/bot-browser-tools.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_bot_runtime::bot_browser_tools::{
    BOT_BROWSER_GUIDANCE, BotBrowser, BotBrowserDeps, BotBrowserTurn, bot_browser_owner_missing, create_bot_browser,
    withheld_until_disclosed,
};
use aiden_bot_runtime::bot_browser_types::{
    BotBrowserCommandContext, BotBrowserOwner, BotBrowserService, BrowserFieldProbe, BrowserProbeTarget,
};
use aiden_bot_runtime::bot_tool_policy::{
    BotToolAuthority, BotToolFacts, BotToolTurn, BotToolVerdict, bot_ingress_allows_tool, bot_tool_verdict,
};
use aiden_bot_runtime::tools::{BotToolCallCheck, BotToolCandidate, BotToolReplay, result_text, to_aiden_object};
use aiden_bots::rules::classify::{BotClassifiableAction, BrowserField};
use aiden_browser::credential_boundary::{
    BROWSER_STATE_SELECTOR_REFUSED, BROWSER_VALUE_SELECTOR_REFUSED, BROWSER_XPATH_SELECTOR_REFUSED,
};
use aiden_browser::policies::BrowserApprovalTarget;
use aiden_browser::tools::BrowserToolCommandResult;
use aiden_browser::types::{
    BrowserAgentAccessOverride, BrowserAppearance, BrowserDefaults, BrowserHeldForPerson, BrowserHoldReason,
    BrowserImage, BrowserSnapshot, BrowserState, BrowserTab, BrowserViewport, built_in_browser_profiles,
};
use base64::Engine as _;
use serde_json::{Value, json};

const BOT: &str = "bot-1";
const WORKSPACE: &str = "bot-home-1";
const SLACK: &str = "https://app.slack.com/client/T1/C2";

fn composer_probe() -> BrowserFieldProbe {
    BrowserFieldProbe {
        tag: Some("div".to_owned()),
        input_type: None,
        autocomplete: None,
        role: Some("textbox".to_owned()),
        accessible_name: Some("Message #general".to_owned()),
        form_action_host: None,
    }
}

fn classifier_composer() -> BrowserField {
    BrowserField {
        tag: Some("div".to_owned()),
        input_type: None,
        autocomplete: None,
        role: Some("textbox".to_owned()),
        accessible_name: Some("Message #general".to_owned()),
        form_action_host: None,
    }
}

fn tab(workspace_id: &str, bot_id: &str, id: &str, url: &str) -> BrowserTab {
    BrowserTab {
        presentation_chat_id: None,
        selected_in_chat: None,
        id: id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        profile_id: format!("bot:{bot_id}"),
        url: url.to_owned(),
        title: id.to_owned(),
        favicon: None,
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport::default(),
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        grabbing: None,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: Some(true),
        held_for_person: None,
    }
}

fn window_owner() -> BotBrowserOwner {
    BotBrowserOwner::new(1, "document-1")
}

struct ServiceState {
    tabs: Vec<BrowserTab>,
    document: u64,
    control: u64,
    owner: Option<BotBrowserOwner>,
    probe: Option<BrowserFieldProbe>,
    probes: usize,
    commands: Vec<(Value, BotBrowserCommandContext)>,
    transfers: Vec<BotBrowserOwner>,
    closed: Vec<String>,
    during_command: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Service {
    state: Mutex<ServiceState>,
}

impl Service {
    fn browser_state(&self, workspace_id: &str) -> BrowserState {
        let state = self.state.lock().unwrap();
        BrowserState {
            workspace_id: workspace_id.to_owned(),
            revision: 1,
            tabs: state.tabs.clone(),
            active_tab_id: state.tabs.first().map(|tab| tab.id.clone()),
            selected_tab_id_by_chat: None,
            profiles: built_in_browser_profiles(),
            defaults: BrowserDefaults::default(),
            agent_access_override: BrowserAgentAccessOverride::Inherit,
            agent_access_allowed: true,
            history: Vec::new(),
            servers: Vec::new(),
        }
    }
}

#[async_trait::async_trait]
impl BotBrowserService for Service {
    fn hold(&self, _: &str, _: &str, _: &str, _: aiden_browser::types::BrowserHoldReason, _: bool) {
        unreachable!("no tab is held here")
    }
    fn release(&self, _: &str, _: &str) {
        unreachable!("no tab is held here")
    }
    fn get_state(&self, workspace_id: &str) -> BrowserState {
        self.browser_state(workspace_id)
    }

    fn get_bot_state(&self, workspace_id: &str) -> BrowserState {
        self.browser_state(workspace_id)
    }

    async fn command(
        &self,
        workspace_id: &str,
        command: Value,
        context: BotBrowserCommandContext,
    ) -> Result<BrowserToolCommandResult, String> {
        let during = self.state.lock().unwrap().during_command.clone();
        if let Some(during) = during {
            during();
        }
        if let Some(before_effect) = &context.before_effect {
            before_effect().map_err(|error| error.message().to_owned())?;
        }
        let shot_number = {
            let mut state = self.state.lock().unwrap();
            state.commands.push((command.clone(), context));
            state.commands.len()
        };
        if command.get("action").and_then(Value::as_str) != Some("snapshot") {
            return Ok(BrowserToolCommandResult::state(self.browser_state(workspace_id)));
        }
        let data = base64::engine::general_purpose::STANDARD.encode(format!("screenshot-{shot_number}").as_bytes());
        let snapshot_tab = self.state.lock().unwrap().tabs.first().cloned().expect("a tab to snapshot");
        let snapshot = BrowserSnapshot {
            tab: snapshot_tab,
            text: "Inbox".to_owned(),
            elements: Vec::new(),
            image: Some(BrowserImage { data, mime_type: "image/png".to_owned(), width: 1280, height: 720 }),
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree: None,
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        };
        Ok(BrowserToolCommandResult {
            state: self.browser_state(workspace_id),
            tab_id: None,
            value: None,
            snapshot: Some(snapshot),
            recording: None,
        })
    }

    fn get_approval_target(&self, workspace_id: &str, tab_id: Option<&str>) -> BrowserApprovalTarget {
        let state = self.state.lock().unwrap();
        let target = tab_id
            .and_then(|id| state.tabs.iter().find(|tab| tab.id == id))
            .or_else(|| state.tabs.first())
            .expect("a tab");
        BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: target.id.clone(),
            url: target.url.clone(),
            document_revision: format!("doc:{}", state.document),
            control_revision: state.control,
        }
    }

    fn has_owner(&self, _workspace_id: &str) -> bool {
        self.state.lock().unwrap().owner.is_some()
    }

    fn transfer_owner(&self, _workspace_id: &str, owner: BotBrowserOwner) {
        let mut state = self.state.lock().unwrap();
        state.owner = Some(owner.clone());
        state.transfers.push(owner);
    }

    async fn probe_agent_target(
        &self,
        _workspace_id: &str,
        _tab_id: &str,
        _target: BrowserProbeTarget,
    ) -> Result<Option<BrowserFieldProbe>, String> {
        let mut state = self.state.lock().unwrap();
        state.probes += 1;
        Ok(state.probe.clone())
    }

    fn close_bot_tabs(&self, bot_id: &str) {
        self.state.lock().unwrap().closed.push(bot_id.to_owned());
    }
}

struct FakeBrowser {
    bot_id: String,
    workspace_id: String,
    service: Arc<Service>,
    browser: BotBrowser,
}

fn fake_browser_with(
    bot_id: &str,
    workspace_id: &str,
    owned: bool,
    mint_window: Option<BotBrowserOwner>,
) -> FakeBrowser {
    let service = Arc::new(Service {
        state: Mutex::new(ServiceState {
            tabs: vec![
                tab(workspace_id, bot_id, "slack", SLACK),
                tab(workspace_id, bot_id, "shop", "https://shop.example.com/checkout"),
            ],
            document: 1,
            control: 0,
            owner: owned.then(window_owner),
            probe: Some(composer_probe()),
            probes: 0,
            commands: Vec::new(),
            transfers: Vec::new(),
            closed: Vec::new(),
            during_command: None,
        }),
    });
    let loader_service = Arc::clone(&service);
    let browser = create_bot_browser(BotBrowserDeps {
        service: Arc::new(move || {
            let service = Arc::clone(&loader_service);
            Box::pin(async move { Ok(service as Arc<dyn BotBrowserService>) })
        }),
        mint_owner: Arc::new(move || mint_window.clone()),
    });
    FakeBrowser { bot_id: bot_id.to_owned(), workspace_id: workspace_id.to_owned(), service, browser }
}

fn fake_browser(bot_id: &str, workspace_id: &str) -> FakeBrowser {
    fake_browser_with(bot_id, workspace_id, true, Some(window_owner()))
}

fn turn(workspace_id: &str) -> BotBrowserTurn {
    BotBrowserTurn {
        workspace_id: workspace_id.to_owned(),
        chat_id: "chat-1".to_owned(),
        generation_id: "gen-1".to_owned(),
        supports_images: true,
        bot_name: "Ada".to_owned(),
    }
}

impl FakeBrowser {
    async fn candidates(&self) -> Vec<BotToolCandidate> {
        self.browser.candidates(&self.bot_id, turn(&self.workspace_id)).await.unwrap()
    }

    fn commands(&self) -> Vec<(Value, BotBrowserCommandContext)> {
        self.service.state.lock().unwrap().commands.clone()
    }

    fn command_count(&self) -> usize {
        self.service.state.lock().unwrap().commands.len()
    }

    fn transfers(&self) -> Vec<(u64, String)> {
        self.service.state.lock().unwrap().transfers.iter().map(|owner| (owner.id, owner.document_id.clone())).collect()
    }

    fn closed(&self) -> Vec<String> {
        self.service.state.lock().unwrap().closed.clone()
    }

    fn probes(&self) -> usize {
        self.service.state.lock().unwrap().probes
    }

    fn set_probe(&self, probe: Option<BrowserFieldProbe>) {
        self.service.state.lock().unwrap().probe = probe;
    }

    fn set_tab_held(&self, tab_id: &str, reason: Option<BrowserHoldReason>) {
        let mut state = self.service.state.lock().unwrap();
        let tab = state.tabs.iter_mut().find(|tab| tab.id == tab_id).expect("tab");
        tab.held_for_person = reason.map(|reason| BrowserHeldForPerson { reason });
    }

    fn navigate(&self) {
        self.service.state.lock().unwrap().document += 1;
    }

    fn take_over(&self) {
        self.service.state.lock().unwrap().control += 1;
    }

    fn during_command(&self, next: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.service.state.lock().unwrap().during_command = next;
    }
}

fn tool_named(candidates: &[BotToolCandidate], name: &str) -> Arc<dyn AgentTool> {
    candidates
        .iter()
        .find(|candidate| candidate.tool.name() == name)
        .unwrap_or_else(|| panic!("missing tool {name}"))
        .tool
        .clone()
}

async fn execute(tool: &Arc<dyn AgentTool>, call_id: &str, args: Value) -> Result<AgentToolResult, ToolFailure> {
    tool.execute(call_id, to_aiden_object(args), CancelSignal::new(), ToolUpdates::new()).await
}

async fn summary_for(fake: &FakeBrowser, tool_name: &str, call_id: &str, args: Value) -> String {
    let live = fake
        .browser
        .approval_for(&fake.bot_id, tool_name, &BotToolCallCheck::new(call_id, args, None))
        .await
        .unwrap()
        .unwrap();
    live.approval.expect("approval requirement").summary
}

async fn approve_browser_call(fake: &FakeBrowser, tool_name: &str, call_id: &str, args: &Value) {
    let live = fake
        .browser
        .approval_for(&fake.bot_id, tool_name, &BotToolCallCheck::new(call_id, args.clone(), None))
        .await
        .unwrap()
        .unwrap();
    let approval = live.approval.expect("approval requirement");
    (approval.on_allow.expect("onAllow"))().unwrap();
}

/// ts: a Bot's browser offers its gateway and the browser tools, without page scripts or recording
#[tokio::test]
async fn a_bots_browser_offers_its_gateway_and_the_browser_tools_without_page_scripts_or_recording() {
    let fake = fake_browser(BOT, WORKSPACE);
    let candidates = fake.candidates().await;
    let names: Vec<&str> = candidates.iter().map(|candidate| candidate.tool.name()).collect();
    assert_eq!(
        names,
        vec![
            "browser",
            "browser_status",
            "browser_open",
            "browser_close",
            "browser_navigate",
            "browser_resize",
            "browser_set_appearance",
            "browser_snapshot",
            "browser_click",
            "browser_type",
            "browser_press",
            "browser_scroll",
            "browser_wait_for",
        ]
    );
    let mut safe: Vec<&str> = candidates
        .iter()
        .filter(|candidate| candidate.replay == Some(BotToolReplay::Safe))
        .map(|candidate| candidate.tool.name())
        .collect();
    safe.sort();
    assert_eq!(safe, vec!["browser", "browser_snapshot", "browser_status"]);
}

/// ts: the gateway explains the browser and lists the Bot's tabs, marking the ones the person is using
#[tokio::test]
async fn the_gateway_explains_the_browser_and_lists_the_bots_tabs_marking_the_ones_the_person_is_using() {
    let fake = fake_browser(BOT, WORKSPACE);
    fake.set_tab_held("shop", Some(BrowserHoldReason::SignIn));
    let candidates = fake.candidates().await;
    let gateway = tool_named(&candidates, "browser");
    let text = result_text(&execute(&gateway, "gateway-1", json!({})).await.unwrap());
    assert!(text.starts_with(BOT_BROWSER_GUIDANCE));
    let listing: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
    let rows: Vec<(String, String, bool)> = listing["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["tabId"].as_str().unwrap().to_owned(),
                entry["url"].as_str().unwrap().to_owned(),
                entry["usedByThePerson"].as_bool() == Some(true),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![("slack".to_owned(), SLACK.to_owned(), false), ("shop".to_owned(), String::new(), true),],
        "a tab the person is using shows no address while they use it"
    );
    assert!(!text.contains("checkout"));
}

/// ts: with no window to show it in, the Bot is told to ask the person to open Aiden; a window that appears owns it
#[tokio::test]
async fn with_no_window_to_show_it_in_the_bot_is_told_to_ask_the_person_to_open_aiden_a_window_that_appears_owns_it() {
    let closed_app = fake_browser_with("bot-closed", "bot-home-closed", false, None);
    let candidates = closed_app.candidates().await;
    let gateway = tool_named(&candidates, "browser");
    let error = execute(&gateway, "gateway-1", json!({})).await.unwrap_err();
    assert_eq!(error.0, bot_browser_owner_missing("Ada"));
    assert_eq!(closed_app.transfers().len(), 0);

    let open = fake_browser_with("bot-open", "bot-home-open", false, Some(window_owner()));
    let candidates = open.candidates().await;
    let gateway = tool_named(&candidates, "browser");
    execute(&gateway, "gateway-1", json!({})).await.unwrap();
    assert_eq!(open.transfers(), vec![(1, "document-1".to_owned())]);
}

/// ts: a click runs only under the person's approval of that exact call, on the tab and page they saw
#[tokio::test]
async fn a_click_runs_only_under_the_persons_approval_of_that_exact_call_on_the_tab_and_page_they_saw() {
    let fake = fake_browser(BOT, WORKSPACE);
    let candidates = fake.candidates().await;
    let click = tool_named(&candidates, "browser_click");
    let args = json!({ "locator": "getByRole('button', { name: 'Send' })" });

    let error = execute(&click, "call-0", args.clone()).await.unwrap_err();
    assert!(error.0.contains("needs the person's approval"), "{}", error.0);
    assert_eq!(fake.command_count(), 0, "an unapproved click never reaches the page");

    let live = fake
        .browser
        .approval_for(BOT, "browser_click", &BotToolCallCheck::new("call-1", args.clone(), None))
        .await
        .unwrap()
        .unwrap();
    let approval = live.approval.clone().expect("approval");
    assert_eq!(approval.summary, format!("Click getByRole('button', {{ name: 'Send' }}) in its browser\n{SLACK}"));
    assert_eq!(
        live.action,
        Some(BotClassifiableAction::Browser {
            tool: "browser_click".to_owned(),
            url: Some(SLACK.to_owned()),
            locator: Some("getByRole('button', { name: 'Send' })".to_owned()),
            selector: None,
            key: None,
            field: Some(classifier_composer()),
        })
    );
    // Asked but not answered yet: still refused.
    let error = execute(&click, "call-1", args.clone()).await.unwrap_err();
    assert!(error.0.contains("needs the person's approval"), "{}", error.0);

    (approval.on_allow.as_ref().unwrap())().unwrap();
    execute(&click, "call-1", args.clone()).await.unwrap();
    assert_eq!(fake.command_count(), 1);
    let commands = fake.commands();
    let (command, context) = &commands[0];
    assert_eq!(command["action"].as_str(), Some("click"));
    assert_eq!(command["tabId"].as_str(), Some("slack"), "the approved tab, though the Bot named none");
    assert_eq!(context.source, "agent");
    assert!(context.credential_boundary);

    // The approval is spent: the same call id doesn't click twice.
    let error = execute(&click, "call-1", args).await.unwrap_err();
    assert!(error.0.contains("needs the person's approval"), "{}", error.0);
    assert_eq!(fake.command_count(), 1);
}

/// ts: an approved click expires when the page navigates, the person takes over, or the arguments change
#[tokio::test]
async fn an_approved_click_expires_when_the_page_navigates_the_person_takes_over_or_the_arguments_change() {
    let fake = fake_browser(BOT, WORKSPACE);
    let candidates = fake.candidates().await;
    let click = tool_named(&candidates, "browser_click");
    let args = json!({ "locator": "getByRole('button', { name: 'Send' })" });

    approve_browser_call(&fake, "browser_click", "navigated", &args).await;
    fake.navigate();
    let error = execute(&click, "navigated", args.clone()).await.unwrap_err();
    assert!(error.0.contains("page navigated"), "{}", error.0);

    approve_browser_call(&fake, "browser_click", "taken-over", &args).await;
    fake.take_over();
    let error = execute(&click, "taken-over", args.clone()).await.unwrap_err();
    assert!(error.0.contains("user took control"), "{}", error.0);

    approve_browser_call(&fake, "browser_click", "changed", &args).await;
    let error =
        execute(&click, "changed", json!({ "locator": "getByRole('button', { name: 'Delete' })" })).await.unwrap_err();
    assert!(error.0.contains("arguments changed"), "{}", error.0);

    approve_browser_call(&fake, "browser_click", "other-tab", &args).await;
    let mut other_tab = args.as_object().unwrap().clone();
    other_tab.insert("tabId".to_owned(), json!("shop"));
    let error = execute(&click, "other-tab", Value::Object(other_tab)).await.unwrap_err();
    assert!(error.0.contains("tab changed"), "{}", error.0);

    // The page changes after the call started but before the click lands.
    approve_browser_call(&fake, "browser_click", "late", &args).await;
    let service = Arc::clone(&fake.service);
    fake.during_command(Some(Arc::new(move || {
        service.state.lock().unwrap().document += 1;
    })));
    let error = execute(&click, "late", args.clone()).await.unwrap_err();
    assert!(error.0.contains("page navigated"), "{}", error.0);
    assert_eq!(fake.command_count(), 0);

    // The person answers after the page moved on: Allow itself refuses.
    let stale = fake
        .browser
        .approval_for(BOT, "browser_click", &BotToolCallCheck::new("stale", args, None))
        .await
        .unwrap()
        .unwrap();
    fake.navigate();
    let allow = stale.approval.expect("approval").on_allow.expect("onAllow");
    let error = allow().unwrap_err();
    assert!(error.message().contains("page navigated"), "{}", error.message());
}

/// ts: a tab the person is using refuses the Bot before anything is asked
#[tokio::test]
async fn a_tab_the_person_is_using_refuses_the_bot_before_anything_is_asked() {
    let fake = fake_browser(BOT, WORKSPACE);
    fake.candidates().await;
    fake.set_tab_held("slack", Some(BrowserHoldReason::Handoff));
    let error = fake
        .browser
        .approval_for(BOT, "browser_click", &BotToolCallCheck::new("c", json!({ "locator": "text=Send" }), None))
        .await
        .err()
        .expect("held tab refuses the call");
    assert!(error.message().contains("The person is using this tab. Wait for them to finish."), "{}", error.message());
}

/// ts: a selector that tests what a field holds is refused before anything reads the page
#[tokio::test]
async fn a_selector_that_tests_what_a_field_holds_is_refused_before_anything_reads_the_page() {
    let fake = fake_browser(BOT, WORKSPACE);
    fake.candidates().await;
    for (args, refusal) in [
        (json!({ "selector": "input[value^='h']", "text": "x" }), BROWSER_VALUE_SELECTOR_REFUSED),
        (json!({ "locator": "xpath=//textarea[starts-with(.,'4111')]" }), BROWSER_XPATH_SELECTOR_REFUSED),
        (
            json!({ "locator": "select[autocomplete=cc-exp-month] option:nth-child(5):checked" }),
            BROWSER_STATE_SELECTOR_REFUSED,
        ),
    ] {
        let error = fake
            .browser
            .approval_for(BOT, "browser_click", &BotToolCallCheck::new("v", args, None))
            .await
            .err()
            .expect("boundary selector refuses the call");
        assert_eq!(error.message(), refusal);
    }
    assert_eq!(fake.probes(), 0, "the page never evaluated the selector");
}

/// ts: the card shows what the Bot will type, except into a password, code or card field or a field it couldn't read
#[tokio::test]
async fn the_card_shows_what_the_bot_will_type_except_into_a_password_code_or_card_field_or_a_field_it_couldnt_read() {
    let fake = fake_browser(BOT, WORKSPACE);
    fake.candidates().await;
    let args = json!({ "locator": "getByLabel('Field')", "text": "hunter2 rocks" });
    fake.set_probe(Some(composer_probe()));
    assert_eq!(
        summary_for(&fake, "browser_type", "t", args.clone()).await,
        format!("Type “hunter2 rocks” into getByLabel('Field') in its browser\n{SLACK}")
    );
    for secret in [
        Some(BrowserFieldProbe {
            tag: Some("input".to_owned()),
            input_type: Some("password".to_owned()),
            ..Default::default()
        }),
        Some(BrowserFieldProbe {
            tag: Some("input".to_owned()),
            input_type: Some("text".to_owned()),
            autocomplete: Some("one-time-code".to_owned()),
            ..Default::default()
        }),
        Some(BrowserFieldProbe {
            tag: Some("input".to_owned()),
            input_type: Some("text".to_owned()),
            autocomplete: Some("cc-number".to_owned()),
            ..Default::default()
        }),
        Some(BrowserFieldProbe {
            tag: Some("input".to_owned()),
            input_type: Some("text".to_owned()),
            accessible_name: Some("Verification code".to_owned()),
            ..Default::default()
        }),
        None,
    ] {
        fake.set_probe(secret.clone());
        let summary = summary_for(&fake, "browser_type", "t", args.clone()).await;
        assert!(!summary.contains("hunter2"), "{summary}");
        assert!(summary.starts_with("Type into getByLabel('Field') in its browser"), "{summary}");
    }
}

/// ts: a key press is classified with the focused field and its chord, never with typed text
#[tokio::test]
async fn a_key_press_is_classified_with_the_focused_field_and_its_chord_never_with_typed_text() {
    let fake = fake_browser(BOT, WORKSPACE);
    fake.candidates().await;
    let live = fake
        .browser
        .approval_for(
            BOT,
            "browser_press",
            &BotToolCallCheck::new("p", json!({ "key": "Enter", "modifiers": ["Control"] }), None),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.approval.clone().unwrap().summary, format!("Press Control+Enter in its browser\n{SLACK}"));
    assert_eq!(
        live.action,
        Some(BotClassifiableAction::Browser {
            tool: "browser_press".to_owned(),
            url: Some(SLACK.to_owned()),
            locator: None,
            selector: None,
            key: Some("Control+Enter".to_owned()),
            field: Some(classifier_composer()),
        })
    );
    // Reading a page asks nothing and isn't classified.
    let read = fake
        .browser
        .approval_for(BOT, "browser_snapshot", &BotToolCallCheck::new("s", json!({}), None))
        .await
        .unwrap()
        .unwrap();
    assert!(read.approval.is_none());
    assert!(read.action.is_none());
    assert!(read.open.is_none());
    assert!(read.browser_target.is_none());
    assert!(read.summary.is_none());
    assert!(!read.explicit_only);
    let other =
        fake.browser.approval_for(BOT, "web_search", &BotToolCallCheck::new("w", json!({}), None)).await.unwrap();
    assert!(other.is_none());
}

/// ts: a deleted Bot's browser closes its tabs and forgets its approvals
#[tokio::test]
async fn a_deleted_bots_browser_closes_its_tabs_and_forgets_its_approvals() {
    let bot_id = "bot-deleted";
    let workspace_id = "bot-home-deleted";
    let fake = fake_browser(bot_id, workspace_id);
    fake.candidates().await;
    fake.browser.forget(bot_id).await.unwrap();
    assert_eq!(fake.closed(), vec![bot_id]);
    assert!(aiden_browser::bot_workspaces::browser_workspaces_of_bot(bot_id).is_empty());
    let error = fake
        .browser
        .approval_for(bot_id, "browser_click", &BotToolCallCheck::new("c", json!({}), None))
        .await
        .err()
        .expect("deleted bot's browser is not enabled");
    assert!(error.message().contains("not enabled"), "{}", error.message());
}

/// ts: browser tools stay out of a request until the gateway has answered it
#[test]
fn browser_tools_stay_out_of_a_request_until_the_gateway_has_answered_it() {
    fn result(tool_name: &str, is_error: bool) -> AgentMessage {
        AgentMessage::ToolResult(AgentToolResultMessage {
            tool_call_id: format!("{tool_name}-1"),
            tool_name: tool_name.to_owned(),
            content: Vec::new(),
            details: None,
            usage: None,
            is_error,
            duration_ms: None,
            timestamp: 0.0,
        })
    }
    let before = withheld_until_disclosed(&[]);
    assert!(before("browser_click"));
    assert!(before("browser_status"));
    assert!(!before("browser"), "the gateway itself is always offered");
    assert!(!before("web_search"));
    let failed = [result("browser", true)];
    let failed = withheld_until_disclosed(&failed);
    assert!(failed("browser_click"), "a failed gateway discloses nothing");
    let other = [result("web_search", false)];
    let other = withheld_until_disclosed(&other);
    assert!(other("browser_click"));
    let succeeded = [result("browser", false)];
    let succeeded = withheld_until_disclosed(&succeeded);
    assert!(!succeeded("browser_click"));
}

/// ts: the browser needs the Browser access and a person there to answer: never on routines or Telegram, never scripts
#[tokio::test]
async fn the_browser_needs_the_browser_access_and_a_person_there_to_answer_never_on_routines_or_telegram_never_scripts()
{
    fn facts(kinds: &[&str]) -> BotToolFacts {
        let authority = BotToolAuthority {
            other_capabilities: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            ..BotToolAuthority::default()
        };
        BotToolFacts::new(authority, true, 0, false)
    }
    for name in ["browser", "browser_click", "browser_snapshot"] {
        assert_eq!(
            bot_tool_verdict(name, &facts(&["browser"]), BotToolTurn::default(), None).await.unwrap(),
            BotToolVerdict { allowed: true, reason: None },
            "{name}"
        );
        assert_eq!(
            bot_tool_verdict(name, &facts(&["web"]), BotToolTurn::default(), None).await.unwrap(),
            BotToolVerdict { allowed: false, reason: Some("The browser is off for this Bot.".to_owned()) },
            "{name}"
        );
        assert!(
            !bot_tool_verdict(
                name,
                &facts(&["browser"]),
                BotToolTurn { routine: true, ..BotToolTurn::default() },
                None
            )
            .await
            .unwrap()
            .allowed
        );
        assert!(
            !bot_tool_verdict(
                name,
                &facts(&["browser"]),
                BotToolTurn { retired_ingress: true, ..BotToolTurn::default() },
                None
            )
            .await
            .unwrap()
            .allowed
        );
        assert!(bot_ingress_allows_tool(name, &[Some("desk-1")]));
        assert!(!bot_ingress_allows_tool(name, &[Some("routine:task-1:2026-10-07T09:00:00.000Z")]));
        assert!(!bot_ingress_allows_tool(name, &[Some("tg:bot:1:0:5")]));
    }
    assert_eq!(
        bot_tool_verdict("browser_evaluate", &facts(&["browser"]), BotToolTurn::default(), None).await.unwrap(),
        BotToolVerdict { allowed: false, reason: Some("A Bot's browser can't run page scripts or record.".to_owned()) }
    );
}

/// ts: a Bot's request carries its screenshots until a ninth cuts them to the newest three, and its transcript keeps every one
#[tokio::test]
async fn a_bots_request_carries_its_screenshots_until_a_ninth_cuts_them_to_the_newest_three_and_its_transcript_keeps_every_one()
 {
    use crate::support::{FauxModels, faux_call, faux_text, faux_tool_use, open_extension_harness};
    use aiden_bot_runtime::durable_harness::SubmitInput;

    let fake = fake_browser(BOT, WORKSPACE);
    let candidates = fake.candidates().await;
    let mut responses = vec![faux_tool_use(vec![faux_call("gateway", "browser", json!({}))])];
    for index in 1..=10 {
        responses.push(faux_tool_use(vec![faux_call(&format!("look-{index}"), "browser_snapshot", json!({}))]));
    }
    responses.push(faux_text("read it"));
    let models = FauxModels::new(responses);
    let (harness, root) = open_extension_harness(models.clone(), candidates, None).await;
    root.submit(SubmitInput::input("read my inbox").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
    let requests = models.messages.lock().unwrap().clone();
    let mut seen = Vec::new();
    for messages in &requests {
        let mut images = 0;
        let mut notes = 0;
        for message in messages {
            if message.get("role").and_then(Value::as_str) != Some("toolResult")
                || message.get("toolName").and_then(Value::as_str) != Some("browser_snapshot")
            {
                continue;
            }
            for part in message.get("content").and_then(Value::as_array).into_iter().flatten() {
                match part.get("type").and_then(Value::as_str) {
                    Some("image") => images += 1,
                    Some("text")
                        if part.get("text").and_then(Value::as_str)
                            == Some(aiden_chat_orchestration::generation::OLDER_BROWSER_SCREENSHOT_NOTE) =>
                    {
                        notes += 1;
                    }
                    _ => {}
                }
            }
        }
        seen.push((images, notes));
    }
    assert_eq!(seen.iter().map(|(images, _)| *images).collect::<Vec<_>>(), vec![0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 3, 4]);
    assert_eq!(*seen.last().unwrap(), (4, 6), "the six oldest screenshots became notes");
    let edited: Vec<usize> = requests
        .iter()
        .enumerate()
        .filter_map(|(index, request)| {
            (index > 0 && requests[index - 1].iter().enumerate().any(|(at, message)| request.get(at) != Some(message)))
                .then_some(index + 1)
        })
        .collect();
    assert_eq!(edited, vec![11], "only the cut edits an earlier message");
    let entries = root.context(None).unwrap().entries;
    let kept: Vec<Value> = entries
        .iter()
        .flat_map(|entry| entry.model.clone())
        .filter(|message| {
            message.get("role").and_then(Value::as_str) == Some("toolResult")
                && message.get("toolName").and_then(Value::as_str) == Some("browser_snapshot")
        })
        .collect();
    assert_eq!(kept.len(), 10);
    for result in kept {
        let has_image = result
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| parts.iter().any(|part| part.get("type").and_then(Value::as_str) == Some("image")));
        assert!(has_image, "the transcript keeps every screenshot");
    }
    harness.close().await.unwrap();
}

/// ts: a Bot turn sees the browser tools only after calling the gateway, then clicks once under the person's Allow
#[tokio::test]
async fn a_bot_turn_sees_the_browser_tools_only_after_calling_the_gateway_then_clicks_once_under_the_persons_allow() {
    use crate::support::{FauxModels, faux_call, faux_text, faux_tool_use, open_memory_harness, registry_with};
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::durable_harness::SubmitInput;
    use aiden_bots::rules::types::default_bot_rules;

    let fake = fake_browser(BOT, WORKSPACE);
    let candidates = fake.candidates().await;
    let approvals = Arc::new(Mutex::new(Vec::<String>::new()));
    let approvals_c = Arc::clone(&approvals);
    let browser_c = fake.browser.clone();
    let registry = registry_with(candidates);
    install_bot_extension(
        &registry,
        BotExtensionConfig {
            bot_id: BOT.to_owned(),
            bot_name: None,
            check_policy: crate::support::admit_every_call(),
            now: None,
            unattended: false,
            disclose_browser_tools: true,
            rules: Arc::new(|| Ok(default_bot_rules())),
            live_approval: Arc::new(move |tool_name, check| {
                let browser = browser_c.clone();
                Box::pin(async move { browser.approval_for(BOT, &tool_name, &check).await.map_err(|e| e.to_string()) })
            }),
            plan_cover: None,
            approve: Some(Arc::new(move |prompt| {
                let approvals = Arc::clone(&approvals_c);
                Box::pin(async move {
                    approvals.lock().unwrap().push(prompt.summary.clone());
                    Ok(crate::support::person_answers(
                        &prompt,
                        aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer::Allow,
                    ))
                })
            })),
            request_handoff: None,
            system_sections: None,
            memory_section: None,
            prompt_tail: None,
        },
    );
    let models = FauxModels::new(vec![
        faux_tool_use(vec![faux_call("gateway", "browser", json!({}))]),
        faux_tool_use(vec![faux_call("click", "browser_click", json!({ "locator": "text=Archive" }))]),
        faux_text("archived"),
    ]);
    let (harness, root) = open_memory_harness(models.clone(), registry);
    root.submit(SubmitInput::input("archive it").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
    let offered = models.offered.lock().unwrap().clone();
    assert!(offered[0].iter().any(|n| n == "browser"));
    assert!(
        !offered[0].iter().any(|n| n.starts_with("browser_")),
        "no browser_* before the gateway answers: {:?}",
        offered[0]
    );
    assert!(offered[1].iter().any(|n| n == "browser_click"), "the gateway's answer discloses the browser tools");
    assert_eq!(*approvals.lock().unwrap(), vec![format!("Click text=Archive in its browser\n{SLACK}")]);
    let actions: Vec<String> = fake
        .commands()
        .into_iter()
        .filter_map(|(cmd, _)| cmd.get("action").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(actions, vec!["click".to_owned()]);
    harness.close().await.unwrap();
}

/// ts: Enter in a web message box falls under the Send a message rule, and a Deny never presses it
#[tokio::test]
async fn enter_in_a_web_message_box_falls_under_the_send_a_message_rule_and_a_deny_never_presses_it() {
    use crate::support::{FauxModels, faux_call, faux_text, faux_tool_use, open_memory_harness, registry_with};
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::durable_harness::SubmitInput;
    use aiden_bots::rules::types::{BotActionClass, bot_rule_label, default_bot_rules};

    let fake = fake_browser(BOT, WORKSPACE);
    let candidates = fake.candidates().await;
    let rules = default_bot_rules();
    let communicate = rules.iter().find(|r| r.action_class == Some(BotActionClass::Communicate)).unwrap().clone();
    let approvals = Arc::new(Mutex::new(Vec::<String>::new()));
    let approvals_c = Arc::clone(&approvals);
    let browser_c = fake.browser.clone();
    let registry = registry_with(candidates);
    install_bot_extension(
        &registry,
        BotExtensionConfig {
            bot_id: BOT.to_owned(),
            bot_name: None,
            check_policy: crate::support::admit_every_call(),
            now: None,
            unattended: false,
            disclose_browser_tools: true,
            rules: Arc::new(move || Ok(rules.clone())),
            live_approval: Arc::new(move |tool_name, check| {
                let browser = browser_c.clone();
                Box::pin(async move { browser.approval_for(BOT, &tool_name, &check).await.map_err(|e| e.to_string()) })
            }),
            plan_cover: None,
            approve: Some(Arc::new(move |prompt| {
                let approvals = Arc::clone(&approvals_c);
                Box::pin(async move {
                    approvals.lock().unwrap().push(prompt.summary.clone());
                    Ok(crate::support::person_answers(
                        &prompt,
                        aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer::Deny,
                    ))
                })
            })),
            request_handoff: None,
            system_sections: None,
            memory_section: None,
            prompt_tail: None,
        },
    );
    let models = FauxModels::new(vec![
        faux_tool_use(vec![faux_call("gateway", "browser", json!({}))]),
        faux_tool_use(vec![faux_call("send", "browser_press", json!({ "key": "Enter" }))]),
        faux_text("not sent"),
    ]);
    let (harness, root) = open_memory_harness(models, registry);
    root.submit(SubmitInput::input("send it").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
    let label = bot_rule_label(communicate.action_class, communicate.text.as_deref(), None);
    assert_eq!(*approvals.lock().unwrap(), vec![format!("Rule · {label} — Press Enter in its browser\n{SLACK}")]);
    assert!(fake.commands().is_empty());
    let results: Vec<Value> = root
        .context(None)
        .unwrap()
        .entries
        .into_iter()
        .flat_map(|e| e.model)
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("toolResult"))
        .collect();
    let press_result = results.iter().find(|r| r["toolName"].as_str() == Some("browser_press")).unwrap();
    assert_eq!(press_result["isError"].as_bool(), Some(true));
    harness.close().await.unwrap();
}

/// ts: typing into a password field hands the step to the person on that page, and the card never shows what would be typed
#[tokio::test]
async fn typing_into_a_password_field_hands_the_step_to_the_person_on_that_page_and_the_card_never_shows_what_would_be_typed()
 {
    use crate::support::{FauxModels, faux_call, faux_text, faux_tool_use, open_memory_harness, registry_with};
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::bot_handoffs::BotHandoffs;
    use aiden_bot_runtime::contracts::HandoffOpenUrl;
    use aiden_bot_runtime::durable_harness::SubmitInput;

    let fake = fake_browser(BOT, WORKSPACE);
    fake.set_probe(Some(BrowserFieldProbe {
        tag: Some("input".to_owned()),
        input_type: Some("password".to_owned()),
        accessible_name: Some("Password".to_owned()),
        ..Default::default()
    }));
    let handoffs = BotHandoffs::new();
    let handoffs_c = handoffs.clone();
    let candidates = fake.candidates().await;
    let browser_c = fake.browser.clone();
    let registry = registry_with(candidates);
    install_bot_extension(
        &registry,
        BotExtensionConfig {
            bot_id: BOT.to_owned(),
            bot_name: None,
            check_policy: crate::support::admit_every_call(),
            now: None,
            unattended: false,
            disclose_browser_tools: true,
            rules: Arc::new(|| Ok(Vec::new())),
            live_approval: Arc::new(move |tool_name, check| {
                let browser = browser_c.clone();
                Box::pin(async move { browser.approval_for(BOT, &tool_name, &check).await.map_err(|e| e.to_string()) })
            }),
            plan_cover: None,
            approve: None,
            system_sections: None,
            memory_section: None,
            prompt_tail: None,
            request_handoff: Some(Arc::new(move |req| {
                let handoffs = handoffs_c.clone();
                Box::pin(async move {
                    handoffs
                        .request(aiden_bot_runtime::bot_handoffs::rule_handoff_request(req, None))
                        .await
                        .map_err(|e| e.to_string())
                })
            })),
        },
    );
    let models = FauxModels::new(vec![
        faux_tool_use(vec![faux_call("gateway", "browser", json!({}))]),
        faux_tool_use(vec![faux_call(
            "type",
            "browser_type",
            json!({ "locator": "getByLabel('Password')", "text": "hunter2" }),
        )]),
        faux_text("handed off"),
    ]);
    let (harness, root) = open_memory_harness(models, registry);
    let run = root.submit(SubmitInput::input("sign in").with_request_id("desk-1")).await.unwrap();
    for _ in 0..100 {
        if handoffs.pending(Some(BOT)).len() == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let pending = handoffs.pending(Some(BOT));
    assert_eq!(pending.len(), 1);
    let card = &pending[0];
    assert_eq!(card.rule.as_ref().map(|r| r.id.as_str()), Some("locked.credentials"));
    assert_eq!(handoffs.browser_target(BOT, &card.wait_id).map(|t| t.tab_id), Some("slack".to_owned()));
    let card_json = card.to_value();
    assert!(card_json.get("browserTarget").is_none(), "the tab identity stays on the host");
    assert!(!card_json.to_string().contains("hunter2"));
    assert_eq!(card.open, Some(HandoffOpenUrl { url: SLACK.to_owned() }));
    let _ = handoffs.answer(BOT, &card.wait_id, &json!({ "outcome": "done" }));
    run.wait().await.unwrap();
    assert!(fake.commands().is_empty(), "the Bot never typed it");
    harness.close().await.unwrap();
}
