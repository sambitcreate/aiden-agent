//! port-of: main/services/bot-computers/computer-shell-tool.test.ts
//! Parity tests for the Bot's `computer_shell` tool.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_shell_tool::{
    BOT_COMPUTER_SHELL_OUTPUT_BYTES, BOT_COMPUTER_SHELL_TIMEOUT_MS, BotComputerShellTool, ShellHostPort,
    ShellTurnOptions, bot_computer_shell_command, bounded_tool_output, format_bot_computer_shell_result,
};
use aiden_bot_computers::control::{BotComputerControlRegistry, BotComputerGiveBackBudget};
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerSshEndpoint,
    BotComputerStartReason, BotComputerTakeOverSource, BotComputerVncEndpoint,
};
use async_trait::async_trait;

mod linux;

#[derive(Debug, Clone)]
struct GuestCall {
    command: String,
    timeout_ms: u64,
    max_output_bytes: usize,
}

struct FakeShellHost {
    start_reasons: Mutex<Vec<BotComputerStartReason>>,
    calls: Mutex<Vec<GuestCall>>,
    respond: Box<dyn Fn(&GuestCall) -> Option<BotComputerGuestCommandResult> + Send + Sync>,
    delay_ms: Mutex<u64>,
    aborted: AtomicBool,
    touches: AtomicUsize,
}

impl FakeShellHost {
    fn with_result(res: BotComputerGuestCommandResult) -> Arc<Self> {
        Arc::new(Self {
            start_reasons: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            respond: Box::new(move |_| Some(res.clone())),
            delay_ms: Mutex::new(0),
            aborted: AtomicBool::new(false),
            touches: AtomicUsize::new(0),
        })
    }

    fn with_default() -> Arc<Self> {
        Arc::new(Self {
            start_reasons: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            respond: Box::new(|_| {
                Some(BotComputerGuestCommandResult {
                    exit_code: Some(0),
                    stdout: "ok\n".to_owned(),
                    stderr: String::new(),
                    timed_out: false,
                    truncated: false,
                })
            }),
            delay_ms: Mutex::new(0),
            aborted: AtomicBool::new(false),
            touches: AtomicUsize::new(0),
        })
    }

    fn touches(&self) -> usize {
        self.touches.load(Ordering::SeqCst)
    }

    fn calls(&self) -> Vec<GuestCall> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ShellHostPort for FakeShellHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.start_reasons.lock().unwrap().push(reason);
        Ok(BotComputerConnection {
            vm_name: "aiden-bot-ada".to_owned(),
            ip: "192.168.64.5".to_owned(),
            vnc: BotComputerVncEndpoint {
                host: "127.0.0.1".to_owned(),
                port: 5901,
                password: "vnc-secret-1234".to_owned(),
            },
            ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
        })
    }

    async fn run_guest_command(
        &self,
        _bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        let call = GuestCall { command: command.to_owned(), timeout_ms, max_output_bytes };
        self.calls.lock().unwrap().push(call.clone());
        let delay = *self.delay_ms.lock().unwrap();
        if delay > 0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(delay)) => {}
                () = cancel.cancelled() => {
                    self.aborted.store(true, Ordering::SeqCst);
                    return Err(BotComputerError::new(
                        aiden_bot_computers::types::BotComputerErrorCode::Cancelled,
                        "The computer action was cancelled.",
                    ));
                }
            }
        }
        Ok((self.respond)(&call).unwrap_or(BotComputerGuestCommandResult {
            exit_code: Some(0),
            stdout: "ok\n".to_owned(),
            stderr: String::new(),
            timed_out: false,
            truncated: false,
        }))
    }

    fn touch(&self, _bot_id: &str) {
        self.touches.fetch_add(1, Ordering::SeqCst);
    }
}

fn default_opts() -> ShellTurnOptions {
    ShellTurnOptions { routine: false, unattended: None, unattended_wait_ms: None, give_back_budget: None }
}

fn ok(stdout: &str) -> BotComputerGuestCommandResult {
    BotComputerGuestCommandResult {
        exit_code: Some(0),
        stdout: stdout.to_owned(),
        stderr: String::new(),
        timed_out: false,
        truncated: false,
    }
}

/// ts: a command runs in the Bot's computer within 120 seconds and 64 KiB
#[tokio::test]
async fn a_command_runs_in_the_bots_computer_within_120_seconds_and_64_kib() {
    let mut result = ok("Desktop\nShared\n");
    result.stderr = "warning: slow disk".to_owned();
    let host = FakeShellHost::with_result(result);
    let control = BotComputerControlRegistry::new();
    let tool = BotComputerShellTool::new("ada", "Ada", host.clone(), control, default_opts());
    let res = tool.execute("ls ~", None).await.unwrap();
    assert!(!res.is_error);
    assert_eq!(res.text, "Desktop\nShared\n\nwarning: slow disk");
    let calls = host.calls();
    assert_eq!(calls[0].command, bot_computer_shell_command("ls ~", "ada").unwrap());
    assert_eq!(calls[0].timeout_ms, BOT_COMPUTER_SHELL_TIMEOUT_MS);
    assert_eq!(calls[0].timeout_ms, 120_000);
    assert_eq!(calls[0].max_output_bytes, 64 * 1024);
    assert_eq!(calls[0].max_output_bytes, BOT_COMPUTER_SHELL_OUTPUT_BYTES);
    assert_eq!(*host.start_reasons.lock().unwrap(), vec![BotComputerStartReason::Tool]);
    assert_eq!(host.touches(), 1);

    let empty_host = FakeShellHost::with_result(ok(""));
    let empty = BotComputerShellTool::new("ada", "Ada", empty_host, BotComputerControlRegistry::new(), default_opts());
    let res = empty.execute("true", None).await.unwrap();
    assert_eq!(res.text, "[no output]");
}

