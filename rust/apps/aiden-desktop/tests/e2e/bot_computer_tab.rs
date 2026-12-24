//! port-of: tests/e2e/bot-computer-tab.spec.ts
//!
//! Drives the real mounted desktop `AppHarness` (`DesktopBots` + `DesktopBotComputers` with fake
//! Lume/secrets/low-memory resource probe + real Bot side panel Computer tab + applied appearance
//! tokens) through the exact `bot-computer-tab.spec.ts` low-memory failure path (zero raw snapshot
//! injection, zero Keychain/network/VM touches).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult, CancelToken};
use aiden_bot_computers::host::{
    BotComputerHostDependencies, BotComputerSecrets, HostSupport, LumeResolver, LumeRunner, VncExposureProbe,
};
use aiden_bot_computers::lume_cli::{LumeCommand, LumeInvocation, LumeRun, LumeRunResult, RunLumeOptions};
use aiden_bot_computers::resources::BotComputerResourceProbe;
use aiden_bot_computers::restore_image_download::{RestoreImageFetcher, RestoreImageSpec};
use aiden_bot_computers::shared::{BotComputerController, BotComputerRunState, BotComputerViewerRequest};
use aiden_bot_computers::ssh::ProcessRunner;
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode};
use aiden_bot_computers::vm_names::BOT_COMPUTER_BASE_VM;
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::browser_tab::BotPanelTab;
use aiden_feature_bots_pages::computer_tab::{BotComputerTabAction, BotComputerTabState, bot_computer_activity_card};
use aiden_rune_test::Harness;
use aiden_theme::statics::Cascade;
use aiden_ui::pal::{Tone, to_color};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

const BOT_ID: &str = "bot-planner";
const VM: &str = "aiden-bot-0123456789abcdef";
const EMPTY_NOTE: &str = "It starts when Planner needs it, or when you start it here.";
const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenDesktopE2eTests0123456789";

/* ───────────────────────── deterministic Bot computer edges ───────────────────────── */

#[derive(Default)]
struct FakeCounts {
    started: AtomicUsize,
    memory_checks: AtomicUsize,
}

struct FakeResolver;

#[async_trait::async_trait]
impl LumeResolver for FakeResolver {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError> {
        Ok(LumeInvocation { command: "fake-lume".to_owned(), prefix_args: Vec::new() })
    }
}

struct FakeLume {
    counts: Arc<FakeCounts>,
    vms_dir: PathBuf,
    vms: Mutex<HashMap<String, String>>,
}

impl FakeLume {
    fn new(counts: Arc<FakeCounts>, vms_dir: PathBuf) -> Self {
        let mut vms = HashMap::new();
        vms.insert(BOT_COMPUTER_BASE_VM.to_owned(), "stopped".to_owned());
        vms.insert(VM.to_owned(), "stopped".to_owned());
        for name in [BOT_COMPUTER_BASE_VM, VM] {
            let dir = vms_dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("disk.img"), b"vm").unwrap();
        }
        Self { counts, vms_dir, vms: Mutex::new(vms) }
    }

    fn details(&self, name: &str, status: &str) -> serde_json::Value {
        serde_json::json!({
            "name": name,
            "os": "macOS",
            "status": status,
            "provisioningOperation": serde_json::Value::Null,
            "vncUrl": serde_json::Value::Null,
            "ipAddress": serde_json::Value::Null,
            "sshAvailable": serde_json::Value::Null,
            "locationName": self.vms_dir.to_string_lossy(),
            "macAddress": "a6:4f:2c:9e:13:10",
        })
    }

    fn fail(message: &str) -> LumeRunResult {
        LumeRunResult { exit_code: Some(1), stdout: String::new(), stderr: format!("Error: {message}\n") }
    }
}

