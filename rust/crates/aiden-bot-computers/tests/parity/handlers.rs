//! port-of: main/handlers/bot-computers.test.ts
//! Parity tests for the 20 `botComputers:*` IPC handlers with a step-releasing fake host.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::handlers::{
    ALL_BOT_COMPUTER_CHANNELS, BotComputerHandlers, BotExistsLookup, HandlersHostPort, LastPointerPort, SenderGone,
    StatusBroadcaster,
};
use aiden_bot_computers::shared::{
    BOT_COMPUTER_SHARED_DEFAULT_NAME, BOT_COMPUTER_SHARED_ID, BOT_COMPUTERS_CHANGED_CHANNEL, BotComputerAssignTarget,
    BotComputerController, BotComputerKind, BotComputerPointer, BotComputerRunState, BotComputerSetupState,
    BotComputerStatus, BotComputerViewerGrant, BotComputerVmStatus, BotComputersRequirements, BotComputersSettings,
    BotComputersSettingsPatch, BotComputersStatus, DeviceStreamGrant, channels,
};
use aiden_bot_computers::types::{
    BotComputerError, BotComputerErrorCode, BotComputerStopReason, BotComputerTakeOverSource,
};
use aiden_bot_computers::viewer_hub::ViewerGrantHost;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BOT: &str = "bot:ada";

fn vm_status(id: &str, name: &str) -> BotComputerVmStatus {
    BotComputerVmStatus {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: if id == BOT_COMPUTER_SHARED_ID { BotComputerKind::Shared } else { BotComputerKind::Dedicated },
        vm_name: "aiden-vm-0123456789abcdef".to_owned(),
        state: BotComputerRunState::Stopped,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        assigned_bot_ids: Vec::new(),
        active_bot_id: None,
        queued_bot_ids: Vec::new(),
        disk_used_bytes: None,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
    }
}

fn bot_status(bot_id: &str, computer_id: &str, computer_name: &str) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: bot_id.to_owned(),
        vm_name: "aiden-vm-shared".to_owned(),
        computer_id: computer_id.to_owned(),
        computer_name: computer_name.to_owned(),
        shared: computer_id == BOT_COMPUTER_SHARED_ID,
        state: BotComputerRunState::Stopped,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    }
}

struct FakeHostState {
    max_running_limit: u8,
    listeners: Vec<Arc<dyn Fn(Option<&str>) + Send + Sync>>,
    reached: Vec<String>,
    setup: BotComputerSetupState,
    settings: BotComputersSettings,
    computers: HashMap<String, BotComputerStatus>,
}

struct FakeHost {
    control: BotComputerControlRegistry,
    state: Mutex<FakeHostState>,
}

impl FakeHost {
    fn new(control: BotComputerControlRegistry) -> Arc<Self> {
        Arc::new(Self {
            control,
            state: Mutex::new(FakeHostState {
                max_running_limit: 2,
                listeners: Vec::new(),
                reached: Vec::new(),
                setup: BotComputerSetupState::NotSetUp,
                settings: BotComputersSettings::default(),
                computers: HashMap::new(),
            }),
        })
    }

    fn emit(&self, bot_id: Option<&str>) {
        let listeners = self.state.lock().unwrap().listeners.clone();
        for listener in listeners {
            listener(bot_id);
        }
    }

    fn reached(&self) -> Vec<String> {
        self.state.lock().unwrap().reached.clone()
    }

    fn finish_setup(&self) {
        let mut state = self.state.lock().unwrap();
        state.setup = BotComputerSetupState::Ready {
            base_version: "13".to_owned(),
            base_build: "20261123-2671".to_owned(),
            update_available: false,
            element_control: Some(true),
        };
        let listeners = state.listeners.clone();
        drop(state);
        for listener in listeners {
            listener(None);
        }
    }

    fn set_state(&self, bot_id: &str, run_state: BotComputerRunState) {
        if let Some(computer) = self.state.lock().unwrap().computers.get_mut(bot_id) {
            computer.state = run_state;
        }
    }

    fn remove_record(&self, bot_id: &str) {
        self.state.lock().unwrap().computers.remove(bot_id);
    }
}

