//! port-of: main/services/bot-runtime/bot-computer-handoff.test.ts

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_tool::{
    BotComputerTool, BotComputerToolState, BotComputerToolTurn, ComputerToolHostPort, ScreenOpenError,
};
use aiden_bot_computers::control::{BOT_COMPUTER_GIVE_BACK_NOTE, BotComputerControlRegistry};
use aiden_bot_computers::guest_driver_install::guest_driver_suspend_script;
use aiden_bot_computers::shared::{BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus};
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult,
    BotComputerScreen, BotComputerSshEndpoint, BotComputerStartReason, BotComputerVncEndpoint, CaptureOptions,
    KeyEvent, PointerEvent,
};
use aiden_bot_runtime::bot_computer_handoff::{
    BotComputerHandoffDeps, BotComputerHandoffHost, bot_computer_sign_in_open_script,
    create_bot_computer_handoff_opener,
};
use aiden_bot_runtime::bot_handoffs::BotHandoffs;
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffTarget, HandoffOpenUrl};
use aiden_bot_runtime::error::BotSignal;
use aiden_computer_use::driver::CuaDriverHostFactory;
use serde_json::json;

const BOT: &str = "bot:ada";
const ORIGIN: &str = "https://github.com";

fn connection() -> BotComputerConnection {
    BotComputerConnection {
        vm_name: "aiden-bot-ada".to_owned(),
        ip: "192.168.64.5".to_owned(),
        vnc: BotComputerVncEndpoint {
            host: "127.0.0.1".to_owned(),
            port: 5901,
            password: "vnc-secret-1234".to_owned(),
        },
        ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
    }
}

