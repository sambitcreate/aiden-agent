//! port-of: main/services/bot-computers/computer-tool.test.ts
//! What a Linux computer that several Bots share adds to the `computer` tool: Ctrl for Command,
//! one Bot's turn at a time, and captures that go stale when another Bot acts.

use aiden_bot_computers::computer_tool::bot_computer_tool_description;
use aiden_bot_computers::lease::{ComputerLease, LeaseSignal};

use super::*;

/// A shared computer that logs what the tool asks of it, in order.
struct SharedHost {
    screen: Arc<FakeScreen>,
    events: Arc<Mutex<Vec<String>>>,
    signal: LeaseSignal,
}

/// Logs the end of the turn when the tool drops its lease.
struct Turn(Arc<Mutex<Vec<String>>>, String);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.lock().unwrap().push(format!("release:{}", self.1));
    }
}

impl SharedHost {
    fn new(screen: Arc<FakeScreen>) -> Arc<Self> {
        Arc::new(Self { screen, events: Arc::default(), signal: LeaseSignal::default() })
    }

    fn log(&self, event: impl Into<String>) {
        self.events.lock().unwrap().push(event.into());
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }

    fn tool(
        self: &Arc<Self>,
        bot_id: &str,
        name: &str,
        control: &BotComputerControlRegistry,
        state: &Arc<BotComputerToolState>,
    ) -> Arc<BotComputerTool> {
        Arc::new(BotComputerTool::new(
            bot_id,
            name,
            self.clone(),
            control.clone(),
            Arc::clone(state),
            BotComputerToolTurn::default(),
            None,
        ))
    }
}

#[async_trait]
impl ComputerToolHostPort for SharedHost {
    async fn acquire_lease(
        &self,
        bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        self.log(format!("acquire:{bot_id}"));
        Ok(Some(ComputerLease::new(self.signal.clone(), Turn(Arc::clone(&self.events), bot_id.to_owned()))))
    }

    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.log("ensure_running");
        Ok(BotComputerConnection { vm_name: "aiden-vm-shared".to_owned(), ..connection(5900) })
    }

    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        self.log("screen");
        Ok(self.screen.clone() as Arc<dyn BotComputerScreen>)
    }

    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        None
    }

    fn record_pointer(&self, _bot_id: &str, _pointer: BotComputerPointer) {}

    fn touch(&self, _bot_id: &str) {
        self.log("touch");
    }

    fn set_activity(&self, _bot_id: &str, _text: Option<&str>) {}

    async fn sleep_ms(&self, _ms: u64, _cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        Ok(())
    }
}

/// main: Linux computer tool describes Linux/Chromium/LibreOffice and maps Command chords and click modifiers to Ctrl
#[tokio::test]
async fn the_tool_describes_a_linux_computer_and_maps_command_to_ctrl() {
    let description = bot_computer_tool_description(true);
    for part in [
        "Linux virtual machine (Debian with XFCE)",
        "\"Chromium\", \"Firefox\" or \"LibreOffice\"",
        "ctrl+s",
        "~/Shared",
    ] {
        assert!(description.contains(part), "{part} missing from: {description}");
    }
    for part in ["macOS", "Safari", "/Volumes/My Shared Files"] {
        assert!(!description.contains(part), "{part} in: {description}");
    }

    let h = Harness::new(HarnessOptions::default());
    let _ = h.call(json!({"action": "capture"})).await;
    let clicked = h
        .call(json!({
            "action": "click",
            "coordinate": [100, 100],
            "modifiers": ["cmd"],
            "intent": "Open link in new tab"
        }))
        .await;
    assert!(!clicked.is_error, "text: {}", clicked.text);
    let keys: Vec<ScreenEvent> =
        h.fake.events().into_iter().filter(|event| matches!(event, ScreenEvent::Key { .. })).collect();
    assert_eq!(
        keys,
        vec![ScreenEvent::Key { keysym: XK_CONTROL, down: true }, ScreenEvent::Key { keysym: XK_CONTROL, down: false },]
    );

    // The guest driver lane maps the click modifier too.
    let (lane, driver) = guest_lane(GuestOptions {
        elements: Some(json!([
            {"element_index": 0, "role": "password text", "label": "Password", "element_token": "s1234abcd:0"},
            {"element_index": 1, "role": "push button", "label": "Sign in", "element_token": "s1234abcd:1"}
        ])),
        ..Default::default()
    });
    let shot = lane.call(json!({"action": "capture", "app": "Safari"})).await;
    assert!(shot.text.lines().any(|line| line == "[0] password text \"Password\""), "text: {}", shot.text);
    let clicked =
        lane.call(json!({"action": "click", "element": 1, "modifiers": ["cmd"], "intent": "Ctrl-click Sign in"})).await;
    assert!(!clicked.is_error, "text: {}", clicked.text);
    let calls = driver.calls();
    let click = calls.iter().find(|(name, _)| name == "click").unwrap();
    assert_eq!(click.1.get("modifier"), Some(&json!(["ctrl"])));
}

