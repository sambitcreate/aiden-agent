//! port-of: main/services/bot-runtime/bot-computer-tools.test.ts

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_tool::{
    BotComputerTool, BotComputerToolState, BotComputerToolTurn, ComputerToolHostPort, ScreenOpenError,
};
use aiden_bot_computers::control::{BOT_COMPUTER_GIVE_BACK_NOTE, BotComputerControlRegistry};
use aiden_bot_computers::lease::ComputerLease;
use aiden_bot_computers::shared::{BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus};
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerTakeOverSource, BotComputerVncEndpoint, CaptureOptions,
    KeyEvent, PointerEvent,
};
use aiden_bot_runtime::bot_computer_approval::bot_computer_action;
use aiden_bot_runtime::bot_computer_candidates::{
    BotComputerCandidateInput, BotComputerHostServices, BotComputerSessionServices, BotComputerToolServices,
    bot_computer_candidates,
};
use aiden_bot_runtime::bot_tool_assembly::{
    BotAssembledPolicyDecision, BotToolAssemblyContext, assemble_bot_tool_candidates, check_bot_tool_policy,
};
use aiden_bot_runtime::bot_tool_policy::{
    BotToolAuthority, BotToolFacts, BotToolTurn, bot_ingress_allows_tool, bot_tool_approval_summary, bot_tool_verdict,
};
use aiden_bot_runtime::durable_harness::{
    DurableModelProvider, DurableModelRequest, SubmitInput, TOOL_RESULT_ENTRY_KIND,
};
use aiden_bot_runtime::error::{BotResult, BotSignal};
use aiden_bot_runtime::tools::BotToolCallCheck;
use aiden_bots::rules::classify::{BotClassifiableAction, BotUiElement, classify_bot_action};
use aiden_bots::rules::types::{BotActionClass, bot_default_rules};
use aiden_chat_orchestration::generation::OLDER_COMPUTER_SCREENSHOT_NOTE;
use aiden_computer_use::contract::{CuaDriverError, CuaDriverToolInfo};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use aiden_pi_ai::types::AssistantMessage;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::support::{FauxModels, faux_call, faux_text, faux_tool_use, open_memory_harness, registry_with};

mod linux;

const BOT: &str = "bot-1";
const ROUTINE: &str = "routine:task-1:2026-10-07T09:00:00.000Z";
const TELEGRAM: &str = "tg:bot:1:0:5";

fn class_count(args: serde_json::Value) -> usize {
    let live = bot_computer_action(&BotToolCallCheck::new("call", args, None), None);
    classify_bot_action(&live.action.unwrap(), &[]).classes.len()
}

/* ------------------------------------------------------------------------- */
/* Fakes                                                                      */
/* ------------------------------------------------------------------------- */

struct FakeComputerScreen {
    captures: Arc<AtomicU32>,
    events: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl BotComputerScreen for FakeComputerScreen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        let count = self.captures.fetch_add(1, Ordering::SeqCst) + 1;
        let scale = (f64::from(options.max_width) / 2560.0).min(1.0);
        Ok(BotComputerCapture {
            image: format!("capture-{count}").into_bytes(),
            mime_type: "image/jpeg".to_owned(),
            width: (2560.0 * scale).round() as u32,
            height: (1600.0 * scale).round() as u32,
            framebuffer_width: 2560,
            framebuffer_height: 1600,
        })
    }

    async fn pointer(&self, event: PointerEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(format!("pointer {},{} {}", event.x, event.y, event.buttons));
        Ok(())
    }

    async fn key(&self, event: KeyEvent) -> Result<(), String> {
        self.events.lock().unwrap().push(format!("key {:x} {}", event.keysym, if event.down { "down" } else { "up" }));
        Ok(())
    }

    async fn close(&self) -> Result<(), String> {
        Ok(())
    }
}

struct GuestDriverScreen;

#[async_trait::async_trait]
impl BotComputerScreen for GuestDriverScreen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        Ok(BotComputerCapture {
            image: b"jpeg".to_vec(),
            mime_type: "image/jpeg".to_owned(),
            width: options.max_width,
            height: (f64::from(options.max_width) / 1.6).round() as u32,
            framebuffer_width: 2560,
            framebuffer_height: 1600,
        })
    }

    async fn pointer(&self, _event: PointerEvent) -> Result<(), String> {
        Ok(())
    }

    async fn key(&self, _event: KeyEvent) -> Result<(), String> {
        Ok(())
    }

    async fn close(&self) -> Result<(), String> {
        Ok(())
    }
}

fn connection() -> BotComputerConnection {
    BotComputerConnection {
        vm_name: "aiden-bot-1".to_owned(),
        ip: "192.168.64.9".to_owned(),
        vnc: BotComputerVncEndpoint {
            host: "127.0.0.1".to_owned(),
            port: 5905,
            password: "vnc-password-abcd".to_owned(),
        },
        ssh: BotComputerSshEndpoint { host: "192.168.64.9".to_owned(), user: "lume".to_owned() },
    }
}

struct FakeComputerHost {
    screen: Arc<dyn BotComputerScreen>,
    reasons: Arc<Mutex<Vec<BotComputerStartReason>>>,
    connection: BotComputerConnection,
    guest_driver: Option<Arc<dyn CuaDriverHostFactory>>,
}