/// ts: a timeout, a failure and cut output each say so
#[tokio::test]
async fn a_timeout_a_failure_and_cut_output_each_say_so() {
    let mut timed_result = ok("partial");
    timed_result.exit_code = Some(142);
    timed_result.timed_out = true;
    let timed_host = FakeShellHost::with_result(timed_result.clone());
    let timed_tool =
        BotComputerShellTool::new("ada", "Ada", timed_host, BotComputerControlRegistry::new(), default_opts());
    let timed = timed_tool.execute("sleep 999", None).await.unwrap();
    assert!(timed.is_error);
    assert_eq!(timed.text, "Command timed out after 120 seconds.\npartial");
    assert_eq!(format_bot_computer_shell_result(&timed_result).text, "Command timed out after 120 seconds.\npartial");

    let mut failed_result = ok("");
    failed_result.exit_code = Some(2);
    failed_result.stderr = "ls: nope: No such file".to_owned();
    let failed_host = FakeShellHost::with_result(failed_result.clone());
    let failed_tool =
        BotComputerShellTool::new("ada", "Ada", failed_host, BotComputerControlRegistry::new(), default_opts());
    let failed = failed_tool.execute("ls nope", None).await.unwrap();
    assert!(failed.is_error);
    assert_eq!(failed.text, "Command exited with error (code 2).\nls: nope: No such file");

    let mut cut_result = ok(&"x".repeat(100));
    cut_result.truncated = true;
    let cut_host = FakeShellHost::with_result(cut_result.clone());
    let cut_tool = BotComputerShellTool::new("ada", "Ada", cut_host, BotComputerControlRegistry::new(), default_opts());
    let cut = cut_tool.execute("yes | head -c 1000000", None).await.unwrap();
    assert!(!cut.is_error, "the command itself finished");
    assert!(cut.text.ends_with("[Output cut at 64 KiB.]"), "text: {}", cut.text);
    assert!(!cut.text.contains('\n') || cut.text.matches('\n').count() == 1);
}

/// ts: long output keeps its start and end for the model
#[tokio::test]
async fn long_output_keeps_its_start_and_end_for_the_model() {
    let output = format!("START{}END", "m".repeat(60_000));
    let host = FakeShellHost::with_result(ok(&output));
    let tool = BotComputerShellTool::new("ada", "Ada", host, BotComputerControlRegistry::new(), default_opts());
    let result = tool.execute("cat big.log", None).await.unwrap();
    let text = result.text;
    assert!(text.chars().count() <= 20_000, "{} characters", text.chars().count());
    assert!(text.starts_with("START"), "text start: {}", &text[..text.len().min(20)]);
    assert!(text.ends_with("END"));
    assert!(text.contains("Output truncated"));
    let direct = bounded_tool_output(&output, 20_000);
    assert!(direct.chars().count() <= 20_000);
    assert!(direct.starts_with("START") && direct.ends_with("END"));
}

