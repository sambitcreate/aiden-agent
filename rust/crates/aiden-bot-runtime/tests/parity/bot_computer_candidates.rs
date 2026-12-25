//! port-of: main/services/bot-runtime/bot-computer-candidates.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_tool::{BotComputerToolState, ScreenOpenError};
use aiden_bot_computers::control::{BOT_COMPUTER_GIVE_BACK_NOTE, BotComputerControlRegistry};
use aiden_bot_computers::lease::ComputerLease;
use aiden_bot_computers::shared::{BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus};
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerVncEndpoint,
};
use aiden_bot_runtime::bot_computer_candidates::{
    BotComputerCandidateInput, BotComputerHostServices, BotComputerSessionServices, BotComputerToolServices,
    bot_computer_candidates, bot_has_computer,
};
use aiden_bot_runtime::error::{BotError, BotResult};
use aiden_bot_runtime::tools::{BotToolCall, BotToolReplay, result_text, to_aiden_object};
use aiden_computer_use::contract::CuaDriverError;
use aiden_computer_use::driver::CuaDriverHostFactory;
use aiden_computer_use::driver::CuaDriverHostLike;
use serde_json::json;
use tokio_util::sync::CancellationToken;

const BOT: &str = "bot-1";

struct FakeDriver;

#[async_trait::async_trait]
impl CuaDriverHostFactory for FakeDriver {
    async fn create_host(&self, _cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        Err(CuaDriverError::new("unused", "unused"))
    }
}

#[derive(Clone, Copy)]
enum GuestDriver {
    None,
    Present,
    Unreadable,
}

struct Host {
    control: BotComputerControlRegistry,
    guest_driver: GuestDriver,
}

#[async_trait::async_trait]
impl BotComputerHostServices for Host {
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
            vm_name: "aiden-bot".to_owned(),
            computer_id: "bot-1".to_owned(),
            computer_name: "Research".to_owned(),
            shared: false,
            state: BotComputerRunState::Stopped,
            base_build: String::new(),
            outdated: false,
            last_used_at: None,
            controller: self.control.controller(bot_id),
            activity: None,
            active_bot_id: None,
            queue_position: None,
        }))
    }
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        Err(BotComputerError::new(
            BotComputerErrorCode::StartFailed,
            "no computer is started while the tools are built",
        ))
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
        Err(BotComputerError::new(BotComputerErrorCode::StartFailed, "no command runs while the tools are built"))
    }
    async fn guest_driver(&self, _bot_id: &str) -> BotResult<Option<Arc<dyn CuaDriverHostFactory>>> {
        match self.guest_driver {
            GuestDriver::None => Ok(None),
            GuestDriver::Present => Ok(Some(Arc::new(FakeDriver))),
            GuestDriver::Unreadable => Err(BotError::new("the base can't be read")),
        }
    }
}

struct Sessions;

#[async_trait::async_trait]
impl BotComputerSessionServices for Sessions {
    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        Err(ScreenOpenError::Other("no screen opens while the tools are built".to_owned()))
    }
    fn record_pointer(&self, _bot_id: &str, _pointer: BotComputerPointer) {}
    fn set_activity(&self, _bot_id: &str, _text: Option<&str>) {}
}

struct FakeServices {
    loads: Arc<Mutex<u32>>,
    control: BotComputerControlRegistry,
    guest_driver: GuestDriver,
}

impl FakeServices {
    fn new(guest_driver: GuestDriver) -> Self {
        Self { loads: Arc::new(Mutex::new(0)), control: BotComputerControlRegistry::new(), guest_driver }
    }

    fn loads(&self) -> u32 {
        *self.loads.lock().unwrap()
    }

    fn computers(&self) -> Arc<dyn Fn() -> BotComputerToolServices + Send + Sync> {
        let loads = Arc::clone(&self.loads);
        let control = self.control.clone();
        let guest_driver = self.guest_driver;
        Arc::new(move || {
            *loads.lock().unwrap() += 1;
            let control_clone = control.clone();
            BotComputerToolServices {
                host: Arc::new(Host { control: control_clone, guest_driver }),
                sessions: Arc::new(Sessions),
                control: control.clone(),
            }
        })
    }
}

