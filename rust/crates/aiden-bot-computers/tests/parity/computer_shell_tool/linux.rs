//! port-of: main/services/bot-computers/computer-shell-tool.test.ts
//! What a Linux computer that several Bots share adds to `computer_shell`: its own user and folder,
//! one Bot's turn at a time, and the marks it leaves on the other Bots' captures.

use std::process::Command;

use aiden_bot_computers::computer_shell_tool::{
    BOT_COMPUTER_SHELL_TOOL_DESCRIPTION, ShellProgress, bot_computer_shell_command,
};
use aiden_bot_computers::computer_tool::{BotComputerCaptureSpace, BotComputerToolState};
use aiden_bot_computers::lease::{ComputerLease, LeaseSignal};
use aiden_bot_computers::types::{BOT_COMPUTER_LINUX_SHELL_USER, BotComputerErrorCode};

use super::*;

/// A shared computer with one real turn, that logs what the tool asks of it.
struct SharedHost {
    turn: Arc<tokio::sync::Mutex<()>>,
    events: Arc<Mutex<Vec<String>>>,
    signal: LeaseSignal,
    /// Commands run until their call is cancelled.
    blocks: AtomicBool,
}

/// Logs the end of the turn when the tool drops its lease.
struct Turn {
    _held: tokio::sync::OwnedMutexGuard<()>,
    events: Arc<Mutex<Vec<String>>>,
    bot_id: String,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.events.lock().unwrap().push(format!("release:{}", self.bot_id));
    }
}

impl SharedHost {
    fn new(blocks: bool) -> Arc<Self> {
        Arc::new(Self {
            turn: Arc::default(),
            events: Arc::default(),
            signal: LeaseSignal::default(),
            blocks: AtomicBool::new(blocks),
        })
    }

    fn log(&self, event: impl Into<String>) {
        self.events.lock().unwrap().push(event.into());
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }

    fn ran(&self) -> usize {
        self.events().iter().filter(|event| *event == "run").count()
    }

    fn tool(
        self: &Arc<Self>,
        bot_id: &str,
        name: &str,
        control: &BotComputerControlRegistry,
        options: ShellTurnOptions,
    ) -> BotComputerShellTool {
        BotComputerShellTool::new(bot_id, name, self.clone(), control.clone(), options)
    }

    async fn until(&self, event: &str) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !self.events().iter().any(|seen| seen == event) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {event} in {:?}", self.events()));
    }
}

#[async_trait]
impl ShellHostPort for SharedHost {
    async fn acquire_lease(
        &self,
        bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<ShellProgress>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        let held = Arc::clone(&self.turn).lock_owned().await;
        self.log(format!("acquire:{bot_id}"));
        let turn = Turn { _held: held, events: Arc::clone(&self.events), bot_id: bot_id.to_owned() };
        Ok(Some(ComputerLease::new(self.signal.clone(), turn)))
    }

    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.log("ensure_running");
        Ok(BotComputerConnection {
            vm_name: "aiden-vm-shared".to_owned(),
            ip: "192.168.64.5".to_owned(),
            vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port: 5901, password: "secret".to_owned() },
            ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
        })
    }

    async fn run_guest_command(
        &self,
        _bot_id: &str,
        _command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        self.log("run");
        if self.blocks.load(Ordering::SeqCst) {
            cancel.cancelled().await;
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The computer action was cancelled."));
        }
        Ok(ok("done"))
    }

    fn touch(&self, _bot_id: &str) {
        self.log("touch");
    }
}

/// main: Linux computer_shell runs commands as the separate aiden-bot user and describes Linux
#[tokio::test]
async fn commands_run_as_the_separate_shell_user_in_the_bots_folder() {
    let description = BOT_COMPUTER_SHELL_TOOL_DESCRIPTION;
    let user = format!("separate {BOT_COMPUTER_LINUX_SHELL_USER} user");
    for part in ["Linux virtual machine", user.as_str(), "~/Shared"] {
        assert!(description.contains(part), "{part} missing from: {description}");
    }
    for part in ["macOS", "/Volumes/My Shared Files"] {
        assert!(!description.contains(part), "{part} in: {description}");
    }

    let host = FakeShellHost::with_result(ok("aiden-bot\n"));
    let tool = BotComputerShellTool::new("ada", "Ada", host.clone(), BotComputerControlRegistry::new(), default_opts());
    let tricky = r#"printf '%s\n' 'a'"b" && false || echo ok"#;
    assert!(!tool.execute(tricky, None).await.unwrap().is_error);
    let sent = host.calls()[0].command.clone();
    assert_eq!(sent, bot_computer_shell_command(tricky, "ada").unwrap());
    let arguments = sent
        .strip_prefix("cd / && exec /usr/bin/sudo ")
        .unwrap_or_else(|| panic!("the command leaves the desktop user first: {sent}"));

    // A real shell splits it back into the same words: nothing in the command escapes its quotes.
    let printed = Command::new("/bin/sh").args(["-c", &format!("printf '%s\\0' {arguments}")]).output().unwrap();
    let printed = String::from_utf8(printed.stdout).unwrap();
    let words: Vec<&str> = printed.trim_end_matches('\0').split('\0').collect();
    let script = format!(
        "d=\"$HOME/bots/ada\"; mkdir -p \"$d\" 2>/dev/null; cd \"$d\" 2>/dev/null || cd \"$HOME\" || exit 1\n{tricky}"
    );
    assert_eq!(words, ["-n", "-H", "-u", BOT_COMPUTER_LINUX_SHELL_USER, "--", "/bin/sh", "-c", script.as_str()]);
}