#[async_trait]
impl HandlersHostPort for FakeHost {
    async fn status(&self) -> Result<BotComputersStatus, BotComputerError> {
        let state = self.state.lock().unwrap();
        Ok(BotComputersStatus {
            setup: state.setup.clone(),
            settings: state.settings,
            disk_used_bytes: 0,
            free_disk_bytes: None,
            vms: Vec::new(),
            computers: state.computers.values().cloned().collect(),
            requirements: BotComputersRequirements {
                download_bytes: 3_221_225_472,
                base_disk_bytes: 8_000_000_000,
                setup_free_bytes: 24_696_061_952,
                memory_per_computer_bytes: 4 * 1024 * 1024 * 1024,
                base_version: "13".to_owned(),
                max_running_limit: state.max_running_limit,
            },
            migration_notice: None,
        })
    }

    async fn set_up(&self) -> Result<(), BotComputerError> {
        let listeners = {
            let mut state = self.state.lock().unwrap();
            state.reached.push("setUp".to_owned());
            state.listeners.clone()
        };
        for received in 0..=10u64 {
            {
                let mut state = self.state.lock().unwrap();
                state.setup = BotComputerSetupState::Downloading { received_bytes: received, total_bytes: 10 };
            }
            for listener in &listeners {
                listener(None);
            }
        }
        Ok(())
    }

    fn cancel_set_up(&self) {
        self.state.lock().unwrap().reached.push("cancelSetUp".to_owned());
    }

    async fn update_base(&self) -> Result<(), BotComputerError> {
        self.state.lock().unwrap().reached.push("updateBase".to_owned());
        Ok(())
    }

    async fn remove_everything(&self) -> Result<(), BotComputerError> {
        let mut state = self.state.lock().unwrap();
        state.reached.push("removeEverything".to_owned());
        state.computers.clear();
        state.setup = BotComputerSetupState::NotSetUp;
        Ok(())
    }

    async fn update_settings(
        &self,
        patch: BotComputersSettingsPatch,
    ) -> Result<BotComputersSettings, BotComputerError> {
        let mut state = self.state.lock().unwrap();
        state.reached.push("updateSettings".to_owned());
        if let Some(max_running) = patch.max_running {
            state.settings.max_running = max_running;
        }
        if let Some(idle) = patch.idle_stop_minutes {
            state.settings.idle_stop_minutes = idle;
        }
        if let Some(mode) = patch.default_computer_mode {
            state.settings.default_computer_mode = mode;
        }
        Ok(state.settings)
    }