fn status() -> BotComputerStatus {
    BotComputerStatus {
        bot_id: BOT.to_owned(),
        vm_name: "aiden-bot-ada".to_owned(),
        state: BotComputerRunState::Stopped,
        base_build: String::new(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
    }
}

fn ok() -> BotComputerGuestCommandResult {
    BotComputerGuestCommandResult {
        exit_code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
    }
}

struct HostState {
    has_computer: bool,
    fail_on: Option<&'static str>,
    commands: Vec<String>,
    starts: Vec<BotComputerStartReason>,
    held_during: Vec<BotComputerController>,
    before_open: Option<Box<dyn Fn() + Send + Sync>>,
    control: BotComputerControlRegistry,
}

struct Host(Arc<Mutex<HostState>>);

impl BotComputerHandoffHost for Host {
    fn computer(&self, _bot_id: &str) -> Pin<Box<dyn Future<Output = Option<BotComputerStatus>> + Send>> {
        let has = self.0.lock().unwrap().has_computer;
        Box::pin(async move { has.then(status) })
    }

    fn ensure_running(
        &self,
        _bot_id: &str,
        reason: BotComputerStartReason,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerConnection, BotComputerError>> + Send>> {
        self.0.lock().unwrap().starts.push(reason);
        Box::pin(async { Ok(connection()) })
    }

    fn run_guest_command(
        &self,
        _bot_id: &str,
        command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerGuestCommandResult, BotComputerError>> + Send>> {
        let mut state = self.0.lock().unwrap();
        let controller = state.control.controller(BOT);
        let held = BotComputerController::Person;
        let _ = held;
        state.commands.push(command.to_owned());
        state.held_during.push(controller);
        let fail_on = state.fail_on;
        let result = if command == guest_driver_suspend_script() {
            if fail_on == Some("suspend") {
                BotComputerGuestCommandResult { exit_code: Some(255), ..ok() }
            } else {
                ok()
            }
        } else {
            let before_open = state.before_open.take();
            drop(state);
            if let Some(before_open) = before_open {
                before_open();
            }
            if fail_on == Some("open") { BotComputerGuestCommandResult { exit_code: Some(1), ..ok() } } else { ok() }
        };
        Box::pin(async move { Ok(result) })
    }
}

struct Options {
    enabled: bool,
    has_computer: bool,
    fail_on: Option<&'static str>,
}

impl Default for Options {
    fn default() -> Self {
        Self { enabled: true, has_computer: true, fail_on: None }
    }
}

struct Setup {
    control: BotComputerControlRegistry,
    handoffs: BotHandoffs,
    open: aiden_bot_runtime::bot_computer_handoff::BotComputerHandoffOpener,
    state: Arc<Mutex<HostState>>,
    errors: Arc<Mutex<Vec<String>>>,
}

impl Setup {
    fn new(options: Options) -> Self {
        let control = BotComputerControlRegistry::new();
        let handoffs = BotHandoffs::new();
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let state = Arc::new(Mutex::new(HostState {
            has_computer: options.has_computer,
            fail_on: options.fail_on,
            commands: Vec::new(),
            starts: Vec::new(),
            held_during: Vec::new(),
            before_open: None,
            control: control.clone(),
        }));
        let host: Arc<dyn BotComputerHandoffHost> = Arc::new(Host(Arc::clone(&state)));
        let error_sink = Arc::clone(&errors);
        let open = create_bot_computer_handoff_opener(BotComputerHandoffDeps {
            host,
            control: control.clone(),
            handoffs: handoffs.clone(),
            enabled: options.enabled,
            on_error: Some(Arc::new(move |message| error_sink.lock().unwrap().push(message))),
        });
        Self { control, handoffs, open, state, errors }
    }

    fn ask(
        &self,
        wait_id: &str,
    ) -> (
        BotSignal,
        impl Future<Output = Result<aiden_bot_runtime::contracts::BotHandoffAnswer, aiden_bot_runtime::error::BotError>>,
    ) {
        let controller = BotSignal::new();
        let answer = self.handoffs.request(aiden_bot_runtime::bot_handoffs::BotHandoffRequest {
            bot_id: BOT.to_owned(),
            wait_id: wait_id.to_owned(),
            tool_call_id: format!("call-{wait_id}"),
            kind: BotHandoffKind::SignIn,
            action: "Sign in to github.com".to_owned(),
            why: None,
            open: Some(HandoffOpenUrl { url: ORIGIN.to_owned() }),
            origin: Some(ORIGIN.to_owned()),
            target: Some(BotHandoffTarget::Computer),
            source: aiden_bot_runtime::contracts::BotHandoffSource::Tool,
            rule: None,
            browser_target: None,
            signal: Some(controller.clone()),
        });
        (controller, answer)
    }

    fn while_opening(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.state.lock().unwrap().before_open = Some(Box::new(callback));
    }

    fn commands(&self) -> Vec<String> {
        self.state.lock().unwrap().commands.clone()
    }
}

/// ts: Open takes the computer over, stops the screen helper, then opens the site in Safari
#[tokio::test]
async fn open_takes_the_computer_over_stops_the_screen_helper_then_opens_the_site_in_safari() {
    let h = Setup::new(Options::default());
    let _card = h.ask("wait-1");
    assert!((h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap());
    let state = h.state.lock().unwrap();
    assert_eq!(state.starts, vec![BotComputerStartReason::Viewer]);
    assert_eq!(state.commands, vec![guest_driver_suspend_script(), bot_computer_sign_in_open_script(ORIGIN)]);
    assert_eq!(state.held_during, vec![BotComputerController::Person, BotComputerController::Person]);
    assert_eq!(h.control.controller(BOT), BotComputerController::Person);
    assert_eq!(h.control.taken_over_by(BOT), Some(aiden_bot_computers::types::BotComputerTakeOverSource::SignIn));
}

/// ts: the computer is given back once the card is answered or withdrawn
#[tokio::test]
async fn the_computer_is_given_back_once_the_card_is_answered_or_withdrawn() {
    let h = Setup::new(Options::default());
    let (_controller, card) = h.ask("wait-1");
    (h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap();
    h.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Bot);

    let (controller, answer) = h.ask("wait-2");
    (h.open)(BOT.to_owned(), "wait-2".to_owned(), Some(ORIGIN.to_owned())).await.unwrap();
    assert_eq!(h.control.controller(BOT), BotComputerController::Person);
    controller.abort("Stopped");
    let error = answer.await.unwrap_err();
    assert_eq!(error.message(), "Stopped");
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Bot);
}

/// ts: a card asked again under the same wait id leaves the computer with the person signing in
#[tokio::test]
async fn a_card_asked_again_under_the_same_wait_id_leaves_the_computer_with_the_person_signing_in() {
    let h = Setup::new(Options::default());
    let _old = h.ask("wait-1");
    (h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap();
    let (_controller, again) = h.ask("wait-1");
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Person);
    assert_eq!(h.control.taken_over_by(BOT), Some(aiden_bot_computers::types::BotComputerTakeOverSource::SignIn));
    h.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    again.await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Bot);
}

/// ts: a person who gave the computer back and took it again from the viewer keeps it
#[tokio::test]
async fn a_person_who_gave_the_computer_back_and_took_it_again_from_the_viewer_keeps_it() {
    let h = Setup::new(Options::default());
    let (_controller, card) = h.ask("wait-1");
    (h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap();
    h.control.give_back(BOT);
    h.control.take_over(BOT, aiden_bot_computers::types::BotComputerTakeOverSource::Viewer);
    h.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Person);
    assert_eq!(h.control.taken_over_by(BOT), Some(aiden_bot_computers::types::BotComputerTakeOverSource::Viewer));
}

/// ts: if the helper can't be stopped or the page can't open, nothing opens and the Bot gets its computer back
#[tokio::test]
async fn if_the_helper_cant_be_stopped_or_the_page_cant_open_nothing_opens_and_the_bot_gets_its_computer_back() {
    for fail_on in ["suspend", "open"] {
        let h = Setup::new(Options { fail_on: Some(fail_on), ..Options::default() });
        let _card = h.ask("wait-1");
        assert!(!(h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap(), "{fail_on}");
        assert_eq!(h.control.controller(BOT), BotComputerController::Bot, "{fail_on}");
        assert_eq!(h.errors.lock().unwrap().len(), 1);
        if fail_on == "suspend" {
            assert_eq!(h.commands(), vec![guest_driver_suspend_script()]);
        }
    }
}

/// ts: a card answered while the page opened doesn't leave the computer with the person
#[tokio::test]
async fn a_card_answered_while_the_page_opened_doesnt_leave_the_computer_with_the_person() {
    let h = Setup::new(Options::default());
    let handoffs = h.handoffs.clone();
    let (_controller, card) = h.ask("wait-1");
    h.while_opening(move || {
        handoffs.answer(BOT, "wait-1", &json!({ "outcome": "skipped" }));
    });
    assert!((h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap());
    card.await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Bot);
}

/// ts: nothing opens without Bot computers, without the Bot's computer, or for a card no longer waiting
#[tokio::test]
async fn nothing_opens_without_bot_computers_without_the_bots_computer_or_for_a_card_no_longer_waiting() {
    for (enabled, has_computer) in [(false, true), (true, false)] {
        let h = Setup::new(Options { enabled, has_computer, fail_on: None });
        let _card = h.ask("wait-1");
        assert!(!(h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap());
        let state = h.state.lock().unwrap();
        assert!(state.starts.is_empty());
        assert!(state.commands.is_empty());
        drop(state);
        assert_eq!(h.control.controller(BOT), BotComputerController::Bot);
    }
    let h = Setup::new(Options::default());
    assert!(!(h.open)(BOT.to_owned(), "wait-gone".to_owned(), Some(ORIGIN.to_owned())).await.unwrap());
    assert!(h.state.lock().unwrap().starts.is_empty());
}

struct Screen {
    captures: Arc<Mutex<u32>>,
}

#[async_trait::async_trait]
impl BotComputerScreen for Screen {
    async fn capture(&self, options: CaptureOptions) -> Result<BotComputerCapture, String> {
        *self.captures.lock().unwrap() += 1;
        Ok(BotComputerCapture {
            image: b"jpeg".to_vec(),
            mime_type: "image/jpeg".to_owned(),
            width: options.max_width,
            height: 800,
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

struct ToolHost {
    captures: Arc<Mutex<u32>>,
}

#[async_trait::async_trait]
impl ComputerToolHostPort for ToolHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        Ok(connection())
    }
    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        Ok(Arc::new(Screen { captures: Arc::clone(&self.captures) }))
    }
    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        None
    }
    fn record_pointer(&self, _bot_id: &str, _pointer: BotComputerPointer) {}
    fn touch(&self, _bot_id: &str) {}
    fn set_activity(&self, _bot_id: &str, _text: Option<&str>) {}
    async fn guest_driver(&self, _bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        None
    }
}

/// ts: while the person signs in, the Bot's computer call waits and sees nothing; it resumes after the card is answered
#[tokio::test]
async fn while_the_person_signs_in_the_bots_computer_call_waits_and_sees_nothing_it_resumes_after_the_card_is_answered()
{
    let h = Setup::new(Options::default());
    let state = BotComputerToolState::new(&h.control);
    let captures = Arc::new(Mutex::new(0u32));
    let tool = Arc::new(BotComputerTool::new(
        BOT,
        "Ada",
        Arc::new(ToolHost { captures: Arc::clone(&captures) }),
        h.control.clone(),
        state,
        BotComputerToolTurn { routine: false, unattended: None, element_control: false, give_back_budget: None },
        None,
    ));
    let (_controller, card) = h.ask("wait-1");
    (h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap();
    let call = tokio::spawn({
        let tool = Arc::clone(&tool);
        async move { tool.execute(&json!({ "action": "capture" }), None).await }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(*captures.lock().unwrap(), 0, "no capture while the person signs in");
    h.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    let result = call.await.unwrap().unwrap();
    assert_eq!(result.text, BOT_COMPUTER_GIVE_BACK_NOTE);
    assert_eq!(*captures.lock().unwrap(), 0);
}

/// ts: the open command passes the site to Safari as one argument
#[test]
fn the_open_command_passes_the_site_to_safari_as_one_argument() {
    let url = "https://example.com/$(touch pwned)'x";
    let script = bot_computer_sign_in_open_script(url).replacen("/usr/bin/open ", "printf '%s\\n' ", 1);
    let output = std::process::Command::new("/bin/sh").args(["-c", &script]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let argv: Vec<&str> = stdout.trim_end().split('\n').collect();
    assert_eq!(argv, vec!["-b", "com.apple.Safari", url]);
}

#[allow(dead_code)]
fn _unused(_: VecDeque<()>, _: BotComputerErrorCode) {}