fn turn(services: &FakeServices) -> BotComputerCandidateInput {
    let mut input = base_turn(services);
    input.supports_images = true;
    input
}

fn base_turn(services: &FakeServices) -> BotComputerCandidateInput {
    BotComputerCandidateInput {
        granted: true,
        has_computer: true,
        supports_images: true,
        routine: false,
        unattended: false,
        computers: services.computers(),
        state: Arc::new(BotComputerToolState::new),
        bot_name: Arc::new(|_| Box::pin(async { "Ada".to_owned() })),
        unattended_wait_ms: None,
    }
}

fn names(candidates: &[aiden_bot_runtime::tools::BotToolCandidate]) -> Vec<String> {
    candidates.iter().map(|candidate| candidate.tool.name().to_owned()).collect()
}

/// ts: a turn gets the computer tools only when the Bot's access grants the computer and it has one
#[tokio::test]
async fn a_turn_gets_the_computer_tools_only_when_the_bots_access_grants_the_computer_and_it_has_one() {
    for (granted, has_computer) in [(false, true), (true, false), (false, false)] {
        let services = FakeServices::new(GuestDriver::None);
        let mut input = turn(&services);
        input.granted = granted;
        input.has_computer = has_computer;
        let candidates = bot_computer_candidates(BOT, input).await.unwrap();
        assert!(candidates.is_empty());
        assert_eq!(services.loads(), 0, "the Bot computer services are never loaded for a turn without the tools");
    }
    let services = FakeServices::new(GuestDriver::None);
    let candidates = bot_computer_candidates(BOT, turn(&services)).await.unwrap();
    assert_eq!(names(&candidates), vec!["computer", "computer_shell"]);
    assert!(candidates.iter().all(|candidate| candidate.replay == Some(BotToolReplay::Unsafe)));
}

/// ts: a model that can't take images gets the shell alone
#[tokio::test]
async fn a_model_that_cant_take_images_gets_the_shell_alone() {
    let services = FakeServices::new(GuestDriver::None);
    let mut input = turn(&services);
    input.supports_images = false;
    let candidates = bot_computer_candidates(BOT, input).await.unwrap();
    assert_eq!(names(&candidates), vec!["computer_shell"]);
}

/// ts: the computer is declared with the same guidance on attended and unattended turns
#[tokio::test]
async fn the_computer_is_declared_with_the_same_guidance_on_attended_and_unattended_turns() {
    async fn declared(
        services: &FakeServices,
        mutate: impl FnOnce(&mut BotComputerCandidateInput),
    ) -> Vec<(String, String, String)> {
        let mut input = turn(services);
        mutate(&mut input);
        let candidates = bot_computer_candidates(BOT, input).await.unwrap();
        candidates
            .iter()
            .map(|candidate| {
                (
                    candidate.tool.name().to_owned(),
                    candidate.tool.description().to_owned(),
                    serde_json::to_string(&aiden_bot_runtime::tools::to_serde(candidate.tool.parameters())).unwrap(),
                )
            })
            .collect()
    }
    let services = FakeServices::new(GuestDriver::None);
    let attended = declared(&services, |_| {}).await;
    assert_eq!(declared(&services, |input| input.routine = true).await, attended);
    assert_eq!(declared(&services, |input| input.unattended = true).await, attended);
    let guidance = &attended.iter().find(|(name, _, _)| name == "computer").unwrap().1;
    assert!(guidance.contains("hand_off"));
    let lower = guidance.to_lowercase();
    let watching = lower.find("nobody is watching").unwrap();
    let never = lower.find("never enter passwords").unwrap();
    assert!(watching < never);
    assert!(!lower[watching..never].contains('.'));
}

/// ts: the element lane is described only for a computer whose base passed its probe
#[tokio::test]
async fn the_element_lane_is_described_only_for_a_computer_whose_base_passed_its_probe() {
    async fn description(guest_driver: GuestDriver) -> String {
        let services = FakeServices::new(guest_driver);
        let candidates = bot_computer_candidates(BOT, turn(&services)).await.unwrap();
        candidates[0].tool.description().to_owned()
    }
    assert!(description(GuestDriver::Present).await.contains("has element control"));
    assert!(!description(GuestDriver::None).await.contains("has element control"));
    assert!(!description(GuestDriver::Unreadable).await.contains("has element control"));
}