    async fn give(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError> {
        {
            let mut state = self.state.lock().unwrap();
            state.reached.push(format!("give:{bot_id}"));
            let computer = bot_status(bot_id, BOT_COMPUTER_SHARED_ID, BOT_COMPUTER_SHARED_DEFAULT_NAME);
            state.computers.insert(bot_id.to_owned(), computer.clone());
            drop(state);
            self.emit(Some(bot_id));
            Ok(computer)
        }
    }

    async fn reset(&self, bot_id: &str, _force: bool) -> Result<BotComputerStatus, BotComputerError> {
        let mut state = self.state.lock().unwrap();
        state.reached.push(format!("reset:{bot_id}"));
        state.computers.get(bot_id).cloned().ok_or_else(|| {
            BotComputerError::new(BotComputerErrorCode::NoComputer, "This Bot doesn't have a computer yet.")
        })
    }

    async fn delete_for_bot(&self, bot_id: &str) -> Result<(), BotComputerError> {
        let mut state = self.state.lock().unwrap();
        state.reached.push(format!("delete:{bot_id}"));
        state.computers.remove(bot_id);
        Ok(())
    }

    async fn stop(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError> {
        let label = match reason {
            BotComputerStopReason::Person => "person",
            BotComputerStopReason::Idle => "idle",
            BotComputerStopReason::Pause => "pause",
            BotComputerStopReason::Quit => "quit",
            BotComputerStopReason::Limit => "limit",
        };
        self.state.lock().unwrap().reached.push(format!("stop:{bot_id}:{label}"));
        Ok(())
    }

    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        let computer = self.state.lock().unwrap().computers.get(bot_id).cloned()?;
        Some(BotComputerStatus { controller: self.control.controller(bot_id), ..computer })
    }

    async fn assign_computer(
        &self,
        bot_id: &str,
        target: BotComputerAssignTarget,
    ) -> Result<BotComputerStatus, BotComputerError> {
        let (label, computer) = match target {
            BotComputerAssignTarget::Shared => {
                ("shared".to_owned(), bot_status(bot_id, BOT_COMPUTER_SHARED_ID, BOT_COMPUTER_SHARED_DEFAULT_NAME))
            }
            BotComputerAssignTarget::Existing { computer_id } => {
                (format!("existing:{computer_id}"), bot_status(bot_id, &computer_id, "Computer 1"))
            }
            BotComputerAssignTarget::New { name } => {
                let name = name.unwrap_or_default();
                (format!("new:{name}"), bot_status(bot_id, "vm-new123", &name))
            }
        };
        let mut state = self.state.lock().unwrap();
        state.reached.push(format!("assign:{bot_id}:{label}"));
        state.computers.insert(bot_id.to_owned(), computer.clone());
        Ok(computer)
    }

    async fn create_computer(&self, name: Option<&str>) -> Result<BotComputerVmStatus, BotComputerError> {
        self.state.lock().unwrap().reached.push(format!("create:{}", name.unwrap_or_default()));
        Ok(vm_status("vm-created", name.unwrap_or("Computer 1")))
    }

    async fn rename_computer(&self, computer_id: &str, name: &str) -> Result<BotComputerVmStatus, BotComputerError> {
        self.state.lock().unwrap().reached.push(format!("rename:{computer_id}:{name}"));
        Ok(vm_status(computer_id, name))
    }

    async fn delete_computer(&self, computer_id: &str, force: bool) -> Result<(), BotComputerError> {
        self.state.lock().unwrap().reached.push(format!("deleteComputer:{computer_id}:{force}"));
        Ok(())
    }

    async fn reset_computer(&self, computer_id: &str, _force: bool) -> Result<BotComputerVmStatus, BotComputerError> {
        self.state.lock().unwrap().reached.push(format!("resetComputer:{computer_id}"));
        Ok(vm_status(computer_id, "Computer 1"))
    }

    async fn dismiss_migration_notice(&self) -> Result<(), BotComputerError> {
        self.state.lock().unwrap().reached.push("dismissMigrationNotice".to_owned());
        Ok(())
    }

    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.state.lock().unwrap().listeners.push(listener);
        Box::new(|| {})
    }
}

struct GrantRecord {
    bot_id: String,
    start: bool,
    signal: CancelToken,
    settle: Option<tokio::sync::oneshot::Sender<Result<BotComputerViewerGrant, BotComputerError>>>,
}

struct FakeViewer {
    grants: Mutex<Vec<GrantRecord>>,
}

fn viewer_grant(device_id: &str, token_char: char) -> BotComputerViewerGrant {
    BotComputerViewerGrant {
        host_id: "bot-computers".to_owned(),
        device_id: device_id.to_owned(),
        grant: DeviceStreamGrant {
            origin: "http://127.0.0.1:4100".to_owned(),
            token: token_char.to_string().repeat(43),
            expires_at: 999_999_999_999,
        },
    }
}

impl FakeViewer {
    fn new() -> Arc<Self> {
        Arc::new(Self { grants: Mutex::new(Vec::new()) })
    }

    fn settle(&self, index: usize) {
        let mut grants = self.grants.lock().unwrap();
        let record = &mut grants[index];
        if let Some(tx) = record.settle.take() {
            let _ = tx.send(Ok(viewer_grant("aiden-bot-0123456789abcdef", 't')));
        }
    }

    fn signal_aborted(&self, index: usize) -> bool {
        self.grants.lock().unwrap()[index].signal.is_cancelled()
    }

    fn grant_summary(&self) -> Vec<(String, bool)> {
        self.grants.lock().unwrap().iter().map(|g| (g.bot_id.clone(), g.start)).collect()
    }
}

#[async_trait]
impl ViewerGrantHost for FakeViewer {
    async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError> {
        let signal = cancel.unwrap_or_default();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.grants.lock().unwrap().push(GrantRecord {
            bot_id: bot_id.to_owned(),
            start,
            signal: signal.clone(),
            settle: Some(tx),
        });
        if signal.is_cancelled() {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "cancelled"));
        }
        tokio::select! {
            res = rx => res.unwrap_or_else(|_| Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "cancelled"))),
            () = signal.cancelled() => Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "cancelled")),
        }
    }
}