#[async_trait::async_trait]
impl BotComputerHostServices for FakeComputerHost {
    async fn acquire_lease(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        Ok(None)
    }
    async fn computer(&self, bot_id: &str) -> BotResult<Option<BotComputerStatus>> {
        Ok(Some(BotComputerStatus {
            bot_id: bot_id.to_owned(),
            vm_name: "aiden-bot-1".to_owned(),
            computer_id: "bot-1".to_owned(),
            computer_name: "Research".to_owned(),
            shared: false,
            state: BotComputerRunState::Stopped,
            base_build: String::new(),
            outdated: false,
            last_used_at: None,
            controller: BotComputerController::Bot,
            activity: None,
            active_bot_id: None,
            queue_position: None,
        }))
    }

    async fn ensure_running(
        &self,
        _bot_id: &str,
        reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.reasons.lock().unwrap().push(reason);
        Ok(self.connection.clone())
    }

    fn touch(&self, _bot_id: &str) {}

    async fn run_guest_command(
        &self,
        _bot_id: &str,
        _command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
        _cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        Ok(BotComputerGuestCommandResult {
            exit_code: Some(0),
            stdout: "ok".to_owned(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        })
    }

    async fn guest_driver(&self, _bot_id: &str) -> BotResult<Option<Arc<dyn CuaDriverHostFactory>>> {
        Ok(self.guest_driver.clone())
    }
}

#[async_trait::async_trait]
impl ComputerToolHostPort for FakeComputerHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.reasons.lock().unwrap().push(reason);
        Ok(self.connection.clone())
    }

    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        Ok(Arc::clone(&self.screen))
    }

    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        Some(self.connection.clone())
    }

    fn record_pointer(&self, _bot_id: &str, _pointer: BotComputerPointer) {}

    fn touch(&self, _bot_id: &str) {}

    fn set_activity(&self, _bot_id: &str, _text: Option<&str>) {}

    async fn guest_driver(&self, _bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        self.guest_driver.clone()
    }

    async fn sleep_ms(&self, _ms: u64, _cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        tokio::task::yield_now().await;
        Ok(())
    }
}

struct FakeComputerSessions {
    screen: Arc<dyn BotComputerScreen>,
}

#[async_trait::async_trait]
impl BotComputerSessionServices for FakeComputerSessions {
    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        Ok(Arc::clone(&self.screen))
    }

    fn record_pointer(&self, _bot_id: &str, _pointer: BotComputerPointer) {}

    fn set_activity(&self, _bot_id: &str, _text: Option<&str>) {}
}

struct FakeComputer {
    control: BotComputerControlRegistry,
    state: Arc<BotComputerToolState>,
    host: Arc<FakeComputerHost>,
    sessions: Arc<FakeComputerSessions>,
    events: Arc<Mutex<Vec<String>>>,
    reasons: Arc<Mutex<Vec<BotComputerStartReason>>>,
    captures: Arc<AtomicU32>,
}

fn fake_computer() -> FakeComputer {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let captures = Arc::new(AtomicU32::new(0));
    let events = Arc::new(Mutex::new(Vec::new()));
    let reasons = Arc::new(Mutex::new(Vec::new()));
    let screen: Arc<dyn BotComputerScreen> =
        Arc::new(FakeComputerScreen { captures: Arc::clone(&captures), events: Arc::clone(&events) });
    let host = Arc::new(FakeComputerHost {
        screen: Arc::clone(&screen),
        reasons: Arc::clone(&reasons),
        connection: connection(),
        guest_driver: None,
    });
    let sessions = Arc::new(FakeComputerSessions { screen });
    FakeComputer { control, state, host, sessions, events, reasons, captures }
}

impl FakeComputer {
    fn candidate_input(
        &self,
        routine: bool,
        unattended: bool,
        unattended_wait_ms: Option<u64>,
    ) -> BotComputerCandidateInput {
        let host = Arc::clone(&self.host);
        let sessions = Arc::clone(&self.sessions);
        let control = self.control.clone();
        let state = Arc::clone(&self.state);
        BotComputerCandidateInput {
            granted: true,
            has_computer: true,
            supports_images: true,
            routine,
            unattended,
            computers: Arc::new(move || BotComputerToolServices {
                host: Arc::clone(&host) as Arc<dyn BotComputerHostServices>,
                sessions: Arc::clone(&sessions) as Arc<dyn BotComputerSessionServices>,
                control: control.clone(),
            }),
            state: Arc::new(move |_control: &BotComputerControlRegistry| Arc::clone(&state)),
            bot_name: Arc::new(|_| Box::pin(async { "Ada".to_owned() })),
            unattended_wait_ms,
        }
    }

    async fn candidates(
        &self,
        routine: bool,
        unattended: bool,
        unattended_wait_ms: Option<u64>,
    ) -> Vec<aiden_bot_runtime::tools::BotToolCandidate> {
        bot_computer_candidates(BOT, self.candidate_input(routine, unattended, unattended_wait_ms)).await.unwrap()
    }

    fn reasons(&self) -> Vec<BotComputerStartReason> {
        self.reasons.lock().unwrap().clone()
    }