/// main: computer_shell acquires and releases the host FIFO lease around command execution
#[tokio::test]
async fn a_command_takes_the_bots_turn_first_and_gives_it_back_when_it_ends() {
    let host = SharedHost::new(false);
    let tool = host.tool("ada", "Ada", &BotComputerControlRegistry::new(), default_opts());
    assert_eq!(tool.execute("pwd", None).await.unwrap().text, "done");
    assert_eq!(host.events(), ["acquire:ada", "ensure_running", "run", "release:ada", "touch"]);
}

/// main: waiting for human Give back releases the FIFO lease so unattended Bots time out cleanly, and reassignment cancels the wait
#[tokio::test]
async fn waiting_for_give_back_frees_the_turn_and_reassignment_ends_the_wait() {
    let control = BotComputerControlRegistry::new();
    control.set_scope_resolver(
        |bot_id| if matches!(bot_id, "ada" | "ben") { "shared".to_owned() } else { bot_id.to_owned() },
        |scope| if scope == "shared" { vec!["ada".to_owned(), "ben".to_owned()] } else { Vec::new() },
    );
    let host = SharedHost::new(true);
    let ada = Arc::new(host.tool("ada", "Ada", &control, default_opts()));
    let ben = host.tool(
        "ben",
        "Ben",
        &control,
        ShellTurnOptions { routine: true, unattended_wait_ms: Some(40), ..default_opts() },
    );

    // The person takes over during Ada's command: Ada's turn ends while the call waits.
    let running = tokio::spawn({
        let ada = Arc::clone(&ada);
        async move { ada.execute("sleep 30", None).await }
    });
    host.until("run").await;
    control.take_over("ada", BotComputerTakeOverSource::Viewer);
    host.until("release:ada").await;

    // So Ben sees that the person has the computer, instead of waiting behind Ada.
    let gave_up = tokio::time::timeout(Duration::from_secs(2), ben.execute("echo hi", None))
        .await
        .expect("an unattended Bot gives up in its own time")
        .unwrap();
    assert!(gave_up.is_error);
    assert!(gave_up.text.contains("still using Ben's computer"), "text: {}", gave_up.text);

    control.give_back("ada");
    let stopped = running.await.unwrap().unwrap();
    assert!(stopped.is_error);
    assert!(stopped.text.contains("took over the computer"), "text: {}", stopped.text);

    // A Bot that gets another computer while it waits never runs the command on this one.
    let before = host.ran();
    control.take_over("ada", BotComputerTakeOverSource::Viewer);
    let waiting = tokio::spawn({
        let ada = Arc::clone(&ada);
        async move { ada.execute("echo must-not-run", None).await }
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!waiting.is_finished());
    control.forget("ada");
    let reassigned = tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap().unwrap();
    assert!(reassigned.is_error);
    assert!(reassigned.text.contains("changed or removed"), "text: {}", reassigned.text);
    assert_eq!(host.ran(), before);
}

/// main: computer_shell marks co-tenant captures stale via state.noteVmMutation and aborts when its lease is revoked
#[tokio::test]
async fn a_command_makes_the_other_bots_captures_stale_and_stops_when_its_turn_is_taken_away() {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let seen = |vm_name: &str| BotComputerCaptureSpace {
        width: 1280,
        height: 720,
        framebuffer_width: 1280,
        framebuffer_height: 720,
        epoch: 0,
        run: format!("{vm_name}\05901\0secret"),
        stale: false,
    };
    state.set_capture("ada", seen("aiden-vm-shared"));
    state.set_capture("ben", seen("aiden-vm-shared"));
    state.set_capture("cleo", seen("aiden-vm-shared-2"));
    let host = SharedHost::new(false);
    let tool = Arc::new(host.tool("ben", "Ben", &control, default_opts()).with_tool_state(Arc::clone(&state)));
    assert!(!tool.execute("echo hi", None).await.unwrap().is_error);
    let stale = |bot_id: &str| state.last_capture(bot_id).unwrap().stale;
    assert!(stale("ada"), "the command may have changed what Ada saw");
    assert!(!stale("ben"), "Ben knows what Ben ran");
    assert!(!stale("cleo"), "another computer isn't touched, however its name starts");

    host.blocks.store(true, Ordering::SeqCst);
    let before = host.ran();
    let pending = tokio::spawn(async move { tool.execute("block", None).await });
    while host.ran() == before {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    host.signal.end("The Bot was reassigned to another computer.");
    let revoked = tokio::time::timeout(Duration::from_secs(2), pending).await.unwrap().unwrap().unwrap();
    assert!(revoked.is_error);
    assert_eq!(revoked.text, "The Bot was reassigned to another computer.");
}
