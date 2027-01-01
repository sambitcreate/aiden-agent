//! In-process `AppHarness` over `aiden-desktop` (port of the `tests/e2e/fixtures.ts` fixture).
//! Dev-only.
//!
//! The Playwright fixture launches the built Electron app against a temp profile and a mock LM
//! Studio. Here the same app state (`aiden_desktop::App`) is mounted in a headless Rune runtime
//! ([`aiden_rune_test::Harness`]) over a temp profile, with `aiden-fake-provider` standing in
//! for LM Studio, a [`FakeClock`], sequential ids and a recording opener. Nothing opens a window
//! and nothing leaves loopback.
//!
//! Waiting: the app's background work (generation, provider checks) wakes the UI through the
//! Rune waker; [`AppHarness::wait_until`] pumps frames (which run the app's `poll`) and blocks on
//! that wake with a short bounded timeout between frames.

#![forbid(unsafe_code)]

pub mod env_names;
mod live_audio;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, RwLockWriteGuard};
use std::time::Duration;

use aiden_core::{FakeClock, IdSource, Platform, RecordingOpener, SequentialIds};
use aiden_desktop::generation::OriginRedirect;
use aiden_desktop::launch::ProfileLease;
use aiden_desktop::launch::run::AppRun;
use aiden_desktop::{App, AppPaths, LaunchEnv, PostExitUpdateSlot};
use aiden_json::Value;
use aiden_rune_test::Harness;
use aiden_testkit::TempRoot;

pub use aiden_fake_provider::{
    CutOffEnd, CutOffPart, E2E_ASSISTANT_RESPONSE, E2E_MODEL_DISPLAY_NAME, E2E_MODEL_ID, FakeOpenRouter, FakeProvider,
    LM_STUDIO_PROVIDER_ID, ScriptedCall, ToolScenario, ToolScenarioHandle, ToolScenarioState,
};
pub use aiden_rune_test::Node;
pub use live_audio::FakeLiveAudio;

/// `E2E_PROFILE_NAME`.
pub const E2E_PROFILE_NAME: &str = "E2E Local User";
/// `E2E_WORKSPACE_ID`.
pub const E2E_WORKSPACE_ID: &str = "aiden-e2e-workspace";
/// `COMPOSER_PRIMARY_NAME`: the composer's last button once nothing is running.
pub const COMPOSER_PRIMARY_NAMES: [&str; 4] =
    ["Send message", "Queue message", "Set up Aiden Live", "Start Aiden Live"];
/// LM Studio's default origin, which an `empty` seed redirects to the fake provider.
pub const DEFAULT_LM_STUDIO_ORIGIN: &str = "http://127.0.0.1:1234";
/// The fake clock's start: 2026-01-01T00:00:00Z.
pub const START_MS: i64 = 1_767_225_600_000;
/// How long [`AppHarness::wait_until`] waits by default (Playwright's `expect` timeout).
pub const DEFAULT_WAIT_MS: u64 = 10_000;
/// How often a frame looks, 5 ms apart, whether a Git read answered ([`AppHarness::pump`]).
const GIT_ANSWER_LOOKS: u32 = 400;

/// How much of an [`AppHarness::advance_clock`] jump is drawn frame by frame at 60 Hz (all of a
/// shorter one); the rest is fast-forwarded in one-second steps.
pub const ADVANCE_CLOCK_FRAMED_MS: u64 = 10_000;

/// `PortableConfigSeed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfigSeed {
    /// No providers: first-run setup connects LM Studio.
    Empty,
    /// The keyless LM Studio provider on the fake server.
    #[default]
    LmStudio,
}

/// The environment key image requests to OpenRouter use, and the fixture's fake value for it.
const IMAGE_OPENROUTER_KEY_ENV: &str = "AIDEN_IMAGE_OPENROUTER_API_KEY";
const FAKE_IMAGE_OPENROUTER_KEY: &str = "sk-or-v1-aiden-e2e-not-a-real-key";

/// The fixture's options (`portableConfigSeed`, `workspaceSeed`, `lmStudioCatalog`).
#[derive(Debug, Clone)]
pub struct Options {
    /// `portableConfigSeed`.
    pub config: ConfigSeed,
    /// `workspaceSeed`: the names of seeded workspaces, first is `aiden-e2e-workspace`.
    pub workspaces: Vec<String>,
    /// `lmStudioCatalog`.
    pub catalog: Option<Vec<String>>,
    /// The system appearance is dark.
    pub dark: bool,
    /// The window size.
    pub viewport: (f32, f32),
    /// Golden mode: mounts at [`aiden_rune_test::RENDER_SCALE`] (2.0) with the
    /// `RENDER_CONTRACT` base colour, opaque sidebar, and reduced/settled motion.
    pub golden: bool,
    /// Override host platform for lifecycle/platform tests (`None` uses `Platform::current()`).
    pub platform: Option<Platform>,
    /// Tests only: allow loopback `127.0.0.1` for transcript image fetches.
    pub loopback_transcript_images: bool,
    /// The first seeded workspace's `permission` (`None` keeps the fixture's `"full"`), as a TS
    /// spec's `workspaces:update` before it sends.
    pub workspace_permission: Option<String>,
    /// Extra environment variable overrides merged into `LaunchEnv::env_snapshot` (`appEnvironment`).
    pub env_vars: Vec<(String, String)>,
    /// What the person's environment holds beyond that: the programs the app starts may get it, and
    /// the app itself never reads it.
    pub person_env: Vec<(String, String)>,
    /// A first turn requests a model-generated chat title (`chatTitleService.startForFirstTurn`).
    /// On by default, like the TS e2e app: its fake provider answers the tool-free title request
    /// with the same deterministic reply, so a first turn leaves the chat titled
    /// "Deterministic E2E response received". `AIDEN_E2E_DISABLE_CHAT_TITLES=1` turns it off.
    pub chat_titles: bool,
    /// `fakeOpenRouter`: image requests go to a loopback OpenRouter, with a fake image key.
    pub fake_openrouter: bool,
    /// The program the app runs as, whose helpers it uses. Without one it has none.
    pub executable: Option<PathBuf>,
    /// A folder whose programs the app starts instead of this computer's, such as its own `git`.
    pub programs: Option<PathBuf>,
    /// The origin of a fake that answers for every hosted provider: a request to
    /// `https://host/path` reaches it as `/host/path`.
    pub hosted_providers: Option<String>,
    /// The app's ids, instead of the readable sequence.
    pub ids: Option<fn() -> Arc<dyn IdSource>>,
    /// The first group of the ids this app makes ([`Options::with_own_ids`]).
    pub id_prefix: u32,
    /// How often this profile's app was launched before.
    pub launches: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            config: ConfigSeed::LmStudio,
            workspaces: Vec::new(),
            catalog: None,
            dark: false,
            viewport: (1280.0, 800.0),
            golden: false,
            platform: None,
            loopback_transcript_images: false,
            workspace_permission: None,
            env_vars: Vec::new(),
            person_env: Vec::new(),
            chat_titles: true,
            fake_openrouter: false,
            executable: None,
            programs: None,
            hosted_providers: None,
            ids: None,
            id_prefix: 0,
            launches: 0,
        }
    }
}