struct ReadingHost {
    behavior: ReadingBehavior,
}

enum ReadingBehavior {
    One,
    None,
    Error,
}

#[async_trait::async_trait]
impl BotComputerHostServices for ReadingHost {
    async fn acquire_lease(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        Ok(None)
    }
    async fn computer(&self, bot_id: &str) -> BotResult<Option<BotComputerStatus>> {
        match self.behavior {
            ReadingBehavior::One => Ok(Some(BotComputerStatus {
                bot_id: bot_id.to_owned(),
                vm_name: "aiden-bot".to_owned(),
                computer_id: "bot-1".to_owned(),
                computer_name: "Research".to_owned(),
                shared: false,
                state: BotComputerRunState::Running,
                base_build: String::new(),
                outdated: false,
                last_used_at: None,
                controller: BotComputerController::Bot,
                activity: None,
                active_bot_id: None,
                queue_position: None,
            })),
            ReadingBehavior::None => Ok(None),
            ReadingBehavior::Error => Err(BotError::new("the computer's state can't be read")),
        }
    }
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        Err(BotComputerError::new(BotComputerErrorCode::StartFailed, "unused"))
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
        Err(BotComputerError::new(BotComputerErrorCode::StartFailed, "unused"))
    }
    async fn guest_driver(&self, _bot_id: &str) -> BotResult<Option<Arc<dyn CuaDriverHostFactory>>> {
        Ok(None)
    }
}

/// ts: a Bot has a computer only where Bot computers exist and its state reads as one
#[tokio::test]
async fn a_bot_has_a_computer_only_where_bot_computers_exist_and_its_state_reads_as_one() {
    let loaded = Arc::new(Mutex::new(0u32));
    let reading = |behavior: ReadingBehavior| {
        let loaded = Arc::clone(&loaded);
        move || {
            *loaded.lock().unwrap() += 1;
            Arc::new(ReadingHost { behavior }) as Arc<dyn BotComputerHostServices>
        }
    };
    assert!(!bot_has_computer(BOT, || false, reading(ReadingBehavior::One)).await);
    assert_eq!(*loaded.lock().unwrap(), 0, "where Bot computers don't exist, their services are never built");
    assert!(bot_has_computer(BOT, || true, reading(ReadingBehavior::One)).await);
    assert!(!bot_has_computer(BOT, || true, reading(ReadingBehavior::None)).await);
    assert!(
        !bot_has_computer(BOT, || true, reading(ReadingBehavior::Error)).await,
        "an unreadable state counts as no computer"
    );
}

fn call_serving(request_id: &str) -> BotToolCall {
    let id = request_id.to_owned();
    let mut call = BotToolCall::new("call", aiden_bot_runtime::error::BotSignal::new());
    call.run_request_ids = Some(Arc::new(move || Ok(vec![Some(id.clone())])));
    call
}

async fn within<F: std::future::Future>(future: F, ms: u64) -> Option<F::Output> {
    tokio::time::timeout(Duration::from_millis(ms), future).await.ok()
}