struct FakeSender {
    next_id: AtomicU64,
    listeners: Arc<Mutex<Vec<(u64, Arc<dyn Fn() + Send + Sync>)>>>,
}

impl FakeSender {
    fn new() -> Arc<Self> {
        Arc::new(Self { next_id: AtomicU64::new(1), listeners: Arc::new(Mutex::new(Vec::new())) })
    }

    fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }

    fn destroy(&self) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().drain(..).collect();
        for (_, listener) in listeners {
            listener();
        }
    }
}

impl SenderGone for FakeSender {
    fn on_gone(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().push((id, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            listeners.lock().unwrap().retain(|(lid, _)| *lid != id);
        })
    }
}

struct FakeBots(Mutex<HashSet<String>>);
#[async_trait]
impl BotExistsLookup for FakeBots {
    async fn bot_exists(&self, bot_id: &str) -> bool {
        self.0.lock().unwrap().contains(bot_id)
    }
}

#[derive(Default)]
struct RecordingBroadcaster(Mutex<Vec<(String, Value)>>);
impl StatusBroadcaster for RecordingBroadcaster {
    fn broadcast(&self, channel: &str, payload: Value) {
        self.0.lock().unwrap().push((channel.to_owned(), payload));
    }
}

struct FakeSessions(Mutex<HashMap<String, BotComputerPointer>>);
impl LastPointerPort for FakeSessions {
    fn last_pointer(&self, bot_id: &str) -> Option<BotComputerPointer> {
        self.0.lock().unwrap().get(bot_id).copied()
    }
}

struct Setup {
    host: Arc<FakeHost>,
    control: BotComputerControlRegistry,
    viewer: Arc<FakeViewer>,
    pointers: Arc<FakeSessions>,
    broadcaster: Arc<RecordingBroadcaster>,
    handlers: Arc<BotComputerHandlers>,
}

impl Setup {
    async fn invoke(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        self.handlers.invoke(channel, args, None).await
    }
}

fn setup() -> Setup {
    let control = BotComputerControlRegistry::new();
    let host = FakeHost::new(control.clone());
    let viewer = FakeViewer::new();
    let pointers = Arc::new(FakeSessions(Mutex::new(HashMap::new())));
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let known = Arc::new(FakeBots(Mutex::new(HashSet::from([BOT.to_owned()]))));
    let handlers = Arc::new(BotComputerHandlers::new(
        host.clone(),
        viewer.clone(),
        control.clone(),
        pointers.clone(),
        known,
        broadcaster.clone(),
        20,
    ));
    Setup { host, control, viewer, pointers, broadcaster, handlers }
}