    fn captures(&self) -> u32 {
        self.captures.load(Ordering::SeqCst)
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

fn facts(kinds: &[&str], has_computer: bool, supports_images: bool) -> BotToolFacts {
    let authority = BotToolAuthority {
        other_capabilities: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
        ..BotToolAuthority::default()
    };
    BotToolFacts::new(authority, supports_images, 0, has_computer)
}

fn full_computer_facts(has_computer: bool) -> BotToolFacts {
    facts(&["web", "computer_use", "subagents", "schedules", "computer"], has_computer, true)
}

fn tool_results(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .collect()
}

fn text_of(result: &Value) -> String {
    result["content"]
        .as_array()
        .map(|parts| {
            parts.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("")
        })
        .unwrap_or_default()
}

fn capture_call(id: &str) -> AssistantMessage {
    faux_tool_use(vec![faux_call(id, "computer", json!({ "action": "capture" }))])
}

fn shell_call() -> AssistantMessage {
    faux_tool_use(vec![faux_call(
        "ls",
        "computer_shell",
        json!({ "command": "ls ~/Shared", "description": "List the shared folder" }),
    )])
}

/* ------------------------------------------------------------------------- */
/* Guest driver fake                                                          */
/* ------------------------------------------------------------------------- */

struct GuestDriverFactory;

struct GuestDriverHost;

struct GuestDriverSession;

fn guest_driver_schema() -> aiden_json::Value {
    let props: serde_json::Map<String, Value> = [
        "pid",
        "window_id",
        "app",
        "include_screenshot",
        "include_accessibility_tree",
        "max_elements",
        "tree_format",
        "since",
        "max_image_dimension",
        "element_token",
        "button",
        "modifier",
        "target",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), json!({})))
    .collect();
    aiden_json::to_value(&json!({
        "type": "object",
        "additionalProperties": false,
        "properties": props,
    }))
    .unwrap()
}

fn guest_tool_info(name: &str, token: bool) -> CuaDriverToolInfo {
    let mut capabilities = BTreeSet::new();
    if token {
        capabilities.insert("accessibility.element_tokens".to_owned());
    }
    CuaDriverToolInfo {
        name: name.to_owned(),
        description: None,
        input_schema: Some(guest_driver_schema()),
        capabilities,
        read_only: None,
        destructive: None,
        idempotent: None,
        open_world: None,
    }
}

#[async_trait::async_trait]
impl CuaDriverHostFactory for GuestDriverFactory {
    async fn create_host(&self, _cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        Ok(Arc::new(GuestDriverHost))
    }
}