#[async_trait::async_trait]
impl LumeRunner for FakeLume {
    async fn run(
        &self,
        _invocation: &LumeInvocation,
        command: &LumeCommand,
        _options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError> {
        match command {
            LumeCommand::Get { name } => {
                let vms = self.vms.lock().unwrap();
                let Some(status) = vms.get(name) else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}")));
                };
                let details = self.details(name, status);
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("{}\n", serde_json::to_string(&serde_json::json!([details])).unwrap()),
                    stderr: String::new(),
                })
            }
            LumeCommand::List => {
                let vms = self.vms.lock().unwrap();
                let entries: Vec<serde_json::Value> =
                    vms.iter().map(|(name, status)| self.details(name, status)).collect();
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("{}\n", serde_json::to_string(&serde_json::json!(entries)).unwrap()),
                    stderr: String::new(),
                })
            }
            LumeCommand::Run(LumeRun { name, .. }) => {
                self.counts.started.fetch_add(1, Ordering::SeqCst);
                Ok(Self::fail(&format!("unexpected start of {name} under low memory")))
            }
            LumeCommand::Ssh { .. } => Ok(LumeRunResult {
                exit_code: Some(0),
                stdout: format!("{HOST_KEY} root@guest\n"),
                stderr: String::new(),
            }),
            _ => Ok(LumeRunResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() }),
        }
    }
}

struct MemorySecrets {
    values: Mutex<BTreeMap<String, String>>,
}

impl MemorySecrets {
    fn new() -> Self {
        Self { values: Mutex::new(BTreeMap::new()) }
    }
}

#[async_trait::async_trait]
impl BotComputerSecrets for MemorySecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.values.lock().unwrap().get(name).cloned())
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.values.lock().unwrap().insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        self.values.lock().unwrap().retain(|key, _| key != prefix && !key.starts_with(&format!("{prefix}:")));
        Ok(())
    }
}

/// Reports 1 GiB free memory (less than the 8 GiB a Bot computer requires), so the real
/// `BotComputerHost::ensure_running` -> `require_resources` refuses the start with a memory error.
struct LowMemoryProbe {
    counts: Arc<FakeCounts>,
}

#[async_trait::async_trait]
impl BotComputerResourceProbe for LowMemoryProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(250 * 1024 * 1024 * 1024)
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        self.counts.memory_checks.fetch_add(1, Ordering::SeqCst);
        Ok(1024 * 1024 * 1024)
    }
}

struct NeverExposed;

#[async_trait::async_trait]
impl VncExposureProbe for NeverExposed {
    async fn exposed(&self, _port: u16) -> bool {
        false
    }
}

struct UnusedFetcher;

#[async_trait::async_trait]
impl RestoreImageFetcher for UnusedFetcher {
    async fn download(
        &self,
        _url: &str,
        _have: u64,
        _partial_path: &Path,
        _total_bytes: u64,
        _cancel: CancelToken,
        _on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError> {
        Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "unexpected download"))
    }
}

struct FakeProcessRunner;

#[async_trait::async_trait]
impl ProcessRunner for FakeProcessRunner {
    async fn run(
        &self,
        _command: &str,
        _args: &[String],
        _options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        Ok(BoundedProcessResult {
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        })
    }
}

fn install_low_memory_computers(app: &mut AppHarness) -> (tempfile::TempDir, Arc<FakeCounts>) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("bot-computers");
    std::fs::create_dir_all(&root).unwrap();
    let persisted = serde_json::json!({
        "version": 1,
        "settings": { "maxRunning": 2, "idleStopMinutes": 10 },
        "setup": { "baseBuild": "25G83", "baseVersion": "26.6.2" },
        "computers": {
            BOT_ID: {
                "vmName": VM,
                "baseBuild": "25G83",
                "createdAt": 1000,
            }
        }
    });
    std::fs::write(root.join("state.json"), serde_json::to_vec_pretty(&persisted).unwrap()).unwrap();

    let counts = Arc::new(FakeCounts::default());
    let lume = Arc::new(FakeLume::new(Arc::clone(&counts), root.join("vms")));
    let mut deps = BotComputerHostDependencies::new(root);
    deps.lume_resolver = Arc::new(FakeResolver);
    deps.lume_runner = lume;
    deps.support = Arc::new(HostSupport::supported);
    deps.secrets = Arc::new(MemorySecrets::new());
    deps.resources = Arc::new(LowMemoryProbe { counts: Arc::clone(&counts) });
    deps.fetcher = Some(Arc::new(UnusedFetcher));
    deps.image = RestoreImageSpec {
        version: "26.6.2".to_owned(),
        build: "25G83".to_owned(),
        url: "https://updates.cdn-apple.com/test/UniversalMac_26.6.2_25G83_Restore.ipsw".to_owned(),
        bytes: 2688,
        sha256: "275fa1ad7bca9b1c0df6717905db621829c027ebe8568c46fd66315346f19e40".to_owned(),
    };
    deps.poll_interval_ms = 5;
    deps.launch_settle_ms = 1;
    deps.run_process = Arc::new(FakeProcessRunner);
    deps.vnc_exposed = Arc::new(NeverExposed);
    deps.guest_driver_executable = None;
    deps.guest_driver_notice = None;
    app.state().services.bot_computers.install_dependencies(true, deps);
    (tmp, counts)
}