/// ts: the run a call serves decides how long it waits for Give back, and a routine or Telegram run waits once across both tools
#[tokio::test]
async fn the_run_a_call_serves_decides_how_long_it_waits_for_give_back_and_a_routine_or_telegram_run_waits_once_across_both_tools()
 {
    for request_id in [
        "routine:task-1:2026-10-07T09:00:00.000Z",
        "tg:bot:1:0:5",
        "bot:J:1:00112233-4455-4677-8899-aabbccddeeff",
        "botreply:00112233-4455-4677-8899-aabbccddeeff",
    ] {
        let services = FakeServices::new(GuestDriver::None);
        let mut input = turn(&services);
        input.unattended_wait_ms = Some(300);
        let candidates = bot_computer_candidates(BOT, input).await.unwrap();
        services.control.take_over(BOT, aiden_bot_computers::types::BotComputerTakeOverSource::Viewer);
        let run = call_serving(request_id);
        let computer_tool = candidates[0].bind_call(run.clone());
        let first = within(
            computer_tool.execute(
                "look",
                to_aiden_object(json!({ "action": "capture" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            ),
            5_000,
        )
        .await;
        assert!(first.is_some(), "{request_id}");
        let first = first.unwrap().unwrap();
        assert!(result_text(&first).contains("still using Ada's computer"), "{request_id}");
        let shell_tool = candidates[1].bind_call(run);
        let second = within(
            shell_tool.execute(
                "ls",
                to_aiden_object(json!({ "command": "ls", "description": "List" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            ),
            150,
        )
        .await;
        assert!(second.is_some(), "{request_id}: the shell gives up at once");
        assert!(result_text(&second.unwrap().unwrap()).contains("still using Ada's computer"), "{request_id}");
        assert_eq!(services.control.controller(BOT), BotComputerController::Person, "the person keeps the computer");
    }
    let services = FakeServices::new(GuestDriver::None);
    let mut input = turn(&services);
    input.unattended_wait_ms = Some(50);
    let candidates = bot_computer_candidates(BOT, input).await.unwrap();
    services.control.take_over(BOT, aiden_bot_computers::types::BotComputerTakeOverSource::Viewer);
    let computer_tool = candidates[0].bind_call(call_serving("desk-1"));
    let waiting = tokio::spawn(async move {
        computer_tool
            .execute("look", to_aiden_object(json!({ "action": "capture" })), CancelSignal::new(), ToolUpdates::new())
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!waiting.is_finished(), "an attended run keeps waiting");
    services.control.give_back(BOT);
    let result = waiting.await.unwrap().unwrap();
    assert_eq!(result_text(&result), BOT_COMPUTER_GIVE_BACK_NOTE);
}

/// A running computer whose command only ends when its caller cancels it.
struct Busy {
    started: Arc<tokio::sync::Notify>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl BotComputerHostServices for Busy {
    async fn acquire_lease(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        Ok(None)
    }
    async fn computer(&self, _bot_id: &str) -> BotResult<Option<BotComputerStatus>> {
        Ok(None)
    }
    async fn ensure_running(
        &self,
        bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        Ok(BotComputerConnection {
            vm_name: bot_id.to_owned(),
            ip: "127.0.0.1".to_owned(),
            vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port: 5901, password: "unused".to_owned() },
            ssh: BotComputerSshEndpoint { host: "127.0.0.1".to_owned(), user: "lume".to_owned() },
        })
    }
    fn touch(&self, _bot_id: &str) {}
    async fn run_guest_command(
        &self,
        _bot_id: &str,
        _command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        self.started.notify_one();
        while !cancel.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        Err(BotComputerError::new(BotComputerErrorCode::StartFailed, "stopped"))
    }
    async fn guest_driver(&self, _bot_id: &str) -> BotResult<Option<Arc<dyn CuaDriverHostFactory>>> {
        Ok(None)
    }
}

/// rust-only: stopping the turn cancels the command running in the Bot's computer
#[tokio::test]
async fn stopping_the_turn_cancels_the_command_running_in_the_bots_computer() {
    let services = FakeServices::new(GuestDriver::None);
    let started = Arc::new(tokio::sync::Notify::new());
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (host_started, host_cancelled, control) = (started.clone(), cancelled.clone(), services.control.clone());
    let mut input = turn(&services);
    input.computers = Arc::new(move || BotComputerToolServices {
        host: Arc::new(Busy { started: host_started.clone(), cancelled: host_cancelled.clone() }),
        sessions: Arc::new(Sessions),
        control: control.clone(),
    });
    let candidates = bot_computer_candidates(BOT, input).await.unwrap();
    let shell = candidates[1].bind_call(call_serving("desk-1"));
    let stop = CancelSignal::new();
    let signal = stop.clone();
    let running = tokio::spawn(async move {
        let command = to_aiden_object(json!({ "command": "sleep 600", "description": "Wait" }));
        shell.execute("sh", command, signal, ToolUpdates::new()).await
    });
    started.notified().await;
    stop.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(5), running).await;
    assert!(ended.is_ok(), "the call ends with the turn");
    assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst), "the guest command was cancelled");
}
