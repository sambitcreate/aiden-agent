//! port-of: main/services/bot-runtime/bot-computer-handoff.test.ts

use std::collections::BTreeMap;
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
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerTakeOverSource, BotComputerVncEndpoint, CaptureOptions,
    KeyEvent, PointerEvent,
};
use aiden_bot_runtime::bot_computer_handoff::{
    BotComputerHandoffDeps, BotComputerHandoffHost, BotComputerHandoffOpener, bot_computer_sign_in_open_script,
    bot_computer_stop_shell_user_script, create_bot_computer_handoff_opener,
};
use aiden_bot_runtime::bot_handoffs::{BotHandoffRequest, BotHandoffs};
use aiden_bot_runtime::contracts::{
    BotHandoffAnswer, BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl,
};
use aiden_bot_runtime::error::{BotError, BotSignal};
use aiden_computer_use::driver::CuaDriverHostFactory;
use serde_json::json;

const BOT: &str = "bot:ada";
const BEN: &str = "bot:ben";
const SHARED: &str = "shared";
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

fn status_on(bot_id: &str, computer_id: &str) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: bot_id.to_owned(),
        vm_name: format!("aiden-{computer_id}"),
        computer_id: computer_id.to_owned(),
        computer_name: computer_id.to_owned(),
        shared: computer_id == SHARED,
        state: BotComputerRunState::Running,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    }
}