async fn settle(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// ts: every channel is registered under the botComputers: prefix
#[test]
fn every_channel_is_registered_under_the_botcomputers_prefix() {
    let setup = setup();
    let mut registered: Vec<&str> = setup.handlers.registered_channels().to_vec();
    registered.sort();
    let mut expected = ALL_BOT_COMPUTER_CHANNELS.to_vec();
    expected.sort();
    assert_eq!(registered, expected);
    for channel in registered {
        assert!(channel.starts_with("botComputers:"));
    }
    assert_eq!(ALL_BOT_COMPUTER_CHANNELS.len(), 20);
}

/// ts: Set up returns at once and its progress arrives as coalesced status broadcasts
#[tokio::test]
async fn set_up_returns_at_once_and_its_progress_arrives_as_coalesced_status_broadcasts() {
    let setup = setup();
    let first = setup.invoke(channels::SET_UP, &[]).await.unwrap();
    assert_eq!(first["setup"]["kind"], "downloading", "the reply does not wait for the download");
    settle(80).await;
    {
        let broadcasts = setup.broadcaster.0.lock().unwrap();
        assert_eq!(broadcasts.len(), 1, "eleven progress changes became one broadcast");
        assert_eq!(broadcasts[0].0, BOT_COMPUTERS_CHANGED_CHANNEL);
        assert_eq!(broadcasts[0].1["setup"], json!({"kind":"downloading","receivedBytes":10,"totalBytes":10}));
    }
    setup.host.finish_setup();
    settle(80).await;
    let broadcasts = setup.broadcaster.0.lock().unwrap();
    assert_eq!(broadcasts.last().unwrap().1["setup"]["kind"], "ready");
}

/// ts: a computer is given only to a Bot that exists, with a well-formed id
#[tokio::test]
async fn a_computer_is_given_only_to_a_bot_that_exists_with_a_well_formed_id() {
    let setup = setup();
    let err = setup.invoke(channels::GIVE, &[json!("bot:ghost")]).await.unwrap_err();
    assert!(err.contains("no longer exists"), "error: {err}");
    let err = setup.invoke(channels::GIVE, &[json!("../escape")]).await.unwrap_err();
    assert!(err.contains("Invalid bot id"), "error: {err}");
    let err = setup.invoke(channels::RESET, &[json!(42)]).await.unwrap_err();
    assert!(err.contains("Invalid bot id"), "error: {err}");
    assert_eq!(setup.host.reached(), Vec::<String>::new());
    let given = setup.invoke(channels::GIVE, &[json!(BOT)]).await.unwrap();
    assert_eq!(given["botId"], BOT);
    // Removing is cleanup, so it works for a Bot that is already gone.
    setup.invoke(channels::REMOVE, &[json!("bot:ghost")]).await.unwrap();
    setup.invoke(channels::STOP, &[json!(BOT)]).await.unwrap();
    assert_eq!(
        setup.host.reached(),
        vec![format!("give:{BOT}"), "delete:bot:ghost".to_owned(), format!("stop:{BOT}:person")]
    );
}

/// ts: settings outside the offered choices are refused before they reach the host
#[tokio::test]
async fn settings_outside_the_offered_choices_are_refused_before_they_reach_the_host() {
    let setup = setup();
    for patch in [
        json!({"maxRunning": 3}),
        json!({"idleStopMinutes": 7}),
        json!({"idleStopMinutes": "10"}),
        json!({"other": true}),
        Value::Null,
        json!([]),
    ] {
        assert!(setup.invoke(channels::UPDATE_SETTINGS, std::slice::from_ref(&patch)).await.is_err(), "{patch}");
    }
    assert_eq!(setup.host.reached(), Vec::<String>::new());
    let updated =
        setup.invoke(channels::UPDATE_SETTINGS, &[json!({"maxRunning": 1, "idleStopMinutes": 30})]).await.unwrap();
    assert_eq!(updated, json!({"maxRunning": 1, "idleStopMinutes": 30, "defaultComputerMode": "shared"}));
    let updated =
        setup.invoke(channels::UPDATE_SETTINGS, &[json!({"defaultComputerMode": "dedicated"})]).await.unwrap();
    assert_eq!(updated, json!({"maxRunning": 1, "idleStopMinutes": 30, "defaultComputerMode": "dedicated"}));
}

/// main: first-class computer management IPC channels validate inputs and forward to host
#[tokio::test]
async fn computer_management_channels_validate_their_inputs_and_forward_to_the_host() {
    let setup = setup();
    let err =
        setup.invoke(channels::ASSIGN_COMPUTER, &[json!("bot:ghost"), json!({"kind": "shared"})]).await.unwrap_err();
    assert!(err.contains("no longer exists"), "error: {err}");
    for (channel, args) in [
        (channels::ASSIGN_COMPUTER, vec![json!(BOT), json!({"kind": "bogus"})]),
        (channels::CREATE_COMPUTER, vec![json!("   ")]),
        (channels::RENAME_COMPUTER, vec![json!("../bad"), json!("Lab")]),
        (channels::RENAME_COMPUTER, vec![json!("shared"), json!("")]),
        (channels::DELETE_COMPUTER, vec![json!("shared"), json!({"force": "yes"})]),
        (channels::RESET_COMPUTER, vec![json!("BAD ID")]),
    ] {
        assert!(setup.invoke(channel, &args).await.is_err(), "{channel} {args:?}");
    }
    assert_eq!(setup.host.reached(), Vec::<String>::new());

    let assigned = setup
        .invoke(channels::ASSIGN_COMPUTER, &[json!(BOT), json!({"kind": "new", "name": "Research"})])
        .await
        .unwrap();
    assert_eq!(assigned["computerName"], "Research");
    let created = setup.invoke(channels::CREATE_COMPUTER, &[json!("Sandbox")]).await.unwrap();
    assert_eq!(created["name"], "Sandbox");
    let renamed = setup.invoke(channels::RENAME_COMPUTER, &[json!("shared"), json!("Team Linux")]).await.unwrap();
    assert_eq!(renamed["name"], "Team Linux");
    setup.invoke(channels::DELETE_COMPUTER, &[json!("vm-created"), json!({"force": true})]).await.unwrap();
    setup.invoke(channels::RESET_COMPUTER, &[json!("shared")]).await.unwrap();
    assert_eq!(
        setup.host.reached(),
        vec![
            format!("assign:{BOT}:new:Research"),
            "create:Sandbox".to_owned(),
            "rename:shared:Team Linux".to_owned(),
            "deleteComputer:vm-created:true".to_owned(),
            "resetComputer:shared".to_owned(),
        ]
    );
}

/// main: Linux host maxRunningLimit up to 4 is honored by updateSettings while values above it are refused
#[tokio::test]
async fn the_running_limit_this_mac_allows_is_honored_and_more_is_refused() {
    let setup = setup();
    setup.host.state.lock().unwrap().max_running_limit = 4;
    assert!(setup.invoke(channels::UPDATE_SETTINGS, &[json!({"maxRunning": 5})]).await.is_err());
    assert_eq!(setup.host.reached(), Vec::<String>::new());
    let updated = setup.invoke(channels::UPDATE_SETTINGS, &[json!({"maxRunning": 4})]).await.unwrap();
    assert_eq!(updated, json!({"maxRunning": 4, "idleStopMinutes": 10, "defaultComputerMode": "shared"}));
}

/// ts: Remove everything replies with the emptied status
#[tokio::test]
async fn remove_everything_replies_with_the_emptied_status() {
    let setup = setup();
    setup.invoke(channels::GIVE, &[json!(BOT)]).await.unwrap();
    let status = setup.invoke(channels::REMOVE_EVERYTHING, &[]).await.unwrap();
    assert_eq!(status["setup"]["kind"], "not_set_up");
    assert_eq!(status["computers"], json!([]));
}

/// ts: the Computer tab's grant starts the computer only when asked, and only for a Bot that exists
#[tokio::test]
async fn the_computer_tabs_grant_starts_the_computer_only_when_asked_and_only_for_a_bot_that_exists() {
    let setup = setup();
    let handlers = Arc::clone(&setup.handlers);
    let started = tokio::spawn({
        let handlers = Arc::clone(&handlers);
        async move { handlers.invoke(channels::VIEWER_GRANT, &[json!(BOT), json!({"start": true})], None).await }
    });
    let restored = tokio::spawn({
        let handlers = Arc::clone(&handlers);
        async move { handlers.invoke(channels::VIEWER_GRANT, &[json!(BOT)], None).await }
    });
    settle(10).await;
    assert_eq!(setup.viewer.grant_summary(), vec![(BOT.to_owned(), true), (BOT.to_owned(), false)]);
    setup.viewer.settle(0);
    setup.viewer.settle(1);
    let started = started.await.unwrap().unwrap();
    assert_eq!(started["deviceId"], "aiden-bot-0123456789abcdef");
    restored.await.unwrap().unwrap();
    let err = setup.invoke(channels::VIEWER_GRANT, &[json!("bot:ghost"), json!({"start": true})]).await.unwrap_err();
    assert!(err.contains("no longer exists"), "error: {err}");
    let err = setup.invoke(channels::VIEWER_GRANT, &[json!(BOT), json!({"start": "yes"})]).await.unwrap_err();
    assert!(err.contains("start: boolean"), "error: {err}");
    let err =
        setup.invoke(channels::VIEWER_GRANT, &[json!(BOT), json!({"start": true, "vm": "other"})]).await.unwrap_err();
    assert!(err.contains("start: boolean"), "error: {err}");
    assert_eq!(setup.viewer.grants.lock().unwrap().len(), 2);
}

/// ts: a grant whose window goes away is cancelled, and a finished one leaves no listener behind
#[tokio::test]
async fn a_grant_whose_window_goes_away_is_cancelled_and_a_finished_one_leaves_no_listener_behind() {
    let setup = setup();
    let sender = FakeSender::new();
    let leaving = tokio::spawn({
        let handlers = Arc::clone(&setup.handlers);
        let sender = Arc::clone(&sender);
        async move {
            handlers.invoke(channels::VIEWER_GRANT, &[json!(BOT), json!({"start": true})], Some(sender.as_ref())).await
        }
    });
    settle(10).await;
    assert_eq!(sender.listener_count(), 1);
    sender.destroy();
    let err = leaving.await.unwrap().unwrap_err();
    assert!(err.contains("cancelled"), "error: {err}");
    assert!(setup.viewer.signal_aborted(0));

    let staying = tokio::spawn({
        let handlers = Arc::clone(&setup.handlers);
        let sender = Arc::clone(&sender);
        async move {
            handlers.invoke(channels::VIEWER_GRANT, &[json!(BOT), json!({"start": true})], Some(sender.as_ref())).await
        }
    });
    settle(10).await;
    setup.viewer.settle(1);
    staying.await.unwrap().unwrap();
    assert_eq!(sender.listener_count(), 0);
    assert!(!setup.viewer.signal_aborted(1));
}

/// ts: Take over interrupts the Bot's action and Give back returns the computer, each replying with who drives it
#[tokio::test]
async fn take_over_interrupts_the_bots_action_and_give_back_returns_the_computer_each_replying_with_who_drives_it() {
    let setup = setup();
    let err = setup.invoke(channels::TAKE_OVER, &[json!(BOT)]).await.unwrap_err();
    assert!(err.contains("doesn't have a computer"), "error: {err}");
    setup.invoke(channels::GIVE, &[json!(BOT)]).await.unwrap();
    // A stopped computer can't be taken over, so the Bot is never left waiting on one nobody can give back.
    let err = setup.invoke(channels::TAKE_OVER, &[json!(BOT)]).await.unwrap_err();
    assert!(err.contains("isn't running"), "error: {err}");
    assert_eq!(setup.control.controller(BOT), BotComputerController::Bot);
    setup.host.set_state(BOT, BotComputerRunState::Running);
    let action_control = setup.control.clone();
    let action = tokio::spawn(async move {
        action_control
            .run(BOT, None, |cancel| async move {
                cancel.cancelled().await;
                Err::<(), String>("taken over".to_owned())
            })
            .await
    });
    let taken = setup.invoke(channels::TAKE_OVER, &[json!(BOT)]).await.unwrap();
    assert_eq!(taken["controller"], "person");
    assert_eq!(setup.control.taken_over_by(BOT), Some(BotComputerTakeOverSource::Viewer));
    assert!(action.await.unwrap().is_err());
    let back = setup.invoke(channels::GIVE_BACK, &[json!(BOT)]).await.unwrap();
    assert_eq!(back["controller"], "bot");
    let err = setup.invoke(channels::TAKE_OVER, &[json!("bot:ghost")]).await.unwrap_err();
    assert!(err.contains("no longer exists"), "error: {err}");
}

/// main: dismissMigrationNotice forwards to the host
#[tokio::test]
async fn dismissing_the_migration_notice_reaches_the_host() {
    let setup = setup();
    setup.invoke(channels::DISMISS_MIGRATION_NOTICE, &[]).await.unwrap();
    assert_eq!(setup.host.reached(), vec!["dismissMigrationNotice"]);
}

/// ts: the pointer is the Bot's last action point, or null before it acted
#[tokio::test]
async fn the_pointer_is_the_bots_last_action_point_or_null_before_it_acted() {
    let setup = setup();
    let before = setup.invoke(channels::POINTER, &[json!(BOT)]).await.unwrap();
    assert!(before.is_null());
    setup
        .pointers
        .0
        .lock()
        .unwrap()
        .insert(BOT.to_owned(), BotComputerPointer { x: 512.0, y: 300.0, width: 1024.0, height: 768.0 });
    let after = setup.invoke(channels::POINTER, &[json!(BOT)]).await.unwrap();
    assert_eq!(after["x"], 512.0);
    assert_eq!(after["y"], 300.0);
    let err = setup.invoke(channels::POINTER, &[json!("../escape")]).await.unwrap_err();
    assert!(err.contains("Invalid bot id"), "error: {err}");
    setup.host.remove_record("never");
}