/// main: computer tool acquires and releases the host FIFO lease around actions
#[tokio::test]
async fn a_call_takes_the_bots_turn_first_and_gives_it_back_when_it_ends() {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let host = SharedHost::new(FakeScreen::new(1280, 720));
    let tool = host.tool("ada", "Ada", &control, &state);
    let result = tool.execute(&json!({"action": "capture"}), None).await.unwrap();
    assert!(!result.is_error, "text: {}", result.text);
    assert_eq!(host.events(), ["acquire:ada", "ensure_running", "screen", "release:ada", "touch"]);
}

/// Rust regression: a Bot that waits for the person doesn't keep the others waiting behind it.
#[tokio::test]
async fn the_turn_ends_before_the_call_waits_for_give_back() {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let host = SharedHost::new(FakeScreen::with_block_keys(1280, 720, 0));
    let tool = host.tool("ada", "Ada", &control, &state);
    let typing = tokio::spawn(async move {
        tool.execute(&json!({"action": "type", "text": "a", "intent": "Type the search terms"}), None).await
    });
    while !host.events().contains(&"screen".to_owned()) {
        tokio::task::yield_now().await;
    }
    control.take_over("ada", BotComputerTakeOverSource::Viewer);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !host.events().contains(&"release:ada".to_owned()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the turn is free while the person has the computer");
    assert!(!typing.is_finished(), "the call itself still waits for Give back");
    control.give_back("ada");
    assert_eq!(typing.await.unwrap().unwrap().text, BOT_COMPUTER_GIVE_BACK_NOTE);
}

/// Rust regression: a turn taken away in the middle of an action says why, and is no cancelled reply.
#[tokio::test]
async fn a_turn_that_is_taken_away_stops_the_action_and_says_why() {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let host = SharedHost::new(FakeScreen::with_block_keys(1280, 720, 0));
    let tool = host.tool("ada", "Ada", &control, &state);
    let typing = tokio::spawn(async move {
        tool.execute(&json!({"action": "type", "text": "a", "intent": "Type the search terms"}), None).await
    });
    while !host.events().contains(&"screen".to_owned()) {
        tokio::task::yield_now().await;
    }
    host.signal.end("The shared computer was reset.");
    let result = tokio::time::timeout(Duration::from_secs(2), typing).await.unwrap().unwrap().unwrap();
    assert!(result.is_error);
    assert_eq!(result.text, "The shared computer was reset.");
    assert_eq!(host.events().last().map(String::as_str), Some("touch"));
}

/// main: another Bot mutating a shared VM invalidates the first Bot's cached capture coordinates
#[tokio::test]
async fn another_bot_acting_on_a_shared_computer_makes_the_first_bots_capture_stale() {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let fake = FakeScreen::new(1280, 720);
    let host = SharedHost::new(Arc::clone(&fake));
    let ada = host.tool("ada", "Ada", &control, &state);
    let ben = host.tool("ben", "Ben", &control, &state);
    let click = |x: u32, intent: &str| json!({"action": "click", "coordinate": [x, x], "intent": intent});

    // Ada captures, then Ben captures and clicks on the same computer.
    assert!(!ada.execute(&json!({"action": "capture"}), None).await.unwrap().is_error);
    assert!(!ben.execute(&json!({"action": "capture"}), None).await.unwrap().is_error);
    assert!(!ben.execute(&click(200, "Ben clicks"), None).await.unwrap().is_error);
    let before = fake.events().len();

    let stale = ada.execute(&click(100, "Ada clicks stale coordinates"), None).await.unwrap();
    assert!(stale.is_error);
    assert!(
        stale.text.contains("Another Bot used this shared computer since your last capture"),
        "text: {}",
        stale.text
    );
    assert_eq!(fake.events().len(), before, "nothing reaches the screen");

    // A fresh capture places clicks again.
    assert!(!ada.execute(&json!({"action": "capture"}), None).await.unwrap().is_error);
    let fresh = ada.execute(&click(100, "Ada clicks fresh coordinates"), None).await.unwrap();
    assert!(!fresh.is_error, "text: {}", fresh.text);
    assert!(fake.events().len() > before);
}