impl Options {
    /// Seeds one workspace named `name` (`workspaceSeed: name`).
    pub fn with_workspace(mut self, name: &str) -> Self {
        self.workspaces.push(name.to_owned());
        self
    }

    /// The empty portable config (first-run setup).
    pub fn empty(mut self) -> Self {
        self.config = ConfigSeed::Empty;
        self
    }

    /// Enables golden mode (2x scale + `RENDER_CONTRACT` base colour).
    pub fn golden(mut self) -> Self {
        self.golden = true;
        self
    }

    /// Overrides the host platform.
    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.platform = Some(platform);
        self
    }

    /// Allows loopback `127.0.0.1` for transcript image fetches in tests.
    pub fn with_loopback_transcript_images(mut self) -> Self {
        self.loopback_transcript_images = true;
        self
    }

    /// Seeds the first workspace with `permission` (TS specs that test approvals switch it to
    /// `"ask"` with `workspaces:update` first).
    pub fn with_workspace_permission(mut self, permission: &str) -> Self {
        self.workspace_permission = Some(permission.to_owned());
        self
    }

    /// Overrides one environment variable in `LaunchEnv::env_snapshot` (TS `appEnvironment`).
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env_vars.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Sets a variable of the person's own, which only the programs the app starts may see.
    pub fn with_person_env(mut self, key: &str, value: &str) -> Self {
        self.person_env.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Starts a loopback OpenRouter for image generation (`fakeOpenRouter: true`).
    pub fn with_fake_openrouter(mut self) -> Self {
        self.fake_openrouter = true;
        self
    }

    /// Runs the app as `executable`, so its terminals run in the helper beside it.
    pub fn with_executable(mut self, executable: PathBuf) -> Self {
        self.executable = Some(executable);
        self
    }

    /// Every app of a test process makes the same ids in the same order. A test that relies on what
    /// the process keeps per chat (goals, a scheduled run's limits) takes ids of its own, so a test
    /// running beside it never answers for its chat.
    pub fn with_own_ids(mut self, prefix: u32) -> Self {
        self.id_prefix = prefix;
        self
    }

    /// Puts the programs in `folder` before this computer's.
    pub fn with_programs(mut self, folder: PathBuf) -> Self {
        self.programs = Some(folder);
        self
    }

    /// First turns request model-generated chat titles from the fake provider.
    pub fn with_chat_titles(mut self) -> Self {
        self.chat_titles = true;
        self
    }
}

/// A temp profile: userData, the portable root and home under one folder.
pub struct Profile {
    root: TempRoot,
    /// The app's paths.
    pub paths: AppPaths,
    /// The seeded workspace folder (or `workspace/` when none is seeded).
    pub workspace_dir: PathBuf,
}

impl Profile {
    fn new(workspace_name: Option<&str>) -> Self {
        let root = TempRoot::new();
        let paths = aiden_desktop::launch::test_profile(root.path());
        let workspace_dir = root.dir(workspace_name.unwrap_or("workspace"));
        if let Err(e) = aiden_desktop::launch::bootstrap(&paths) {
            panic!("the test profile could not be created: {e}");
        }
        Self { root, paths, workspace_dir }
    }

    /// The temp folder everything lives under.
    pub fn root(&self) -> &Path {
        self.root.path()
    }
}

fn set_first_workspace_permission(user_data: &Path, permission: &str) {
    let path = user_data.join("config.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()));
    let mut config: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()));
    let Some(first) = config.get_mut("workspaces").and_then(|w| w.get_mut(0)).and_then(|w| w.as_object_mut()) else {
        panic!("no seeded workspace in {}", path.display());
    };
    first.insert("permission".to_owned(), serde_json::Value::from(permission));
    write_private_json(&path, &config);
}

fn write_private_json(path: &Path, value: &serde_json::Value) {
    let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap_or_default());
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        panic!("could not create {}: {e}", parent.display());
    }
    if let Err(e) = std::fs::write(path, text) {
        panic!("could not seed {}: {e}", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            panic!("could not restrict {}: {e}", path.display());
        }
    }
}

/// Real elapsed time for waits on work outside the app's fake clock (child processes, the
/// browser engine, loopback servers, tokio timers). Reads the one allowlisted real clock,
/// [`aiden_core::SystemClock`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Stopwatch(aiden_core::SystemClock);

impl Stopwatch {
    /// A stopwatch started now.
    pub fn start() -> Self {
        Self(aiden_core::SystemClock::new())
    }

    /// Real time since [`Self::start`].
    pub fn elapsed(&self) -> Duration {
        aiden_core::Clock::monotonic(&self.0)
    }

    /// Whether `limit` of real time has passed since [`Self::start`].
    pub fn passed(&self, limit: Duration) -> bool {
        self.elapsed() >= limit
    }
}

/// A wait on work outside the app during which the app's clock keeps up with the real one, as wall
/// time does under Playwright. Rounds of [`AppHarness::pump`] move it 16 ms each however long they
/// take: on a busy computer ten real seconds were then half a second for the app, and what it does
/// after a delay of its own (the canvas saves 800 ms after an edit) never came due.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealWait {
    watch: Stopwatch,
    /// How far the app's clock moved in this wait.
    app: Duration,
}

impl RealWait {
    /// A wait that starts now.
    pub fn start() -> Self {
        Self { watch: Stopwatch::start(), app: Duration::ZERO }
    }

    /// Whether `limit` of real time has passed.
    pub fn passed(&self, limit: Duration) -> bool {
        self.watch.passed(limit)
    }

    /// One frame of `app`, a short rest for the work outside it, and the time it took.
    pub fn round(&mut self, app: &mut AppHarness) {
        app.pump();
        self.app += Duration::from_millis(16);
        pause(Duration::from_millis(20));
        let behind = self.watch.elapsed().saturating_sub(self.app).as_millis() as u64;
        if behind > 0 {
            app.clock.advance(behind);
            app.h.advance_in_steps(behind as f64, 1_000.0);
            self.app += Duration::from_millis(behind);
        }
    }
}

/// Launches hold this shared; [`hold_process_seams`] holds it alone.
static PROCESS_SEAMS: RwLock<()> = RwLock::new(());