/// ts: Take over stops a running command; the call reports it after Give back
#[tokio::test]
async fn take_over_stops_a_running_command_the_call_reports_it_after_give_back() {
    let host = FakeShellHost::with_default();
    *host.delay_ms.lock().unwrap() = 500;
    let control = BotComputerControlRegistry::new();
    let tool = Arc::new(BotComputerShellTool::new("ada", "Ada", host.clone(), control.clone(), default_opts()));
    let t2 = Arc::clone(&tool);
    let pending = tokio::spawn(async move { t2.execute("brew install ffmpeg", None).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    control.take_over("ada", BotComputerTakeOverSource::Viewer);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(host.aborted.load(Ordering::SeqCst), "the wait on the guest command ends");
    assert!(!pending.is_finished(), "the turn waits for the person");
    control.give_back("ada");
    let res = pending.await.unwrap().unwrap();
    assert!(res.is_error);
    assert!(
        res.text.contains("took over the computer")
            && res.text.contains("still be running")
            && res.text.contains("check before running it again"),
        "text: {}",
        res.text
    );
    assert_eq!(host.calls().len(), 1);
    assert!(host.touches() >= 1, "the idle timer restarts when the call ends");
}

/// ts: while the person has the computer a command waits, then runs after Give back
#[tokio::test]
async fn while_the_person_has_the_computer_a_command_waits_then_runs_after_give_back() {
    let host = FakeShellHost::with_result(ok("done\n"));
    let control = BotComputerControlRegistry::new();
    control.take_over("ada", BotComputerTakeOverSource::SignIn);
    let tool = Arc::new(BotComputerShellTool::new("ada", "Ada", host.clone(), control.clone(), default_opts()));
    let t2 = Arc::clone(&tool);
    let pending = tokio::spawn(async move { t2.execute("echo done", None).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!pending.is_finished());
    assert!(host.calls().is_empty());
    control.give_back("ada");
    let res = pending.await.unwrap().unwrap();
    assert!(!res.is_error);
    assert_eq!(res.text, "done");
    assert_eq!(host.calls().len(), 1);
}

/// ts: a routine starts the computer for the routine
#[tokio::test]
async fn a_routine_starts_the_computer_for_the_routine() {
    let host = FakeShellHost::with_result(ok("ok\n"));
    let control = BotComputerControlRegistry::new();
    let opts = ShellTurnOptions { routine: true, unattended: None, unattended_wait_ms: None, give_back_budget: None };
    let tool = BotComputerShellTool::new("ada", "Ada", host.clone(), control, opts);
    let res = tool.execute("date", None).await.unwrap();
    assert!(!res.is_error);
    assert_eq!(*host.start_reasons.lock().unwrap(), vec![BotComputerStartReason::Routine]);
}

/// ts: on a routine or Telegram turn, a command waits for the person only so long
#[tokio::test]
async fn on_a_routine_or_telegram_turn_a_command_waits_for_the_person_only_so_long() {
    for (label, routine, unattended) in [("routine", true, None), ("telegram", false, Some(true))] {
        let host = FakeShellHost::with_result(ok("done\n"));
        let control = BotComputerControlRegistry::new();
        control.take_over("ada", BotComputerTakeOverSource::Viewer);
        let opts = ShellTurnOptions {
            routine,
            unattended,
            unattended_wait_ms: Some(40),
            give_back_budget: Some(BotComputerGiveBackBudget { remaining_ms: 40 }),
        };
        let tool = BotComputerShellTool::new("ada", "Ada", host.clone(), control, opts);
        let result = tokio::time::timeout(Duration::from_secs(2), tool.execute("echo done", None))
            .await
            .unwrap_or_else(|_| panic!("{label}: still waiting"))
            .unwrap();
        assert!(result.is_error);
        assert!(
            result.text.contains("still using Ada's computer") && result.text.contains("say in your reply"),
            "text: {}",
            result.text
        );
        assert!(host.calls().is_empty(), "the command never ran");

        // Taken over in the middle of a command: the call says it may still be running, and gives up too.
        let running = FakeShellHost::with_default();
        *running.delay_ms.lock().unwrap() = 500;
        let control = BotComputerControlRegistry::new();
        let opts = ShellTurnOptions {
            routine,
            unattended,
            unattended_wait_ms: Some(40),
            give_back_budget: Some(BotComputerGiveBackBudget { remaining_ms: 40 }),
        };
        let tool = Arc::new(BotComputerShellTool::new("ada", "Ada", running, control.clone(), opts));
        let t2 = Arc::clone(&tool);
        let pending = tokio::spawn(async move { t2.execute("brew install ffmpeg", None).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        control.take_over("ada", BotComputerTakeOverSource::Input);
        let interrupted = tokio::time::timeout(Duration::from_secs(2), pending)
            .await
            .unwrap_or_else(|_| panic!("{label}: a command the person interrupted"))
            .unwrap()
            .unwrap();
        assert!(interrupted.is_error);
        assert!(
            interrupted.text.contains("still be running") && interrupted.text.contains("still using Ada's computer"),
            "text: {}",
            interrupted.text
        );
    }
}

/// Rust regression: the turn hears why a command waits (`onUpdate`), and a shared budget spent by
/// one tool is spent for the other.
#[tokio::test]
async fn a_waiting_command_says_why_and_shares_the_turns_one_budget() {
    let host = FakeShellHost::with_result(ok("done\n"));
    let control = BotComputerControlRegistry::new();
    control.take_over("ada", BotComputerTakeOverSource::Viewer);
    let budget = Arc::new(tokio::sync::Mutex::new(Some(BotComputerGiveBackBudget { remaining_ms: 40 })));
    let opts = ShellTurnOptions { routine: true, unattended: None, unattended_wait_ms: None, give_back_budget: None };
    let tool =
        BotComputerShellTool::new("ada", "Ada", host.clone(), control, opts).with_give_back_budget(Arc::clone(&budget));
    let lines = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&lines);
    let progress: aiden_bot_computers::computer_shell_tool::ShellProgress =
        Arc::new(move |line: &str| heard.lock().unwrap().push(line.to_owned()));
    let result = tokio::time::timeout(Duration::from_secs(2), tool.execute_with_progress("date", None, Some(progress)))
        .await
        .expect("the wait is bounded by the shared budget")
        .unwrap();
    assert!(result.is_error);
    assert_eq!(*lines.lock().unwrap(), vec!["Waiting for the person to give Ada's computer back.".to_owned()]);
    assert_eq!(budget.lock().await.as_ref().unwrap().remaining_ms, 0, "nothing is left for the turn's other tool");
    assert!(host.calls().is_empty());
}