struct ActivityCardHost {
    tab: BotComputerTabState,
    palette: Pal,
    typography: Type,
}

fn render_activity_card(host: &ActivityCardHost, _: &mut Cx<ActivityCardHost>) -> El {
    let on_action = Rc::new(|h: &mut ActivityCardHost, action: BotComputerTabAction| {
        if action == BotComputerTabAction::OpenComputerCard {
            h.tab.open_from_activity();
        }
    });
    col().child(bot_computer_activity_card(&host.tab, on_action, &host.palette, &host.typography))
}

fn app_color_of_text(app: &AppHarness, text: &str) -> rune::Color {
    app.h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(text))
        .unwrap_or_else(|| panic!("no text element {text:?} in mounted desktop App"))
        .text_color
        .unwrap_or_else(|| panic!("text element {text:?} has no resolved color"))
}

/// ts: a computer that fails to start says why in the status red, not in the empty state's grey
#[test]
fn a_computer_that_fails_to_start_says_why_in_the_status_red_not_in_the_empty_states_grey() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    // Real Bot created through DesktopBots's application service.
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(BOT_ID.to_owned()),
            bot: BotCreateInput::new("Planner", "Plans meals").description("Plans meals"),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .expect("create Planner");
    assert_eq!(app.state().services.bots.get_bot(BOT_ID).expect("get Bot").map(|b| b.name), Some("Planner".to_owned()));

    // Real DesktopBotComputers backed by fake Lume/secrets/low-memory resource probe.
    let (_tmp, counts) = install_low_memory_computers(&mut app);
    let status = app
        .state()
        .services
        .bot_computers
        .status_snapshot()
        .expect("bot computers status snapshot")
        .expect("bot computers status ok");
    let computer = status
        .computers
        .into_iter()
        .find(|c| c.bot_id == BOT_ID)
        .expect("Planner's stopped computer in status_snapshot");
    assert_eq!(computer.vm_name, VM);
    assert_eq!(computer.state, BotComputerRunState::Stopped);
    assert_eq!(computer.controller, BotComputerController::Bot);
    assert_eq!(counts.started.load(Ordering::SeqCst), 0, "status listing must never start a VM");
    assert_eq!(counts.memory_checks.load(Ordering::SeqCst), 0, "status listing must never check start resources");

    // Navigate to Planner through the real Bots sidebar and let the real live feed deliver its snapshot.
    app.click_role("button", "Bots");
    app.wait_until("Planner listed under Bots", |a| a.button("Planner").is_some());
    app.click_button("Planner");
    app.wait_until("real live feed delivered Planner's chat snapshot", |a| {
        a.state().bots_ui.active_bot_id.as_deref() == Some(BOT_ID)
            && a.state().bots_ui.chat_pane.snapshot().is_some()
            && a.role("textbox", "Message Planner").is_some()
    });

    // The desktop's applied appearance supplies the exact same palette and type scale the Bot
    // views use. Resolve `--status-red` and `--text-secondary` from the cascade as the page does.
    let applied = app.state().applied.clone();
    let cascade = Cascade::applied(applied.scheme, &applied.tokens);
    let css_status_red = cascade.color("--status-red").expect("--status-red token");
    let css_text_secondary = cascade.color("--text-secondary").expect("--text-secondary token");
    let resolved_red = to_color(css_status_red);
    let resolved_secondary = to_color(css_text_secondary);
    let palette = Pal::new(&applied);
    let typography = Type::of(&applied);
    assert_eq!(palette.status(Tone::Red).ink, resolved_red);
    assert_eq!(palette.text2, resolved_secondary);

    // Clicking the Activity card requests `start: true` on the Computer tab.
    let mut activity_tab = BotComputerTabState::new(BOT_ID, "Planner", true, true, BotPanelTab::Activity);
    activity_tab.on_computer_status(Some(computer));
    let mut activity_h = Harness::mount(
        ActivityCardHost { tab: activity_tab, palette, typography },
        render_activity_card,
        (600.0, 200.0),
        false,
    );
    activity_h.settle();
    activity_h.click("bot-computer-card");
    activity_h.settle();
    assert_eq!(activity_h.state().tab.active_tab, BotPanelTab::Computer);
    assert_eq!(
        activity_h.state().tab.viewer_grants_requested,
        vec![BotComputerViewerRequest { start: true }],
        "clicking the Activity card asks main to start the computer"
    );

    // Open Planner's real mounted Bot side panel on the Computer tab; it loads the stopped
    // computer from `DesktopBotComputers::status_snapshot()` without starting any VM.
    app.click_button("Planner settings");
    app.wait_until("Computer tab visible in Bot panel", |a| a.role("tab", "Computer").is_some());
    app.click_role("tab", "Computer");
    app.wait_until("Computer tab loaded Planner's stopped computer", |a| {
        a.h.by_key("bot-computer-tab").is_some() && a.button("Start").is_some()
    });
    assert_eq!(counts.started.load(Ordering::SeqCst), 0, "opening Computer tab did not start a VM");
    assert_eq!(counts.memory_checks.load(Ordering::SeqCst), 0);

    // Clicking Start in the real mounted Computer tab invokes `start_computer_async` ->
    // `DesktopBotComputers::viewer_grant(BOT_ID, true)` -> `require_resources` low-memory refusal.
    app.click_button("Start");
    app.wait_until("failed start alert visible in Bot panel", |a| {
        a.h.by_key("bot-computer-start-error").is_some() && a.button("Try again").is_some()
    });

    assert_eq!(counts.memory_checks.load(Ordering::SeqCst), 1, "real resource check ran on start");
    assert_eq!(counts.started.load(Ordering::SeqCst), 0, "low memory refused before starting any VM");

    let start_error = app.state().bots_ui.computer_tab.start_error.clone().expect("real memory refusal error");
    assert!(
        start_error.to_ascii_lowercase().contains("free memory"),
        "expected free-memory refusal from DesktopBotComputers, got: {start_error}"
    );
    let alert = app.h.by_key("bot-computer-start-error").expect("the failed start alert");
    assert_eq!(alert.info.role, "alert");
    assert!(app.has_text_containing("free memory"));
    assert!(app.button("Try again").is_some(), "Try again is offered after the failed start");
    assert!(app.has_text(EMPTY_NOTE), "the empty-state note stays above the alert");

    // The theme's own tokens are the oracle: the alert uses status-red and the note text-secondary.
    let alert_color = app_color_of_text(&app, &start_error);
    let note_color = app_color_of_text(&app, EMPTY_NOTE);
    assert_ne!(resolved_red, resolved_secondary, "--status-red differs from --text-secondary");
    assert_eq!(alert_color, resolved_red, "the alert text uses --status-red");
    assert_eq!(note_color, resolved_secondary, "the note keeps --text-secondary");

    // Clicking "Try again" asks DesktopBotComputers::viewer_grant again and keeps the alert red.
    app.click_button("Try again");
    app.wait_until("Try again re-ran the real resource check", |_| counts.memory_checks.load(Ordering::SeqCst) >= 2);
    app.wait_until("alert remains visible after Try again", |a| {
        a.h.by_key("bot-computer-start-error").is_some() && a.button("Try again").is_some()
    });
    assert_eq!(counts.started.load(Ordering::SeqCst), 0, "Try again still refused before starting a VM");
    assert_eq!(app_color_of_text(&app, &start_error), resolved_red);
}