std::thread_local! {
    static HOLDS_PROCESS_SEAMS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The process-global seams a launch installs (the analytics reporter, `install_reporter`) are one
/// per process, as in Electron, but `cargo test` runs many harnesses in one process: a harness that
/// launches later replaces an earlier one's. A test that reads those seams holds this guard; no
/// other harness launches until it drops (this thread's own launches still run).
pub struct ProcessSeams {
    _guard: RwLockWriteGuard<'static, ()>,
}

impl Drop for ProcessSeams {
    fn drop(&mut self) {
        HOLDS_PROCESS_SEAMS.with(|held| held.set(false));
    }
}

/// See [`ProcessSeams`].
pub fn hold_process_seams() -> ProcessSeams {
    let guard = PROCESS_SEAMS.write().unwrap_or_else(PoisonError::into_inner);
    HOLDS_PROCESS_SEAMS.with(|held| held.set(true));
    ProcessSeams { _guard: guard }
}

/// Blocks the calling test thread for at least `duration` of real time (parks until the
/// [`Stopwatch`] says it passed, so an early unpark never shortens it).
pub fn pause(duration: Duration) {
    let watch = Stopwatch::start();
    while let Some(left) = duration.checked_sub(watch.elapsed()).filter(|d| !d.is_zero()) {
        std::thread::park_timeout(left);
    }
}

/// Serializes the tests whose app runs a Remote Access listener. The listener binds the first
/// free port of a fixed per-profile range (`aiden_remote_host::lan_ports`), as one app per
/// machine does, so two apps in this test process share that range: one app's freed port is
/// the next app's first free candidate. Hold the guard for as long as the app's listener can
/// run, and past any check that its port is closed; declare it before the app so it drops last.
#[must_use = "the range is only held while the guard lives"]
pub fn hold_remote_port_range() -> std::sync::MutexGuard<'static, ()> {
    static RANGE: Mutex<()> = Mutex::new(());
    // The holder of the range may be about to launch, which waits for the seams.
    assert!(!HOLDS_PROCESS_SEAMS.get(), "take the port range before the process seams");
    RANGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serializes the tests whose app turns on Apps using Aiden (the loopback MCP server). Like TS
/// (`aidenMcpPortCandidates`), the server binds the first free port of a fixed range
/// (`AIDEN_MCP_DEVELOPMENT_PORT` + 7, the same for every profile) and a restart rebinds only the
/// saved port, so two apps in this test process share that range: a port one app frees is the
/// next app's first candidate, which breaks the first app's "closed while off" checks and its
/// restart on the saved port. Hold the guard for as long as the app's server can run, and past
/// any check that its port is closed; declare it before the app so it drops last.
#[must_use = "the range is only held while the guard lives"]
pub fn hold_mcp_port_range() -> std::sync::MutexGuard<'static, ()> {
    static RANGE: Mutex<()> = Mutex::new(());
    RANGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `seedPortableConfig`.
pub fn seed_portable_config(config_dir: &Path, base_url: &str, seed: ConfigSeed) {
    let providers = match seed {
        ConfigSeed::LmStudio => serde_json::json!([{
            "id": LM_STUDIO_PROVIDER_ID,
            "kind": "openai",
            "label": "LM Studio (local)",
            "baseUrl": base_url,
            "needsKey": false,
            "deployment": "local",
        }]),
        ConfigSeed::Empty => serde_json::json!([]),
    };
    write_private_json(
        &config_dir.join("config.json"),
        &serde_json::json!({ "providers": providers, "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );
}

/// `seedWorkspace`.
pub fn seed_workspace(user_data: &Path, workspace_dir: &Path, names: &[String], now: i64) {
    let mut workspaces = vec![serde_json::json!({
        "id": E2E_WORKSPACE_ID,
        "name": names.first().map(String::as_str).unwrap_or("Aiden E2E workspace"),
        "folderPath": workspace_dir.to_string_lossy(),
        "permission": "full",
        "createdAt": now,
        "updatedAt": now,
    })];
    for (index, name) in names.iter().enumerate().skip(1) {
        let folder = workspace_dir.parent().unwrap_or(workspace_dir).join(name);
        if let Err(e) = std::fs::create_dir_all(&folder) {
            panic!("could not create {}: {e}", folder.display());
        }
        workspaces.push(serde_json::json!({
            "id": format!("{E2E_WORKSPACE_ID}-{}", index + 1),
            "name": name,
            "folderPath": folder.to_string_lossy(),
            "permission": "full",
            "createdAt": now,
            "updatedAt": now,
        }));
    }
    write_private_json(
        &user_data.join("config.json"),
        &serde_json::json!({ "workspaces": workspaces, "seeded": true, "aidenDirMigratedAt": now }),
    );
}

/// The background-to-UI wake: the app's waker sets it and `wait_until` blocks on it.
#[derive(Default)]
struct Signal {
    woken: Mutex<bool>,
    cv: Condvar,
}

impl Signal {
    fn wake(&self) {
        *self.woken.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.cv.notify_all();
    }

    fn wait(&self, ms: u64) {
        let guard = self.woken.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut guard, _) = self
            .cv
            .wait_timeout_while(guard, Duration::from_millis(ms), |woken| !*woken)
            .unwrap_or_else(PoisonError::into_inner);
        *guard = false;
    }
}

/// Ends the fake provider's still-open responses when the test is over, before the app quits. A
/// test that leaves a streamed reply unfinished (a helper it never needed again) would otherwise
/// keep the app's model request blocked on the socket, and quitting waits for that request: the
/// test hangs at teardown. A real server going away closes the connection the same way. (A
/// relaunch drops it after the old app instead: see [`AppHarness::relaunch_with`].)
struct OpenStreamsCloser(Arc<FakeProvider>);

impl Drop for OpenStreamsCloser {
    fn drop(&mut self) {
        self.0.close_open_streams();
    }
}

/// The running app over a temp profile (`AidenE2e`).
pub struct AppHarness {
    /// Declared first so it drops first: ends the fake provider's open responses before the
    /// app quits (see [`OpenStreamsCloser`]).
    closer: OpenStreamsCloser,
    /// The mounted main window.
    pub h: Harness<App>,
    /// The mounted Quick Chat secondary window (`WindowOptions::launcher_panel()`).
    pub quick_chat: Harness<aiden_desktop::quick_chat::QuickChatWindow>,
    /// The fake LM Studio.
    pub provider: Arc<FakeProvider>,
    /// The fake OpenRouter, when the options ask for one. It outlives a relaunch.
    open_router: Option<Arc<FakeOpenRouter>>,
    /// The fake clock the app reads.
    pub clock: Arc<FakeClock>,
    /// Links and folders the app asked to open.
    pub opener: Arc<RecordingOpener>,
    /// The microphones and speakers Aiden Live finds; none until a test plugs some in.
    pub live_audio: Arc<FakeLiveAudio>,
    profile: Arc<Profile>,
    options: Options,
    signal: Arc<Signal>,
    /// The Git read that took too long to wait for again.
    held_git_read: u64,
    /// Every toast since the launch, for a wait that fails after its toast has gone.
    toasts_shown: Vec<(String, String)>,
    lease: Option<ProfileLease>,
    run: AppRun,
}

impl AppHarness {
    /// Starts the fake provider, seeds a fresh profile and launches the app.
    pub fn launch(options: Options) -> Self {
        let catalog: Option<Vec<&str>> = options.catalog.as_ref().map(|c| c.iter().map(String::as_str).collect());
        let provider = match FakeProvider::start_with_catalog(catalog.as_deref()) {
            Ok(p) => Arc::new(p),
            Err(e) => panic!("the fake provider could not start: {e}"),
        };
        let profile = Arc::new(Profile::new(options.workspaces.first().map(String::as_str)));
        seed_portable_config(&profile.paths.config_dir, &provider.base_url(), options.config);
        if !options.workspaces.is_empty() {
            seed_workspace(&profile.paths.user_data, &profile.workspace_dir, &options.workspaces, START_MS);
            if let Some(permission) = &options.workspace_permission {
                set_first_workspace_permission(&profile.paths.user_data, permission);
            }
        }
        let open_router = options.fake_openrouter.then(|| match FakeOpenRouter::start() {
            Ok(fake) => Arc::new(fake),
            Err(e) => panic!("the fake OpenRouter could not start: {e}"),
        });
        let clock = Arc::new(FakeClock::new(START_MS));
        Self::start(provider, open_router, profile, options, clock)
    }

    /// Launches the app in golden mode (`RENDER_SCALE` 2.0 + `RENDER_CONTRACT` base colour).
    pub fn launch_golden(options: Options) -> Self {
        Self::launch(options.golden())
    }

    fn start(
        provider: Arc<FakeProvider>,
        open_router: Option<Arc<FakeOpenRouter>>,
        profile: Arc<Profile>,
        options: Options,
        clock: Arc<FakeClock>,
    ) -> Self {
        // A launch installs process-global seams; wait for a test that holds them (`hold_process_seams`).
        let _seams = (!HOLDS_PROCESS_SEAMS.with(std::cell::Cell::get))
            .then(|| PROCESS_SEAMS.read().unwrap_or_else(PoisonError::into_inner));
        let lease = match aiden_desktop::launch::take_lease(&profile.paths) {
            Ok(lease) => lease,
            Err(e) => panic!("the profile lease was refused: {e}"),
        };
        // The app shows models without these facts until its own thread has read them; tests start after that.
        aiden_providers::bundled_catalog::shipped_catalog();
        let opener = Arc::new(RecordingOpener::default());
        let redirect = (options.config == ConfigSeed::Empty).then(|| OriginRedirect {
            from: DEFAULT_LM_STUDIO_ORIGIN.to_owned(),
            to: provider.base_url().trim_end_matches("/v1").to_owned(),
        });
        let redirect = match &options.hosted_providers {
            Some(fake) => Some(OriginRedirect {
                from: OriginRedirect::EVERY_PROVIDER.to_owned(),
                to: fake.trim_end_matches('/').to_owned(),
            }),
            None => redirect,
        };
        type AllowAddressPredicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;
        let transcript_image_allow_address: Option<AllowAddressPredicate> = options
            .loopback_transcript_images
            .then(|| Arc::new(|address: &str| address == "127.0.0.1") as AllowAddressPredicate);
        let home = profile.paths.home.to_string_lossy().into_owned();
        let mut env_pairs = vec![
            ("HOME".to_owned(), home.clone()),
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("LANG".to_owned(), "C".to_owned()),
            // A Linux test's Secure Storage selects the GNOME (Secret Service) backend, which
            // the harness backs with its in-memory keyring.
            ("XDG_CURRENT_DESKTOP".to_owned(), "GNOME".to_owned()),
            // Tests never hold the host awake (no `caffeinate`/`systemd-inhibit`) and never read
            // its idle time or power source. Holds are recorded nowhere (the profile's write
            // allowlist stays exact); a test that checks holds sets `AIDEN_E2E_KEEP_AWAKE_LOG=1`.
            ("AIDEN_E2E_KEEP_AWAKE_LOG".to_owned(), if cfg!(windows) { "NUL" } else { "/dev/null" }.to_owned()),
            ("AIDEN_E2E_KEEP_AWAKE_IDLE_SECONDS".to_owned(), "0".to_owned()),
            ("AIDEN_E2E_KEEP_AWAKE_ON_BATTERY".to_owned(), "0".to_owned()),
            // Never auto-discover the dev CEF bundle: a test that needs the real engine injects
            // one (`SidecarBrowserEngine::with_binary`) and serves loopback pages itself.
            ("AIDEN_BROWSER_ENGINE_DISCOVERY".to_owned(), "off".to_owned()),
            // Nobody sits at this window (`playwright.config.ts`): a test of what only an attended
            // start does sets it to `0`.
            ("AIDEN_E2E".to_owned(), "1".to_owned()),
            // Private temporary files stay in the test's own folder.
            ("TMPDIR".to_owned(), profile.root.dir("tmp").to_string_lossy().into_owned()),
            // Never launch this Mac's real Apple Foundation Models helper.
            (aiden_desktop::foundation_models::FOUNDATION_MODELS_HELPER_ENV.to_owned(), "off".to_owned()),
        ];
        if !options.chat_titles {
            env_pairs.push((aiden_desktop::turns::titles::DISABLE_CHAT_TITLES_ENV.to_owned(), "1".to_owned()));
        } else {
            env_pairs.retain(|(key, _)| key != aiden_desktop::turns::titles::DISABLE_CHAT_TITLES_ENV);
        }
        if open_router.is_some() {
            env_pairs.push((IMAGE_OPENROUTER_KEY_ENV.to_owned(), FAKE_IMAGE_OPENROUTER_KEY.to_owned()));
        }
        for (k, v) in &options.env_vars {
            if let Some(existing) = env_pairs.iter_mut().find(|(ek, _)| ek == k) {
                existing.1 = v.clone();
            } else {
                env_pairs.push((k.clone(), v.clone()));
            }
        }
        let path = options
            .programs
            .as_ref()
            .map_or_else(|| "/usr/bin:/bin".to_owned(), |folder| format!("{}:/usr/bin:/bin", folder.display()));
        env_names::assert_known(env_pairs.iter().map(|(name, _)| name.as_str()));
        let mut env = LaunchEnv {
            platform: options.platform.unwrap_or_else(Platform::current),
            env_snapshot: aiden_core::EnvSnapshot::from_pairs(env_pairs),
            clock: clock.clone(),
            // The app opened again never makes an id its profile already holds.
            ids: options.ids.map_or_else(
                || {
                    Arc::new(SequentialIds::new(options.id_prefix, 7 + options.launches * 1_000_000))
                        as Arc<dyn IdSource>
                },
                |ids| ids(),
            ),
            child_env: vec![("HOME".into(), home), ("PATH".into(), path), ("LANG".into(), "C".into())],
            dark: options.dark,
            viewport: options.viewport,
            version: "0.1.0".into(),
            opener: opener.clone(),
            redirect,
            transcript_image_allow_address,
        };
        if !options.person_env.is_empty() {
            let whole = env.child_env.iter().chain(&options.person_env).cloned();
            let whole = aiden_core::EnvSnapshot::from_pairs(whole.collect::<Vec<_>>());
            env = env.with_whole_environment(&whole);
        }
        // Tests never touch the real Keychain / Secret Service (COMMON.md rule 7): every credential
        // store the app builds encrypts through a process-local in-memory keyring.
        aiden_desktop::providers::services::install_memory_keyring_for_test();
        let run = AppRun::new(options.executable.clone(), &profile.paths);
        let mut app = run.build(profile.paths.clone(), env);
        // Tests never probe or spawn real external editors on the host OS.
        app.external_editors.record_only = true;
        app.create_images.open_router_redirect = open_router
            .as_ref()
            .map(|fake| OriginRedirect { from: "https://openrouter.ai".to_owned(), to: fake.origin() });
        // Tests never list, open or follow this computer's microphones and speakers.
        let live_audio = Arc::new(FakeLiveAudio::default());
        app.live.set_audio_host(live_audio.clone());
        let qc_bridge = Arc::clone(&app.quick_chat_bridge);
        let mut h = if options.golden {
            let contract = aiden_rune_test::golden::contract::contract();
            app.applied.reduce_motion = contract.reduced_motion;
            app.shell.translucent_sidebar = contract.translucent_sidebar;
            let mut h =
                Harness::mount_golden(app, aiden_desktop::diagnostics::guarded_view, options.viewport, options.dark);
            h.rt.set_system_reduced_motion(contract.reduced_motion);
            h
        } else {
            Harness::mount(app, aiden_desktop::diagnostics::guarded_view, options.viewport, options.dark)
        };
        h.rt.poll = Some(aiden_desktop::poll);
        h.rt.on_key = Some(aiden_desktop::on_key);
        h.rt.set_modifier_keys(true);
        let mut quick_chat = Harness::mount(
            aiden_desktop::quick_chat::QuickChatWindow::new(qc_bridge),
            aiden_desktop::quick_chat::window::view,
            (624.0, 240.0),
            options.dark,
        );
        quick_chat.rt.poll = Some(aiden_desktop::quick_chat::window::poll);
        quick_chat.rt.on_key = Some(aiden_desktop::quick_chat::window::on_key);
        let signal = Arc::new(Signal::default());
        let wake = signal.clone();
        h.update(move |s, _| s.start(Arc::new(move || wake.wake())));
        let closer = OpenStreamsCloser(Arc::clone(&provider));
        let mut harness = Self {
            closer,
            h,
            quick_chat,
            provider,
            open_router,
            clock,
            opener,
            live_audio,
            profile,
            options,
            signal,
            held_git_read: 0,
            toasts_shown: Vec::new(),
            lease: Some(lease),
            run,
        };
        harness.pump();
        if harness.options.golden {
            harness.h.settle();
        }
        harness
    }

    /// Quits and launches again over the same profile and fake provider (`aiden.relaunch()`).
    pub fn relaunch(self) -> Self {
        self.relaunch_with(|_| {})
    }

    /// Quits, does what an update left for after the quit, runs `between` on the profile directory,
    /// and launches again (`aiden.relaunch(fn)`).
    pub fn relaunch_with(self, between: impl FnOnce(&Profile)) -> Self {
        let Self { closer, h, quick_chat, provider, open_router, clock, profile, mut options, lease, run, .. } = self;
        // A relaunch quits with its replies still open (a reply cut short by the quit is the
        // point of many relaunch tests), so the old app goes first and only then are the
        // responses it left open ended.
        drop(quick_chat);
        drop(h);
        drop(closer);
        if let Some(l) = lease {
            drop(l.release());
        }
        run.finish();
        between(&profile);
        options.launches += 1;
        Self::start(provider, open_router, profile, options, clock)
    }

    /// Quits and launches again with `env` as the only extra environment
    /// (`aiden.relaunch(undefined, env)`).
    pub fn relaunch_with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.options.env_vars = env;
        self.relaunch()
    }

    /// Simulates a crash (`SIGKILL`: skips graceful shutdown of live runs and checks), runs
    /// `between` on the profile directory, and launches again.
    pub fn relaunch_after_crash(mut self, between: impl FnOnce(&Profile)) -> Self {
        self.h.update(|s, _| {
            s.goals.suppress_graceful_shutdown = true;
            s.suppress_graceful_shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        // A killed process writes nothing more. Here the old app winds down in this process and can
        // still record a cut-off reply as ended, so the run journal goes back to what it was.
        let journal = ["pi-runtime-effects-v1.sqlite", "pi-runtime-effects-v1.sqlite-wal"]
            .map(|name| self.profile.paths.user_data.join(name));
        let at_crash = journal.each_ref().map(|path| std::fs::read(path).ok());
        let Self { closer, h, quick_chat, provider, open_router, clock, profile, mut options, lease, .. } = self;
        // A relaunch quits with its replies still open (a reply cut short by the quit is the
        // point of many relaunch tests), so the old app goes first and only then are the
        // responses it left open ended.
        drop(quick_chat);
        drop(h);
        drop(closer);
        if let Some(l) = lease {
            drop(l.release());
        }
        // New files, so nothing the old app still holds open can reach them.
        drop(std::fs::remove_file(profile.paths.user_data.join("pi-runtime-effects-v1.sqlite-shm")));
        for (path, bytes) in journal.iter().zip(at_crash) {
            drop(std::fs::remove_file(path));
            if let Some(bytes) = bytes {
                std::fs::write(path, bytes)
                    .unwrap_or_else(|e| panic!("could not keep the run journal the crash left: {e}"));
            }
        }
        between(&profile);
        options.launches += 1;
        Self::start(provider, open_router, profile, options, clock)
    }

    /// The fake OpenRouter (`aiden.openRouter!`).
    #[track_caller]
    pub fn open_router(&self) -> &FakeOpenRouter {
        match &self.open_router {
            Some(fake) => fake,
            None => panic!("launch with `Options::with_fake_openrouter`"),
        }
    }

    /// The profile's paths.
    pub fn paths(&self) -> &AppPaths {
        &self.profile.paths
    }

    /// The update that starts once this app is gone.
    pub fn post_exit_update(&self) -> &PostExitUpdateSlot {
        &self.run.post_exit_update
    }

    /// The seeded workspace folder.
    pub fn workspace_dir(&self) -> &Path {
        &self.profile.workspace_dir
    }

    /// The temp root.
    pub fn root(&self) -> &Path {
        self.profile.root()
    }

    /// The options the profile was launched with.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// The app state.
    pub fn state(&self) -> &App {
        self.h.state()
    }

    /// Runs `f` on the app, as an event handler would, and returns what it returned.
    pub fn with_app<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> R {
        let mut out = None;
        self.h.update(|s, _| out = Some(f(s)));
        out.unwrap_or_else(|| panic!("the update did not run"))
    }

    /// Seeds installed external editors for tests (`workspaces:externalEditors`) without probing the OS.
    pub fn set_external_editors(
        &mut self,
        editors: Vec<aiden_desktop::core::external_editors::ResolvedExternalEditor>,
    ) {
        self.h.update(|s, _| s.set_external_editors_for_test(editors));
        self.pump();
    }

    /// Every `(editor_id, folder_path)` opened via the top-bar editor control in test mode.
    pub fn opened_editors(&self) -> Vec<(String, PathBuf)> {
        self.state().external_editors.opened.clone()
    }

    /// The Quick Chat secondary window's UI state.
    pub fn quick_chat_state(&self) -> &aiden_desktop::quick_chat::FloatingChatState {
        &self.quick_chat.state().state
    }

    /// Whether the Quick Chat secondary window is currently visible.
    pub fn quick_chat_visible(&self) -> bool {
        self.quick_chat.state().state.visible
    }

    /// Simulates a blur (`on_focus(..., false)`) on the Quick Chat secondary window.
    pub fn blur_quick_chat(&mut self) {
        self.quick_chat.update(|qc, tx| {
            aiden_desktop::quick_chat::window::on_focus(qc, false, tx);
        });
        self.pump();
    }

    /// One frame plus whatever the background delivered; the app's clock moves with the frame,
    /// as wall time does under Playwright. Advances the secondary Quick Chat window when open or
    /// when commands are pending on the bridge.
    pub fn pump(&mut self) {
        self.clock.advance(16);
        self.h.advance(16.0);
        self.await_git();
        // The app asked for another window size (design mode widening): the harness is the window.
        if let Some(size) = self.state().design_layout.requested_window_size {
            self.h.update(|app, _| {
                app.design_layout.take_window_request();
            });
            self.h.set_viewport(size, if self.options.golden { aiden_rune_test::RENDER_SCALE } else { 1.0 });
            self.options.viewport = size;
            self.h.advance(16.0);
        }
        self.note_toasts();
        let qc_active = self.quick_chat.state().state.visible
            || self.quick_chat.state().bridge.has_window_commands()
            || self.quick_chat.state().bridge.has_main_commands();
        if qc_active {
            self.quick_chat.advance(16.0);
            if let Some(bounds) = self.quick_chat.state().bounds {
                let target = (bounds.width as f32, bounds.height as f32);
                let cur = self.quick_chat.viewport();
                if (cur.0 - target.0).abs() > 0.5 || (cur.1 - target.1).abs() > 0.5 {
                    self.quick_chat.set_viewport(target, 1.0);
                }
            }
            if self.quick_chat.state().bridge.has_main_commands() {
                self.h.advance(16.0);
                self.quick_chat.advance(16.0);
            }
        }
        let region_warnings = rune::memo::region_warnings();
        assert!(
            region_warnings.is_empty(),
            "stale rune::region_with detected during AppHarness::pump:\n{}",
            region_warnings.join("\n")
        );
    }

    fn note_toasts(&mut self) {
        let toasts = &self.h.state().toasts;
        for id in toasts.ids() {
            let key = format!("{id:?}");
            if !self.toasts_shown.iter().any(|(shown, _)| *shown == key)
                && let Some(spec) = toasts.spec(id)
            {
                self.toasts_shown.push((key, spec.title.clone()));
            }
        }
    }

    /// What a failed wait says about the toasts: a refusal is often gone by then.
    fn toasts(&self) -> String {
        let shown: Vec<&str> = self.toasts_shown.iter().map(|(_, title)| title.as_str()).collect();
        format!("{:?}\nearlier toasts too: {shown:?}", self.state().live_toasts())
    }

    /// Git's answer about the open workspace comes from a thread of its own, usually within a few
    /// hundredths of a second, so the frame a test looks at has it. A read that Git holds up is
    /// waited for once: the window does not wait for it, so neither do the frames after it.
    fn await_git(&mut self) {
        let mut looks = 0;
        while let Some(read) = self.state().git_queries.reading().filter(|read| *read != self.held_git_read) {
            self.signal.wait(5);
            self.h.rt.frame(0.0);
            looks += 1;
            match self.state().git_queries.reading() {
                Some(same) if same == read && looks >= GIT_ANSWER_LOOKS => self.held_git_read = read,
                Some(same) if same == read => {}
                _ => {
                    looks = 0;
                    // What follows from the answer (cards that come or go) is drawn too.
                    self.h.rt.frame(0.0);
                }
            }
        }
    }

    /// Pumps frames until `pred` holds, waiting on the app's wake between frames. Panics with
    /// `what` after `DEFAULT_WAIT_MS`.
    #[track_caller]
    pub fn wait_until(&mut self, what: &str, pred: impl Fn(&Self) -> bool) {
        if !self.try_wait_until(DEFAULT_WAIT_MS, &pred) {
            panic!("timed out waiting for {what}\ntoasts: {}\ntree: {}", self.toasts(), self.h.tree());
        }
    }

    /// [`Self::wait_until`] with a bound; false on timeout.
    pub fn try_wait_until(&mut self, ms: u64, pred: &dyn Fn(&Self) -> bool) -> bool {
        let rounds = ms / 5;
        for _ in 0..rounds {
            self.pump();
            if pred(self) {
                return true;
            }
            self.signal.wait(5);
        }
        self.pump();
        pred(self)
    }

    // -------------------------------------------------------------------------------------
    // Queries.

    /// The first live element with `role` named `name`.
    pub fn role(&self, role: &str, name: &str) -> Option<Node> {
        self.h.by_role(role, name)
    }

    /// The first live button named `name`.
    pub fn button(&self, name: &str) -> Option<Node> {
        self.h.by_role("button", name)
    }

    /// The first live element whose name or text starts with `prefix`.
    pub fn starting_with(&self, role: &str, prefix: &str) -> Option<Node> {
        self.h.all_by_role(role).into_iter().find(|n| n.name().is_some_and(|name| name.starts_with(prefix)))
    }

    /// Some live element shows `text` exactly.
    pub fn has_text(&self, text: &str) -> bool {
        self.h
            .elements()
            .iter()
            .any(|e| !e.inert && (e.text.as_deref() == Some(text) || e.label.as_deref() == Some(text)))
    }

    /// Some live element's text contains `text`.
    pub fn has_text_containing(&self, text: &str) -> bool {
        self.h.elements().iter().any(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.contains(text)))
    }

    /// Whether the live element `role`/`name` reports the AccessKit `disabled` state.
    pub fn is_disabled(&self, role: &str, name: &str) -> bool {
        self.has_state(role, name, "disabled")
    }

    /// Whether the live element `role`/`name` reports `state` in its accessibility tree.
    pub fn has_state(&self, role: &str, name: &str, state: &str) -> bool {
        let tree = self.h.tree();
        tree.as_array().into_iter().flatten().any(|n| {
            n.get("role").and_then(|r| r.as_str()) == Some(role)
                && n.get("name").and_then(|r| r.as_str()) == Some(name)
                && n.get("states")
                    .and_then(|s| s.as_array())
                    .is_some_and(|s| s.iter().any(|v| v.as_str() == Some(state)))
        })
    }

    /// `composerPrimaryButton`.
    pub fn composer_primary_button(&self) -> Option<Node> {
        COMPOSER_PRIMARY_NAMES.iter().find_map(|name| self.button(name))
    }

    /// Every live element with `role`.
    pub fn all(&self, role: &str) -> Vec<Node> {
        self.h.all_by_role(role)
    }

    // -------------------------------------------------------------------------------------
    // Actions.

    /// Clicks the live element `role`/`name`, waiting for it to appear and remain stationary across
    /// the hover frame before dispatching the press (Playwright's stability + actionability check).
    #[track_caller]
    pub fn click_role(&mut self, role: &str, name: &str) {
        // Playwright's click scrolls the target into view and verifies it stays stable across the
        // hover frame so an async layout shift (e.g. an HTML visual reporting its height during
        // `App::tick` inside `hover_at`) never makes `pointer_down` miss at stale coordinates.
        let rounds = DEFAULT_WAIT_MS / 5;
        let mut last_scrolled: Option<(String, [f32; 4])> = None;
        for _ in 0..rounds {
            self.pump();
            if let Some(node) = self.role(role, name) {
                if self.hittable(&node) {
                    let (x, y) = node.center();
                    self.h.hover_at(x, y);
                    if let Some(after) = self.role(role, name) {
                        let (ax, ay) = after.center();
                        if (ax - x).abs() <= 0.5 && (ay - y).abs() <= 0.5 && self.hittable(&after) {
                            self.h.press_at(ax, ay);
                            self.pump();
                            return;
                        }
                    }
                    last_scrolled = None;
                    continue;
                }
                if let Some(key) = node.info.key.clone() {
                    let pos = (key.clone(), node.info.rect);
                    if last_scrolled.as_ref() != Some(&pos) {
                        last_scrolled = Some(pos);
                        self.h.update(|_, tx| tx.scroll_into_view(key));
                        self.pump();
                        continue;
                    }
                }
            } else {
                last_scrolled = None;
            }
            self.signal.wait(5);
        }
        panic!(
            "timed out waiting for {role} \"{name}\" to take clicks\ntoasts: {}\ntree: {}",
            self.toasts(),
            self.h.tree()
        );
    }

    /// Whether a click at `node`'s centre lands on it (no closing layer or overlay above it),
    /// as Playwright's actionability check requires.
    pub fn hittable(&self, node: &Node) -> bool {
        self.h.hittable(node)
    }

    /// Clicks the live button `name`, waiting for it to appear.
    #[track_caller]
    pub fn click_button(&mut self, name: &str) {
        self.click_role("button", name);
    }

    /// Clicks the first live `role` whose name starts with `prefix` (a `/^prefix/u` locator).
    #[track_caller]
    pub fn click_starting(&mut self, role: &str, prefix: &str) {
        let rounds = DEFAULT_WAIT_MS / 5;
        for _ in 0..rounds {
            self.pump();
            if let Some(node) = self.starting_with(role, prefix)
                && self.hittable(&node)
            {
                let (x, y) = node.center();
                self.h.hover_at(x, y);
                if let Some(after) = self.starting_with(role, prefix) {
                    let (ax, ay) = after.center();
                    if (ax - x).abs() <= 0.5 && (ay - y).abs() <= 0.5 && self.hittable(&after) {
                        self.h.press_at(ax, ay);
                        self.pump();
                        return;
                    }
                }
                continue;
            }
            self.signal.wait(5);
        }
        panic!(
            "timed out waiting for {role} starting \"{prefix}\" to take clicks\ntoasts: {}\ntree: {}",
            self.toasts(),
            self.h.tree()
        );
    }

    /// Clicks the element keyed `key`, waiting for it to appear.
    #[track_caller]
    pub fn click_key(&mut self, key: &str) {
        self.wait_until(&format!("element {key} to take clicks"), |a| a.h.by_key(key).is_some_and(|n| a.hittable(&n)));
        self.h.click(key);
        self.pump();
    }

    /// Focuses the field keyed `key`, selects everything and types `text` (`locator.fill`).
    pub fn fill(&mut self, key: &str, text: &str) {
        self.click_key(key);
        self.h.press("mod+a");
        self.h.press("Backspace");
        self.h.type_text(text);
        self.pump();
    }

    /// Types into whatever has focus.
    pub fn type_text(&mut self, text: &str) {
        self.h.type_text(text);
        self.pump();
    }

    /// Presses a chord.
    pub fn press(&mut self, chord: &str) {
        self.h.press(chord);
        self.pump();
    }

    /// Answers the open folder or file dialog with `path` (or cancels with `None`).
    #[track_caller]
    pub fn answer_file_dialog(&mut self, path: Option<PathBuf>) {
        self.wait_until("a file dialog", |a| a.h.rt.file_dialog().is_some());
        if let Err(e) = self.h.rt.resolve_file_dialog(path) {
            panic!("the file dialog could not be answered: {e:?}");
        }
        self.pump();
    }

    /// Advances the app's clock (toasts, relative times) and pumps.
    ///
    /// A jump longer than [`ADVANCE_CLOCK_FRAMED_MS`] fast-forwards all but its last
    /// [`ADVANCE_CLOCK_FRAMED_MS`] in one-second steps ([`Harness::advance_in_steps`]): Rune still
    /// polls at every timer the app asked for inside a step, as an idle window wakes for them, and
    /// the last stretch runs at 60 Hz so motion lands as before. Drawing every 16 ms of a 5-minute
    /// jump took about two minutes of wall time, long enough for the app's real-time timers (a
    /// Remote approval's 5-minute lifetime) to fire first under load.
    pub fn advance_clock(&mut self, ms: u64) {
        self.clock.advance(ms);
        if ms > ADVANCE_CLOCK_FRAMED_MS {
            self.h.advance_in_steps((ms - ADVANCE_CLOCK_FRAMED_MS) as f64, 1_000.0);
            self.h.advance(ADVANCE_CLOCK_FRAMED_MS as f64);
        } else {
            self.h.advance(ms as f64);
        }
        self.pump();
    }

    // -------------------------------------------------------------------------------------
    // Fixture helpers.

    /// `connectOnboardingLmStudio`.
    #[track_caller]
    pub fn connect_onboarding_lm_studio(&mut self) {
        self.click_key("onboarding-choice-lmstudio");
        self.wait_until("inline LM Studio server URL", |a| a.h.by_key("onboarding-server-url").is_some());
        self.click_starting("button", "Continue");
        self.wait_until("heading \"Project folder & safety\"", |a| {
            a.role("heading", "Project folder & safety").is_some()
        });
    }

    /// `finishLmStudioOnboarding`.
    #[track_caller]
    pub fn finish_lm_studio_onboarding(&mut self) {
        self.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
        assert!(self.is_disabled("button", "Continue"), "Continue starts disabled");
        self.fill("onboarding-name", E2E_PROFILE_NAME);
        self.click_starting("button", "Continue");
        self.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());
        self.connect_onboarding_lm_studio();
        self.click_button("Start using Aiden");
        self.wait_until("the setup dialog to close", |a| a.role("dialog", "Set up Aiden").is_none());
        self.wait_until("the selected model button", |a| {
            a.all("button").iter().any(|b| {
                b.name().is_some_and(|n| n.starts_with("Selected model: ") && n.ends_with(". Choose a model."))
            })
        });
    }

    /// Finish onboarding and open the post-onboarding Capability Studio dialog from Get started
    /// (`openCapabilityStudio` in `#1047` `tests/e2e/fixtures.ts`).
    #[track_caller]
    pub fn open_capability_studio(&mut self) {
        self.finish_lm_studio_onboarding();
        self.wait_until("Get started strip", |a| a.role("region", "Get started").is_some());
        self.click_button("Explore capabilities");
        self.wait_until("Capabilities dialog", |a| a.role("dialog", "Capabilities").is_some());
    }

    /// `chooseFolderlessWorkspace`.
    #[track_caller]
    pub fn choose_folderless_workspace(&mut self, name: &str) {
        let name = name.to_owned();
        self.h.update(|s, _| {
            if let Err(e) = aiden_desktop::workspaces::create(s, &name, None) {
                panic!("workspaces:create failed: {e}");
            }
            s.reload_workspaces();
            s.sync();
        });
        self.pump();
        // Playwright's `getByRole("button", { name: "Choose a workspace" })` matches a substring:
        // the trigger reads "<workspace>. Choose a workspace."
        self.wait_until("the workspace picker", |a| {
            a.all("button").iter().any(|b| b.name().is_some_and(|n| n.contains("Choose a workspace")))
        });
        if let Some(picker) =
            self.all("button").into_iter().find(|b| b.name().is_some_and(|n| n.contains("Choose a workspace")))
        {
            self.h.click_node(&picker);
        }
        self.wait_until("the workspace option", |a| a.starting_with("option", &name).is_some());
        if let Some(option) = self.starting_with("option", &name) {
            self.h.click_node(&option);
        }
        self.pump();
        // The headline reads "What should we build in {name}?" with the name as its own button.
        let headline = format!("What should we build in {name}?");
        self.wait_until(&headline, |a| {
            a.has_text("What should we build in ")
                && a.role("button", &name).is_some()
                && a.starting_with("option", &name).is_none()
        });
        self.h.focus(aiden_feature_composer_input_key());
        self.pump();
    }

    /// `waitForToastsToClear`: parks the pointer and lets every toast expire.
    pub fn wait_for_toasts_to_clear(&mut self) {
        self.h.rt.pointer_move(1.0, 1.0);
        for _ in 0..20 {
            if self.state().toasts.ids().is_empty() {
                return;
            }
            self.advance_clock(1_000);
        }
        assert!(self.state().toasts.ids().is_empty(), "toasts did not clear: {:?}", self.state().live_toasts());
    }

    /// Runs the app's `poll` once with nothing new delivered and reports whether it asked for a
    /// redraw, of the whole view or of one retained region. An idle app must answer false, or the
    /// window redraws every frame.
    pub fn poll_idle(&mut self) -> bool {
        self.clock.advance(16);
        let now = self.h.now_ms() + 16.0;
        let mut changed = false;
        self.h.update(|s, tx| {
            changed = aiden_desktop::poll(s, now, tx);
            changed |= tx.cold().is_some_and(|cold| !cold.retained_invalidations.is_empty());
        });
        changed
    }

    /// `assertNoPersistedProviderCredentials`.
    #[track_caller]
    pub fn assert_no_persisted_provider_credentials(&self) {
        let user_data = &self.paths().user_data;
        if let Some(keys) = read_optional_json(&user_data.join("provider-keys.json")) {
            let Some(o) = keys.as_object() else { panic!("provider-keys.json has an unexpected shape.") };
            assert!(
                o.is_empty(),
                "The keyless E2E profile persisted provider keys: {:?}.",
                o.keys().collect::<Vec<_>>()
            );
        }
        if let Some(pi) = read_optional_json(&user_data.join("pi-provider-credentials.json")) {
            let entries = pi.as_object().and_then(|o| o.get("entries")).and_then(Value::as_object);
            let Some(entries) = entries else { panic!("pi-provider-credentials.json has an unexpected shape.") };
            assert!(entries.is_empty(), "The keyless E2E profile persisted Pi credentials.");
        }
    }

    /// Sends `text` from the composer the way the TS specs do: focus, type, Enter
    /// (`composer.press("Enter")`).
    #[track_caller]
    pub fn send(&mut self, text: &str) {
        self.h.focus(aiden_feature_composer_input_key());
        self.type_text(text);
        self.press("Enter");
    }

    /// Sends `text` with the Send button instead of Enter.
    #[track_caller]
    pub fn send_with_button(&mut self, text: &str) {
        self.h.focus(aiden_feature_composer_input_key());
        self.type_text(text);
        self.click_button("Send message");
    }

    /// The live elements of `role` inside the element at `path` (Playwright's
    /// `locator.getByRole` scoped to a container).
    pub fn within(&self, path: &str, role: &str) -> Vec<Node> {
        let prefix = format!("{path}/");
        self.h
            .elements()
            .into_iter()
            .filter(|e| !e.inert && !e.exiting && e.role == role && e.path.starts_with(&prefix))
            .map(|info| Node { info })
            .collect()
    }

    /// Resizes the window (the harness's viewport) and pumps.
    pub fn resize(&mut self, size: (f32, f32)) {
        let scale = if self.options.golden { aiden_rune_test::RENDER_SCALE } else { 1.0 };
        self.h.set_viewport(size, scale);
        self.options.viewport = size;
        // A person's resize lands at once. Rune makes it a spring when something else changes the app in
        // the same frame (a provider's or Git's answer), which is up to the machine.
        self.h.settle();
        self.pump();
        self.pump();
    }

    /// Waits for the assistant's reply `text` in the transcript.
    #[track_caller]
    pub fn wait_for_reply(&mut self, text: &str) {
        let text = text.to_owned();
        self.wait_until(&format!("reply \"{text}\""), |a| {
            a.has_text_containing(&text) && a.state().turns.live.is_empty()
        });
    }
}

fn aiden_feature_composer_input_key() -> &'static str {
    aiden_desktop::view::COMPOSER_INPUT_KEY
}

/// `readJsonFile`.
pub fn read_json(path: &Path) -> Value {
    match std::fs::read_to_string(path) {
        Ok(text) => aiden_json::parse(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display())),
        Err(e) => panic!("could not read {}: {e}", path.display()),
    }
}

/// `readOptionalJson`.
pub fn read_optional_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    aiden_json::parse(&text).ok()
}