#[async_trait::async_trait]
impl CuaDriverHostLike for GuestDriverHost {
    async fn create_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        Ok(Arc::new(GuestDriverSession))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl CuaDriverSessionLike for GuestDriverSession {
    fn ready(&self) -> bool {
        true
    }

    fn tool_catalog(&self) -> std::collections::BTreeMap<String, CuaDriverToolInfo> {
        [
            guest_tool_info("list_windows", false),
            guest_tool_info("list_apps", false),
            guest_tool_info("get_window_state", false),
            guest_tool_info("click", true),
            guest_tool_info("double_click", true),
            guest_tool_info("right_click", true),
            guest_tool_info("bring_to_front", false),
        ]
        .into_iter()
        .map(|info| (info.name.clone(), info))
        .collect()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: aiden_json::Object,
        _options: CuaDriverCallOptions,
    ) -> Result<aiden_json::Value, CuaDriverError> {
        let args_value: Value = serde_json::to_value(&args).unwrap_or(Value::Null);
        let raw = match name {
            "list_windows" => {
                let app = args_value.get("app").and_then(Value::as_str).unwrap_or("Safari");
                json!({
                    "content": [],
                    "structuredContent": {
                        "windows": [{
                            "pid": 10,
                            "window_id": 99,
                            "app_name": app,
                            "title": "Example",
                            "is_on_screen": true
                        }]
                    }
                })
            }
            "list_apps" => json!({
                "content": [],
                "structuredContent": {"apps": [{"pid": 10, "name": "Safari"}]}
            }),
            "get_window_state" => json!({
                "content": [],
                "structuredContent": {
                    "snapshot_id": "snap1",
                    "elements": [
                        {
                            "element_index": 0,
                            "role": "AXSecureTextField",
                            "label": "Password",
                            "element_token": "s1234abcd:0"
                        },
                        {
                            "element_index": 1,
                            "role": "AXButton",
                            "label": "Delete account",
                            "element_token": "s1234abcd:1"
                        }
                    ]
                }
            }),
            "click" | "double_click" | "right_click" => json!({
                "content": [{"type": "text", "text": "clicked"}],
                "structuredContent": {
                    "effect": "confirmed",
                    "route": "accessibility",
                    "delivery": {"mode": "background"}
                }
            }),
            _ => json!({
                "content": [],
                "structuredContent": {"effect": "confirmed", "route": "accessibility"}
            }),
        };
        Ok(aiden_json::to_value(&raw).unwrap())
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

/* ------------------------------------------------------------------------- */
/* Policy                                                                     */
/* ------------------------------------------------------------------------- */

/// ts: the computer needs the Bot computer capability and the Bot's own computer, and routines may use it
#[tokio::test]
async fn the_computer_needs_the_bot_computer_capability_and_the_bots_own_computer_and_routines_may_use_it() {
    for name in ["computer", "computer_shell"] {
        let allowed =
            bot_tool_verdict(name, &facts(&["computer"], true, true), BotToolTurn::default(), None).await.unwrap();
        assert_eq!(allowed.allowed, true, "{name}");
        assert_eq!(allowed.reason, None, "{name}");
        let no_computer =
            bot_tool_verdict(name, &facts(&["computer"], false, true), BotToolTurn::default(), None).await.unwrap();
        assert_eq!(no_computer.allowed, false, "{name}");
        assert_eq!(no_computer.reason.as_deref(), Some("This Bot doesn't have a computer yet."), "{name}");
        let no_capability =
            bot_tool_verdict(name, &facts(&["computer_use", "browser"], true, true), BotToolTurn::default(), None)
                .await
                .unwrap();
        assert_eq!(no_capability.allowed, false, "{name}");
        assert_eq!(no_capability.reason.as_deref(), Some("The computer is off for this Bot."), "{name}");
        // Unlike Computer Use and the browser, the Bot's own computer works unattended (§8.7).
        let routine = bot_tool_verdict(
            name,
            &facts(&["computer"], true, true),
            BotToolTurn { routine: true, ..BotToolTurn::default() },
            None,
        )
        .await
        .unwrap();
        assert_eq!(routine.allowed, true, "{name}");
        let telegram = bot_tool_verdict(
            name,
            &facts(&["computer"], true, true),
            BotToolTurn { retired_ingress: true, ..BotToolTurn::default() },
            None,
        )
        .await
        .unwrap();
        assert_eq!(telegram.allowed, true, "{name}");
        assert_eq!(bot_ingress_allows_tool(name, &[Some(ROUTINE)]), true, "{name}");
        assert_eq!(bot_ingress_allows_tool(name, &[Some(TELEGRAM)]), true, "{name}");
        // The baseline inside its own computer never asks.
        let summary = bot_tool_approval_summary(
            name,
            Some(&json!({ "action": "click", "intent": "Click Buy" })),
            &facts(&["computer"], true, true),
        )
        .await
        .unwrap();
        assert_eq!(summary, None, "{name}");
    }
    // The screen is vision only: a model without image input keeps the shell.
    assert_eq!(
        bot_tool_verdict("computer", &facts(&["computer"], true, false), BotToolTurn::default(), None)
            .await
            .unwrap()
            .allowed,
        false
    );
    assert_eq!(
        bot_tool_verdict("computer_shell", &facts(&["computer"], true, false), BotToolTurn::default(), None)
            .await
            .unwrap()
            .allowed,
        true
    );
    // Computer Use on the person's Mac is a different capability.
    assert_eq!(
        bot_tool_verdict("computer_use", &facts(&["computer"], true, true), BotToolTurn::default(), None)
            .await
            .unwrap()
            .allowed,
        false
    );
}

/// ts: the computer's guidance is one text for every turn, and hand_off is refused where nobody can take it
#[tokio::test]
async fn the_computers_guidance_is_one_text_for_every_turn_and_hand_off_is_refused_where_nobody_can_take_it() {
    let computer = fake_computer();
    let mut descriptions = BTreeSet::new();
    for (turn_name, request_id, routine, telegram) in [
        ("attended", "req-1", false, false),
        ("routine", "routine:daily:1", true, false),
        ("telegram", "tg:42:1", false, true),
    ] {
        let unattended = routine || telegram;
        let candidates = computer.candidates(routine, telegram, None).await;
        let tool = &candidates[0].tool;
        descriptions.insert(tool.description().to_owned());
        // The guidance names hand_off, so the call itself must be refused on an unattended turn.
        let turn = BotToolTurn { routine, retired_ingress: telegram, ..BotToolTurn::default() };
        let allowed =
            bot_tool_verdict("hand_off", &facts(&["computer"], true, true), turn, None).await.unwrap().allowed
                && bot_ingress_allows_tool("hand_off", &[Some(request_id)]);
        assert_eq!(allowed, !unattended, "{turn_name}: hand_off runs only where a person can take it");
        // Either way the Bot is kept away from passwords, codes and payments.
        assert!(tool.description().contains("passwords, codes"), "{turn_name}");
    }
    assert_eq!(descriptions.len(), 1, "every turn declares the same guidance");
}

/// ts: the rules read a computer step's stated intent; looking and invalid calls classify nothing
#[test]
fn the_rules_read_a_computer_steps_stated_intent_looking_and_invalid_calls_classify_nothing() {
    let live = bot_computer_action(
        &BotToolCallCheck::new(
            "call",
            json!({ "action": "click", "coordinate": [1, 2], "intent": "  Click\u{202E} Place order " }),
            None,
        ),
        None,
    );
    assert!(live.approval.is_none());
    assert_eq!(
        live.action,
        Some(BotClassifiableAction::Computer {
            action: "click".to_owned(),
            intent: Some("Click Place order".to_owned()),
            app: None,
            window_title: None,
            element: None,
        })
    );
    assert_eq!(live.summary.as_deref(), Some("Click Place order"));
    let typed = bot_computer_action(
        &BotToolCallCheck::new(
            "call",
            json!({ "action": "type", "text": "hunter2", "intent": "Type the password" }),
            None,
        ),
        None,
    );
    assert!(!serde_json::to_string(&typed.summary).unwrap().contains("hunter2"));
    let key_return = bot_computer_action(
        &BotToolCallCheck::new(
            "call",
            json!({ "action": "key", "keys": "return", "intent": "Send the message" }),
            None,
        ),
        None,
    );
    assert!(matches!(key_return.action, Some(BotClassifiableAction::Computer { ref action, .. }) if action == "press"));
    let key_shift_a = bot_computer_action(
        &BotToolCallCheck::new("call", json!({ "action": "key", "keys": "shift+a", "intent": "Type A" }), None),
        None,
    );
    assert!(matches!(key_shift_a.action, Some(BotClassifiableAction::Computer { ref action, .. }) if action == "key"));
    assert_eq!(class_count(json!({ "action": "key", "keys": "backspace", "intent": "Delete the email from Ada" })), 1);
    assert_eq!(class_count(json!({ "action": "key", "keys": "cmd+backspace", "intent": "Delete the file" })), 1);
    assert_eq!(class_count(json!({ "action": "click", "coordinate": [1, 2], "intent": "Delete the file" })), 1);
    for args in [
        json!({ "action": "capture" }),
        json!({ "action": "click", "coordinate": [1, 2] }),
        json!({ "action": "format_disk", "intent": "Erase it" }),
    ] {
        let live = bot_computer_action(&BotToolCallCheck::new("call", args, None), None);
        assert!(live.action.is_none());
        assert!(live.approval.is_none());
    }
}

/// ts: on the guest driver lane the rules read the clicked element, its app and window; typing into a clicked password field is credentials
#[tokio::test]
async fn on_the_guest_driver_lane_the_rules_read_the_clicked_element_its_app_and_window_typing_into_a_clicked_password_field_is_credentials()
 {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let screen: Arc<dyn BotComputerScreen> = Arc::new(GuestDriverScreen);
    let reasons = Arc::new(Mutex::new(Vec::new()));
    let factory: Arc<dyn CuaDriverHostFactory> = Arc::new(GuestDriverFactory);
    let host = Arc::new(FakeComputerHost { screen, reasons, connection: connection(), guest_driver: Some(factory) });
    let tool = BotComputerTool::new(
        BOT,
        "Ada",
        host,
        control.clone(),
        Arc::clone(&state),
        BotComputerToolTurn { routine: false, unattended: None, element_control: true, give_back_budget: None },
        None,
    );
    let run = |args: Value| {
        let tool = &tool;
        async move { tool.execute(&args, None).await.unwrap() }
    };
    let captured = run(json!({ "action": "capture", "app": "Safari" })).await;
    assert!(!captured.is_error, "capture failed: {}", captured.text);

    let click_args = json!({ "action": "click", "element": 1, "intent": "Click the red button" });
    let click_facts = state.driver_facts(BOT);
    let live = bot_computer_action(&BotToolCallCheck::new("c1", click_args.clone(), None), click_facts.as_ref());
    assert_eq!(
        live.action,
        Some(BotClassifiableAction::Computer {
            action: "click".to_owned(),
            intent: Some("Click the red button".to_owned()),
            app: Some("Safari".to_owned()),
            window_title: Some("Example".to_owned()),
            element: Some(BotUiElement { role: Some("AXButton".to_owned()), label: Some("Delete account".to_owned()) }),
        })
    );
    // The element's label carries what the Bot's intent left out.
    let with_element = live.action.unwrap();
    assert!(classify_bot_action(&with_element, &[]).has_class(BotActionClass::Delete));
    let vnc_action = bot_computer_action(&BotToolCallCheck::new("c1", click_args, None), None).action.unwrap();
    assert!(
        !classify_bot_action(&vnc_action, &[]).has_class(BotActionClass::Delete),
        "the VNC lane has only the intent"
    );

    let clicked = run(json!({ "action": "click", "element": 0, "intent": "Click the field" })).await;
    assert!(!clicked.is_error, "click failed: {}", clicked.text);
    // Clearing the field first keeps it focused, so what's typed next still reads as going into a password field.
    let cleared = run(json!({ "action": "key", "keys": "backspace", "intent": "Clear the field" })).await;
    assert!(!cleared.is_error, "key failed: {}", cleared.text);
    let typing_args = json!({ "action": "type", "text": "hunter2", "intent": "Type it in" });
    let typing_facts = state.driver_facts(BOT);
    let typing = bot_computer_action(&BotToolCallCheck::new("c4", typing_args, None), typing_facts.as_ref());
    let typing_action = typing.action.as_ref().unwrap();
    let BotClassifiableAction::Computer { element, .. } = typing_action else {
        panic!("expected a computer action, got {typing_action:?}");
    };
    assert_eq!(
        element,
        &Some(BotUiElement { role: Some("AXSecureTextField".to_owned()), label: Some("Password".to_owned()) })
    );
    assert!(classify_bot_action(typing_action, &[]).has_class(BotActionClass::Credentials));
    let serialized = json!({ "action": typing.action, "summary": typing.summary });
    assert!(
        !serde_json::to_string(&serialized).unwrap().contains("hunter2"),
        "typed text never reaches the classifier"
    );

    // Once the person has held the computer, nothing Aiden saw before describes the screen.
    control.take_over(BOT, BotComputerTakeOverSource::Viewer);
    control.give_back(BOT);
    assert_eq!(state.driver_facts(BOT), None);
    state.shutdown().await;
}

/* ------------------------------------------------------------------------- */
/* Through a real Bot turn                                                    */
/* ------------------------------------------------------------------------- */

/// ts: a Bot is offered its computer only when it has one, and a routine run is offered it too
#[tokio::test]
async fn a_bot_is_offered_its_computer_only_when_it_has_one_and_a_routine_run_is_offered_it_too() {
    for (has_computer, request_id, offered) in [(true, "desk-1", true), (false, "desk-1", false), (true, ROUTINE, true)]
    {
        let computer = fake_computer();
        let input = computer.candidate_input(request_id == ROUTINE, false, None);
        let ctx = BotToolAssemblyContext::for_request(BOT, full_computer_facts(has_computer), Some(request_id), false);
        let candidates = assemble_bot_tool_candidates(&ctx, Vec::new(), Some(input)).await;
        let models = FauxModels::new(vec![faux_text("done")]);
        let (harness, root) = open_memory_harness(models.clone(), registry_with(candidates));
        root.submit(SubmitInput::input("check the screen").with_request_id(request_id))
            .await
            .unwrap()
            .wait()
            .await
            .unwrap();
        let seen = models.offered.lock().unwrap()[0].clone();
        assert_eq!(seen.iter().any(|name| name == "computer"), offered, "{request_id} with a computer: {has_computer}");
        assert_eq!(
            seen.iter().any(|name| name == "computer_shell"),
            offered,
            "{request_id} with a computer: {has_computer}"
        );
        harness.close().await.unwrap();
    }
}

/// ts: on a routine or retired-channel run, a computer the person keeps is given up after one bounded wait, though the tools are built for an attended turn
#[tokio::test]
async fn on_a_routine_or_telegram_run_a_computer_the_person_keeps_is_given_up_after_one_bounded_wait_though_the_tools_are_built_for_an_attended_turn()
 {
    for request_id in [ROUTINE, TELEGRAM, "desk-1"] {
        let computer = fake_computer();
        // As production builds them: the registry holds the attended tool set, so the run the call
        // serves decides.
        let candidates = computer.candidates(false, false, Some(50)).await;
        computer.control.take_over(BOT, BotComputerTakeOverSource::Viewer);
        let models = FauxModels::new(vec![capture_call("look"), shell_call(), faux_text("told them")]);
        let (harness, root) = open_memory_harness(models, registry_with(candidates));
        let handle = root.submit(SubmitInput::input("check the computer").with_request_id(request_id)).await.unwrap();
        let waiting = tokio::spawn(async move { handle.wait().await });
        if request_id == "desk-1" {
            // Someone is there to give it back: the call waits for them.
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!waiting.is_finished(), "an attended run keeps waiting for Give back");
            computer.control.give_back(BOT);
            let _ = tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .expect("the attended run completes")
                .expect("join")
                .expect("wait");
            let entries = root.context(None).unwrap().entries;
            let results = tool_results(&entries);
            let look =
                results.iter().find(|result| result["toolName"].as_str() == Some("computer")).expect("computer result");
            assert_eq!(text_of(look), BOT_COMPUTER_GIVE_BACK_NOTE);
            harness.close().await.unwrap();
            continue;
        }
        let outcome = tokio::time::timeout(Duration::from_secs(5), waiting).await;
        computer.control.give_back(BOT);
        let _ = outcome.unwrap_or_else(|_| panic!("the {request_id} run stops waiting")).expect("join").expect("wait");
        let entries = root.context(None).unwrap().entries;
        let results = tool_results(&entries);
        let summary: Vec<(String, bool)> = results
            .iter()
            .map(|result| {
                (result["toolName"].as_str().unwrap_or("").to_owned(), result["isError"].as_bool().unwrap_or(false))
            })
            .collect();
        assert_eq!(summary, vec![("computer".to_owned(), true), ("computer_shell".to_owned(), true)], "{request_id}");
        for result in &results {
            let text = text_of(result);
            assert!(
                text.contains("still using Ada's computer") && text.contains("say in your reply"),
                "{request_id}: {text}"
            );
        }
        assert_eq!(computer.captures(), 0, "nothing is captured while the person has it");
        assert!(computer.reasons().is_empty(), "and nothing starts or runs");
        harness.close().await.unwrap();
    }
}

/// ts: an everyday step in its own computer runs without a card
#[tokio::test]
async fn an_everyday_step_in_its_own_computer_runs_without_a_card() {
    let computer = fake_computer();
    let candidates = computer.candidates(false, false, None).await;
    // The policy check finds no card for either step.
    let action_args =
        json!({ "action": "double_click", "coordinate": [100, 50], "intent": "Open the Downloads folder" });
    let shell_args = json!({ "command": "ls ~/Shared", "description": "List the shared folder" });
    let live = bot_computer_action(&BotToolCallCheck::new("open", action_args.clone(), None), None);
    assert!(live.approval.is_none());
    let action = live.action.clone().unwrap();
    let mut ctx = BotToolAssemblyContext::for_request(BOT, full_computer_facts(true), Some("desk-1"), false);
    ctx.rules = bot_default_rules();
    assert_eq!(
        check_bot_tool_policy(&ctx, "computer", &action_args, Some(action)).await,
        BotAssembledPolicyDecision::Allow
    );
    assert_eq!(
        check_bot_tool_policy(&ctx, "computer_shell", &shell_args, None).await,
        BotAssembledPolicyDecision::Allow
    );
    assert_eq!(
        bot_tool_approval_summary("computer", Some(&action_args), &full_computer_facts(true)).await.unwrap(),
        None
    );
    assert_eq!(
        bot_tool_approval_summary("computer_shell", Some(&shell_args), &full_computer_facts(true)).await.unwrap(),
        None
    );

    let models = FauxModels::new(vec![
        capture_call("look"),
        faux_tool_use(vec![faux_call("open", "computer", action_args)]),
        shell_call(),
        faux_text("opened"),
    ]);
    let (harness, root) = open_memory_harness(models, registry_with(candidates));
    root.submit(SubmitInput::input("open downloads").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
    let events = computer.events();
    assert_eq!(events.iter().filter(|event| *event == "pointer 200,100 1").count(), 2, "a double click");
    let entries = root.context(None).unwrap().entries;
    let results = tool_results(&entries);
    let shell = results
        .iter()
        .find(|result| result["toolName"].as_str() == Some("computer_shell"))
        .expect("computer_shell result");
    assert_eq!(text_of(shell), "ok");
    harness.close().await.unwrap();
}

/* ------------------------------------------------------------------------- */
/* Requests and transcript                                                    */
/* ------------------------------------------------------------------------- */

struct CaptureModels {
    step: Mutex<usize>,
    seen: Mutex<Vec<(usize, usize)>>,
}

impl CaptureModels {
    fn new() -> Arc<Self> {
        Arc::new(Self { step: Mutex::new(0), seen: Mutex::new(Vec::new()) })
    }
}

impl DurableModelProvider for CaptureModels {
    fn generate(
        &self,
        request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        let step = {
            let mut current = self.step.lock().unwrap();
            let value = *current;
            *current += 1;
            value
        };
        let mut images = 0;
        let mut notes = 0;
        for message in &request.messages {
            if message.get("role").and_then(Value::as_str) != Some("toolResult")
                || message.get("toolName").and_then(Value::as_str) != Some("computer")
            {
                continue;
            }
            for part in message.get("content").and_then(Value::as_array).into_iter().flatten() {
                match part.get("type").and_then(Value::as_str) {
                    Some("image") => images += 1,
                    Some("text")
                        if part.get("text").and_then(Value::as_str) == Some(OLDER_COMPUTER_SCREENSHOT_NOTE) =>
                    {
                        notes += 1;
                    }
                    _ => {}
                }
            }
        }
        self.seen.lock().unwrap().push((images, notes));
        let ids = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
        let reply = match ids.get(step) {
            Some(id) => capture_call(id),
            None => faux_text("looked"),
        };
        Box::pin(async move { Ok(reply) })
    }
}

/// ts: a Bot's request carries its captures until a ninth cuts them to the newest three, and its transcript keeps every one
#[tokio::test]
async fn a_bots_request_carries_its_captures_until_a_ninth_cuts_them_to_the_newest_three_and_its_transcript_keeps_every_one()
 {
    let computer = fake_computer();
    let candidates = computer.candidates(false, false, None).await;
    let models = CaptureModels::new();
    let provider: Arc<dyn DurableModelProvider> = models.clone();
    let (harness, root) = crate::support::open_extension_harness(provider, candidates, None).await;
    root.submit(SubmitInput::input("watch the screen").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
    let seen = models.seen.lock().unwrap().clone();
    assert_eq!(seen.iter().map(|(images, _)| *images).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 3]);
    assert_eq!(*seen.last().unwrap(), (3, 6), "the six oldest captures became notes");
    let entries = root.context(None).unwrap().entries;
    let kept: Vec<Value> =
        tool_results(&entries).into_iter().filter(|result| result["toolName"].as_str() == Some("computer")).collect();
    assert_eq!(kept.len(), 9);
    for result in kept {
        let has_image = result["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["type"].as_str() == Some("image")));
        assert!(has_image, "the transcript keeps every capture");
    }
    harness.close().await.unwrap();
}

/// ts: Click Place order asks the person on an attended turn, and a routine blocks instead of waiting (G8)
#[tokio::test]
async fn click_place_order_asks_the_person_on_an_attended_turn_and_a_routine_blocks_instead_of_waiting_g8() {
    use aiden_bot_runtime::bot_computer_approval::bot_computer_action;
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::contracts::rule_ask_unattended_block;
    use aiden_bots::rules::types::{BotActionClass, bot_rule_label, default_bot_rules};

    let purchase = default_bot_rules().into_iter().find(|r| r.action_class == Some(BotActionClass::Purchase)).unwrap();
    let label = bot_rule_label(purchase.action_class, purchase.text.as_deref(), None);
    let place_order = || {
        faux_tool_use(vec![faux_call(
            "order",
            "computer",
            json!({ "action": "click", "coordinate": [640, 400], "intent": "Click Place order" }),
        )])
    };

    // 1. Attended + Allow: card names stated intent; click runs at scaled point.
    {
        let computer = fake_computer();
        let candidates = computer.candidates(false, false, None).await;
        let approvals = Arc::new(Mutex::new(Vec::<String>::new()));
        let approvals_c = Arc::clone(&approvals);
        let registry = registry_with(candidates);
        install_bot_extension(
            &registry,
            BotExtensionConfig {
                bot_id: BOT.to_owned(),
                bot_name: None,
                check_policy: crate::support::admit_every_call(),
                now: None,
                unattended: false,
                disclose_browser_tools: false,
                rules: Arc::new(|| Ok(default_bot_rules())),
                live_approval: Arc::new(|tool_name, check| {
                    Box::pin(async move {
                        if tool_name == "computer" { Ok(Some(bot_computer_action(&check, None))) } else { Ok(None) }
                    })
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
        let models = FauxModels::new(vec![capture_call("look"), place_order(), faux_text("ordered")]);
        let (harness, root) = open_memory_harness(models, registry);
        root.submit(SubmitInput::input("order it").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
        assert_eq!(*approvals.lock().unwrap(), vec![format!("Rule · {label} — Click Place order")]);
        assert!(computer.events().iter().any(|e| e == "pointer 1280,800 1"), "the click ran at the scaled point");
        assert_eq!(computer.reasons(), vec![BotComputerStartReason::Tool, BotComputerStartReason::Tool]);
        harness.close().await.unwrap();
    }

    // 2. Denied: nothing is clicked.
    {
        let computer = fake_computer();
        let candidates = computer.candidates(false, false, None).await;
        let approvals = Arc::new(Mutex::new(Vec::<String>::new()));
        let approvals_c = Arc::clone(&approvals);
        let registry = registry_with(candidates);
        install_bot_extension(
            &registry,
            BotExtensionConfig {
                bot_id: BOT.to_owned(),
                bot_name: None,
                check_policy: crate::support::admit_every_call(),
                now: None,
                unattended: false,
                disclose_browser_tools: false,
                rules: Arc::new(|| Ok(default_bot_rules())),
                live_approval: Arc::new(|tool_name, check| {
                    Box::pin(async move {
                        if tool_name == "computer" { Ok(Some(bot_computer_action(&check, None))) } else { Ok(None) }
                    })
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
        let models = FauxModels::new(vec![capture_call("look"), place_order(), faux_text("not ordered")]);
        let (harness, root) = open_memory_harness(models, registry);
        root.submit(SubmitInput::input("order it").with_request_id("desk-1")).await.unwrap().wait().await.unwrap();
        assert_eq!(approvals.lock().unwrap().len(), 1);
        assert!(computer.events().is_empty());
        harness.close().await.unwrap();
    }

    // 3. Routine (unattended): no card, no click; result explains what the person needs to do.
    {
        let computer = fake_computer();
        let candidates = computer.candidates(true, false, None).await;
        let approvals = Arc::new(Mutex::new(Vec::<String>::new()));
        let approvals_c = Arc::clone(&approvals);
        let registry = registry_with(candidates);
        install_bot_extension(
            &registry,
            BotExtensionConfig {
                bot_id: BOT.to_owned(),
                bot_name: None,
                check_policy: crate::support::admit_every_call(),
                now: None,
                unattended: true,
                disclose_browser_tools: false,
                rules: Arc::new(|| Ok(default_bot_rules())),
                live_approval: Arc::new(|tool_name, check| {
                    Box::pin(async move {
                        if tool_name == "computer" { Ok(Some(bot_computer_action(&check, None))) } else { Ok(None) }
                    })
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
        let models = FauxModels::new(vec![capture_call("look"), place_order(), faux_text("told them")]);
        let (harness, root) = open_memory_harness(models, registry);
        root.submit(SubmitInput::input("order it").with_request_id(ROUTINE)).await.unwrap().wait().await.unwrap();
        assert!(approvals.lock().unwrap().is_empty());
        assert!(computer.events().is_empty());
        assert_eq!(computer.captures(), 1, "the routine still looked at its computer");
        assert_eq!(computer.reasons(), vec![BotComputerStartReason::Routine], "the computer started for the routine");
        let entries = root.context(None).unwrap().entries;
        let computer_results: Vec<Value> =
            tool_results(&entries).into_iter().filter(|r| r["toolName"].as_str() == Some("computer")).collect();
        let order = &computer_results[1];
        assert_eq!(order["isError"].as_bool(), Some(true));
        let text: String = order["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(&rule_ask_unattended_block(&label)), "{text}");
        harness.close().await.unwrap();
    }
}

/// ts: typing a password in its computer hands the step to the person, and the card never shows the text
#[tokio::test]
async fn typing_a_password_in_its_computer_hands_the_step_to_the_person_and_the_card_never_shows_the_text() {
    use aiden_bot_runtime::bot_computer_approval::bot_computer_action;
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::bot_handoffs::{BotHandoffs, rule_handoff_request};
    use aiden_bots::rules::types::default_bot_rules;

    let computer = fake_computer();
    let handoffs = BotHandoffs::new();
    let handoffs_c = handoffs.clone();
    let candidates = computer.candidates(false, false, None).await;
    let registry = registry_with(candidates);
    install_bot_extension(
        &registry,
        BotExtensionConfig {
            bot_id: BOT.to_owned(),
            bot_name: None,
            check_policy: crate::support::admit_every_call(),
            now: None,
            unattended: false,
            disclose_browser_tools: false,
            rules: Arc::new(|| Ok(default_bot_rules())),
            live_approval: Arc::new(|tool_name, check| {
                Box::pin(async move {
                    if tool_name == "computer" { Ok(Some(bot_computer_action(&check, None))) } else { Ok(None) }
                })
            }),
            plan_cover: None,
            approve: None,
            system_sections: None,
            memory_section: None,
            prompt_tail: None,
            request_handoff: Some(Arc::new(move |req| {
                let handoffs = handoffs_c.clone();
                Box::pin(
                    async move { handoffs.request(rule_handoff_request(req, None)).await.map_err(|e| e.to_string()) },
                )
            })),
        },
    );
    let models = FauxModels::new(vec![
        faux_tool_use(vec![faux_call(
            "type",
            "computer",
            json!({ "action": "type", "text": "hunter2", "intent": "Type the account password" }),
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
    assert!(!card.to_value().to_string().contains("hunter2"));
    assert!(card.open.is_none(), "the VNC lane has no page to open");
    let _ = handoffs.answer(BOT, &card.wait_id, &json!({ "outcome": "done" }));
    run.wait().await.unwrap();
    assert!(computer.events().is_empty(), "the Bot never typed it");
    harness.close().await.unwrap();
}