fn status() -> BotComputerStatus {
    status_on(BOT, BOT)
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
        state.commands.push(command.to_owned());
        state.held_during.push(controller);
        let fail_on = state.fail_on;
        let result = if command == guest_driver_suspend_script() {
            if fail_on == Some("suspend") {
                BotComputerGuestCommandResult { exit_code: Some(255), ..ok() }
            } else {
                ok()
            }
        } else if command == bot_computer_stop_shell_user_script() {
            if fail_on == Some("stop_shell_user") {
                BotComputerGuestCommandResult { exit_code: Some(76), ..ok() }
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

/// A sign-in card `bot_id` waits on.
fn ask_for(
    handoffs: &BotHandoffs,
    bot_id: &str,
    wait_id: &str,
) -> (BotSignal, impl Future<Output = Result<BotHandoffAnswer, BotError>> + use<>) {
    let controller = BotSignal::new();
    let answer = handoffs.request(BotHandoffRequest {
        bot_id: bot_id.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: format!("call-{wait_id}"),
        kind: BotHandoffKind::SignIn,
        action: "Sign in to github.com".to_owned(),
        why: None,
        open: Some(HandoffOpenUrl { url: ORIGIN.to_owned() }),
        origin: Some(ORIGIN.to_owned()),
        target: Some(BotHandoffTarget::Computer),
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: Some(controller.clone()),
    });
    (controller, answer)
}

struct Setup {
    control: BotComputerControlRegistry,
    handoffs: BotHandoffs,
    open: BotComputerHandoffOpener,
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

    fn ask(&self, wait_id: &str) -> (BotSignal, impl Future<Output = Result<BotHandoffAnswer, BotError>> + use<>) {
        ask_for(&self.handoffs, BOT, wait_id)
    }

    fn while_opening(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.state.lock().unwrap().before_open = Some(Box::new(callback));
    }

    fn commands(&self) -> Vec<String> {
        self.state.lock().unwrap().commands.clone()
    }
}

/// main: Open takes the computer over, stops the screen helper and aiden-bot processes, then opens Chromium
#[tokio::test]
async fn open_takes_the_computer_over_stops_what_the_bot_left_running_then_opens_the_site() {
    let h = Setup::new(Options::default());
    let _card = h.ask("wait-1");
    assert!((h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap());
    let state = h.state.lock().unwrap();
    assert_eq!(state.starts, vec![BotComputerStartReason::Viewer]);
    assert_eq!(
        state.commands,
        vec![
            guest_driver_suspend_script(),
            bot_computer_stop_shell_user_script(),
            bot_computer_sign_in_open_script(ORIGIN)
        ]
    );
    assert_eq!(state.held_during, vec![BotComputerController::Person; 3]);
    assert_eq!(h.control.controller(BOT), BotComputerController::Person);
    assert_eq!(h.control.taken_over_by(BOT), Some(BotComputerTakeOverSource::SignIn));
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
    assert_eq!(h.control.taken_over_by(BOT), Some(BotComputerTakeOverSource::SignIn));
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
    h.control.take_over(BOT, BotComputerTakeOverSource::Viewer);
    h.handoffs.answer(BOT, "wait-1", &json!({ "outcome": "done" }));
    card.await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Person);
    assert_eq!(h.control.taken_over_by(BOT), Some(BotComputerTakeOverSource::Viewer));
}

/// ts: if the helper can't be stopped or the page can't open, nothing opens and the Bot gets its computer back
#[tokio::test]
async fn if_the_helper_cant_be_stopped_or_the_page_cant_open_nothing_opens_and_the_bot_gets_its_computer_back() {
    for fail_on in ["suspend", "stop_shell_user", "open"] {
        let h = Setup::new(Options { fail_on: Some(fail_on), ..Options::default() });
        let _card = h.ask("wait-1");
        assert!(!(h.open)(BOT.to_owned(), "wait-1".to_owned(), Some(ORIGIN.to_owned())).await.unwrap(), "{fail_on}");
        assert_eq!(h.control.controller(BOT), BotComputerController::Bot, "{fail_on}");
        assert_eq!(h.errors.lock().unwrap().len(), 1);
        match fail_on {
            "suspend" => assert_eq!(h.commands(), vec![guest_driver_suspend_script()]),
            "stop_shell_user" => {
                assert_eq!(h.commands(), vec![guest_driver_suspend_script(), bot_computer_stop_shell_user_script()]);
            }
            _ => {}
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

/// Runs a guest script here, with only `path` and `/home/lume` to go by.
fn sh(script: &str, path: &str) -> std::process::Output {
    std::process::Command::new("/bin/sh")
        .args(["-c", script])
        .env_clear()
        .envs([("PATH", path), ("HOME", "/home/lume")])
        .output()
        .unwrap()
}

/// main: Linux open script launches Chromium detached on DISPLAY=:0 with quoted URL and fails closed when missing
#[tokio::test]
async fn the_open_script_starts_chromium_on_the_guests_desktop_with_the_url_as_one_argument() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let (out, chromium) = (dir.path().join("chromium.args"), bin.join("chromium"));
    let names = [
        "DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "ACCESSIBILITY_ENABLED",
        "GNOME_ACCESSIBILITY",
    ];
    let told: String = names.iter().map(|name| format!("printf '{name}=%s\\n' \"${name}\"\n")).collect();
    // Written whole before it gets its name, so the test never reads half of it.
    let file = out.display();
    let fake =
        format!("#!/bin/sh\n{{\n{told}printf '%s\\n' \"$@\"\n}} > '{file}.part'\n/bin/mv '{file}.part' '{file}'\n");
    std::fs::write(&chromium, fake).unwrap();
    std::fs::set_permissions(&chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

    let url = "https://example.com/$(touch pwned)'x";
    let ran = sh(&bot_computer_sign_in_open_script(url), &format!("{}:/usr/bin:/bin", bin.display()));
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    for _ in 0..500 {
        if out.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let uid = sh("/usr/bin/id -u", "/usr/bin:/bin").stdout;
    let uid = String::from_utf8(uid).unwrap().trim().to_owned();
    let argv = std::fs::read_to_string(&out).expect("the fake Chromium ran");
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        [
            "DISPLAY=:0",
            "XAUTHORITY=/home/lume/.Xauthority",
            &format!("XDG_RUNTIME_DIR=/run/user/{uid}"),
            &format!("DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus"),
            "ACCESSIBILITY_ENABLED=1",
            "GNOME_ACCESSIBILITY=1",
            "--new-window",
            url,
        ]
    );

    let missing = sh(&bot_computer_sign_in_open_script(url), &dir.path().join("empty").display().to_string());
    assert_eq!(missing.status.code(), Some(127), "no page is said to be open without a browser");
}

/// This Mac has no `aiden-bot` user, so the script stops before it ends any process.
#[test]
fn a_computer_without_the_bots_shell_user_opens_nothing() {
    let missing = sh(&bot_computer_stop_shell_user_script(), "/usr/bin:/bin");
    assert_eq!(missing.status.code(), Some(76));
}

/* ───────────────────────────── shared computers ───────────────────────────── */

type Assignments = Arc<Mutex<BTreeMap<String, String>>>;
type BootHook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Running computers, by the Bots on them.
struct Pool {
    on: Assignments,
    during_boot: BootHook,
    commands: Arc<Mutex<Vec<String>>>,
}

impl BotComputerHandoffHost for Pool {
    fn computer(&self, bot_id: &str) -> Pin<Box<dyn Future<Output = Option<BotComputerStatus>> + Send>> {
        let status = self.on.lock().unwrap().get(bot_id).map(|computer| status_on(bot_id, computer));
        Box::pin(async move { status })
    }

    fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerConnection, BotComputerError>> + Send>> {
        let hook = self.during_boot.lock().unwrap().take();
        Box::pin(async move {
            if let Some(hook) = hook {
                hook();
            }
            Ok(connection())
        })
    }

    fn run_guest_command(
        &self,
        _bot_id: &str,
        command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerGuestCommandResult, BotComputerError>> + Send>> {
        self.commands.lock().unwrap().push(command.to_owned());
        Box::pin(async { Ok(ok()) })
    }
}

struct SharedSetup {
    control: BotComputerControlRegistry,
    handoffs: BotHandoffs,
    open: BotComputerHandoffOpener,
    on: Assignments,
    during_boot: BootHook,
    commands: Arc<Mutex<Vec<String>>>,
}

impl SharedSetup {
    /// Ada and Ben are both on the shared computer.
    fn new() -> Self {
        let on: Assignments = Arc::new(Mutex::new([BOT, BEN].map(|bot| (bot.to_owned(), SHARED.to_owned())).into()));
        let control = BotComputerControlRegistry::new();
        let (scope_of, bots_of) = (Arc::clone(&on), Arc::clone(&on));
        control.set_scope_resolver(
            move |bot: &str| scope_of.lock().unwrap().get(bot).cloned().unwrap_or_else(|| bot.to_owned()),
            move |scope: &str| {
                let on = bots_of.lock().unwrap();
                on.iter().filter(|(_, computer)| *computer == scope).map(|(bot, _)| bot.clone()).collect()
            },
        );
        let handoffs = BotHandoffs::new();
        let (during_boot, commands) = (BootHook::default(), Arc::<Mutex<Vec<String>>>::default());
        let open = create_bot_computer_handoff_opener(BotComputerHandoffDeps {
            host: Arc::new(Pool {
                on: Arc::clone(&on),
                during_boot: Arc::clone(&during_boot),
                commands: Arc::clone(&commands),
            }),
            control: control.clone(),
            handoffs: handoffs.clone(),
            enabled: true,
            on_error: None,
        });
        Self { control, handoffs, open, on, during_boot, commands }
    }

    async fn open(&self, bot_id: &str, wait_id: &str) -> bool {
        (self.open)(bot_id.to_owned(), wait_id.to_owned(), Some(ORIGIN.to_owned())).await.unwrap()
    }

    fn done(&self, bot_id: &str, wait_id: &str) {
        self.handoffs.answer(bot_id, wait_id, &json!({ "outcome": "done" }));
    }

    fn move_ada(&self, computer: &str) {
        self.on.lock().unwrap().insert(BOT.to_owned(), computer.to_owned());
    }

    fn holds(&self, computer: &str) -> BotComputerController {
        self.control.controller_for_scope(computer)
    }

    async fn until_given_back(&self, computer: &str) {
        for _ in 0..500 {
            if self.holds(computer) == BotComputerController::Bot {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{computer} is never given back");
    }
}

/// main: two Bots sharing one VM keep person sign-in control until both sign-in cards settle
#[tokio::test]
async fn a_shared_computer_stays_with_the_person_until_both_bots_cards_settle() {
    let h = SharedSetup::new();
    let (_ada, ada_card) = ask_for(&h.handoffs, BOT, "wait-ada");
    let (_ben, ben_card) = ask_for(&h.handoffs, BEN, "wait-ben");
    assert!(h.open(BOT, "wait-ada").await);
    assert!(h.open(BEN, "wait-ben").await);
    assert_eq!(h.holds(SHARED), BotComputerController::Person);

    h.done(BOT, "wait-ada");
    ada_card.await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    for bot in [BOT, BEN] {
        assert_eq!(h.control.controller(bot), BotComputerController::Person, "Ben's card is still open");
    }
    assert_eq!(h.control.taken_over_by(BEN), Some(BotComputerTakeOverSource::SignIn));

    h.done(BEN, "wait-ben");
    ben_card.await.unwrap();
    h.until_given_back(SHARED).await;
    assert_eq!(h.control.controller(BOT), BotComputerController::Bot);
    assert_eq!(h.control.controller(BEN), BotComputerController::Bot);
}

/// main: reassigning a Bot off a shared VM while its sign-in card is open still releases the original VM when the card settles
#[tokio::test]
async fn moving_a_bot_while_its_card_is_open_still_gives_back_the_computer_it_was_on() {
    let h = SharedSetup::new();
    let (_ada, card) = ask_for(&h.handoffs, BOT, "wait-move");
    assert!(h.open(BOT, "wait-move").await);
    h.move_ada("vm-dedicated");
    assert_eq!(h.holds(SHARED), BotComputerController::Person);
    assert_eq!(h.control.controller(BEN), BotComputerController::Person);

    h.done(BOT, "wait-move");
    card.await.unwrap();
    h.until_given_back(SHARED).await;
    assert_eq!(h.control.controller(BEN), BotComputerController::Bot, "Ben isn't locked out");
}

/// main: mid-boot withdrawal never takes over, mid-boot reassignment tracks the new scope, and Open again releases the previous scope
#[tokio::test]
async fn what_changes_while_the_computer_starts_decides_which_one_is_held() {
    let h = SharedSetup::new();

    // The card is withdrawn while the computer starts: nothing is taken and nothing runs.
    let (_signal, withdrawn) = ask_for(&h.handoffs, BOT, "wait-withdrawn");
    let handoffs = h.handoffs.clone();
    *h.during_boot.lock().unwrap() = Some(Box::new(move || {
        handoffs.answer(BOT, "wait-withdrawn", &json!({ "outcome": "skipped" }));
    }));
    assert!(!h.open(BOT, "wait-withdrawn").await);
    withdrawn.await.unwrap();
    assert_eq!(h.holds(SHARED), BotComputerController::Bot);
    assert!(h.commands.lock().unwrap().is_empty());

    // Ada moves while the computer starts: her new computer is the one held.
    let (_signal, moved) = ask_for(&h.handoffs, BOT, "wait-moved");
    let on = Arc::clone(&h.on);
    *h.during_boot.lock().unwrap() = Some(Box::new(move || {
        on.lock().unwrap().insert(BOT.to_owned(), "vm-2".to_owned());
    }));
    assert!(h.open(BOT, "wait-moved").await);
    assert_eq!(h.holds(SHARED), BotComputerController::Bot);
    assert_eq!(h.holds("vm-2"), BotComputerController::Person);
    h.done(BOT, "wait-moved");
    moved.await.unwrap();
    h.until_given_back("vm-2").await;

    // Open again after a move lets go of the first computer at once.
    h.move_ada(SHARED);
    let (_signal, again) = ask_for(&h.handoffs, BOT, "wait-again");
    assert!(h.open(BOT, "wait-again").await);
    assert_eq!(h.holds(SHARED), BotComputerController::Person);
    h.move_ada("vm-3");
    assert!(h.open(BOT, "wait-again").await);
    assert_eq!(h.holds(SHARED), BotComputerController::Bot, "Ben has the shared computer again");
    assert_eq!(h.holds("vm-3"), BotComputerController::Person);
    h.done(BOT, "wait-again");
    again.await.unwrap();
    h.until_given_back("vm-3").await;
}
