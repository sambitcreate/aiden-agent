//! The desktop app's state: the headless services it runs on and the UI state every feature
//! keeps in it. [`App::new`] reads the profile once; [`App::start`] starts the tokio runtime and
//! the generation service (`AppSpec::setup`); [`poll`] drains background events each frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_runtime::effects::EffectStore;
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_chat_orchestration::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, CommandSender, GenerationService, ServiceDeps, open_rule_book,
};
use aiden_chats::{ChatStore, ChatStoreOptions};
use aiden_compaction::ProviderRetry;
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{Clock, IdSource, Platform};
use aiden_feature_approvals::ApprovalsState;
use aiden_feature_composer::{ComposerSnapshot, ComposerState, WorkspaceEntry};
use aiden_feature_models::{ModelSelection, ModelsUi};
use aiden_feature_onboarding::OnboardingUi;
use aiden_feature_providers::ProvidersUi;
use aiden_feature_settings::SettingsUi;
use aiden_feature_transcript::{TranscriptSnapshot, TranscriptUi};
use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind, MemoryFactsPort};
use aiden_generation_core::prompt_cache::StableHeadRegistry;
use aiden_json::{Object, Value};
use aiden_kernel::Kernel;
use aiden_profile::WriteAllowlist;
use aiden_providers::discovery::ModelDiscovery;
use aiden_settings_core::{AppSettings, SettingsSection};
use aiden_settings_service::{OnboardingService, ProfileService, SettingsService};
use aiden_shell::host::{ChipData, LoadState, ShellUi, SidebarChat, SidebarData, TopBarData};
use aiden_shell::top_bar_presence::TitleReveal;
use aiden_shell_core::route::Route;
use aiden_shell_core::sidebar::SidebarWorkspace;
use aiden_shell_core::title_reveal::{CHAT_TITLE_FADE_OUT_MS, CHAT_TITLE_REVEAL_DURATION_MS};
use aiden_theme::{AppearanceConfig, AppliedAppearance, SystemAppearance};
use aiden_ui::platform::Host;

use crate::core::external_editors::{
    ExternalEditorsState, OpenFolderInEditor, PREFERRED_EDITOR_STORAGE_KEY, ResolvedExternalEditor,
    SystemEditorLauncher, discover_external_editors, open_folder_in_external_editor,
};
use crate::providers::ProvidersState;
use crate::turns::DesktopOwedTurnHost;
use crate::turns::generation::{
    AskPolicy, CoalescingSink, DesktopMemoryFacts, PiRuntime, Prompt, ProviderBook, Sessions,
};
use crate::turns::limits::Limits;
use crate::turns::tools::WorkspaceTools;

/// `modelReadinessMessage` when no usable chat model is chosen (chat-pane.tsx).
pub const CHOOSE_MODEL: &str = "Choose a chat model, or add one in Settings → Providers.";

/// The renderer document id the window's generations are owned by.
pub const DOCUMENT_ID: &str = "main-window";

/// Where the profile lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// Electron's userData (chats, settings, workspaces, window state).
    pub user_data: PathBuf,
    /// The portable root (`~/.aiden`).
    pub config_dir: PathBuf,
    /// The home folder.
    pub home: PathBuf,
}

/// What the launch read once (master plan 4.4: one `EnvSnapshot`, then plain data).
#[derive(Clone)]
pub struct LaunchEnv {
    pub platform: Platform,
    /// The environment captured at launch (the one snapshot; never re-read).
    pub env_snapshot: aiden_core::EnvSnapshot,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdSource>,
    /// The environment `run_command` children see.
    pub child_env: Vec<(String, String)>,
    /// The system appearance is dark.
    pub dark: bool,
    /// The window size the view lays out at.
    pub viewport: (f32, f32),
    /// The app's version.
    pub version: String,
    /// Opens links and folders outside the app.
    pub opener: Arc<dyn aiden_core::Opener>,
    /// Tests only: send one loopback origin's requests to the fake provider.
    pub redirect: Option<crate::generation::OriginRedirect>,
    /// Tests only: override transcript-image address checks (e.g. loopback counting fake).
    pub transcript_image_allow_address: Option<aiden_web::transport::AllowAddress>,
}

/// What background work hands the UI thread.
#[derive(Debug)]
pub enum UiEvent {
    /// A turn event (generation, start and approve replies).
    Turns(crate::turns::Event),
    /// A Providers request finished.
    Providers(crate::providers::Event),
    /// App-level work; the menu and window-state hooks add theirs.
    App(AppEvent),
}

/// App-level background events (the menu and window-state work lands here).
#[derive(Debug)]
pub enum AppEvent {
    /// A transcript image load requested by clicking "Load image" finished.
    TranscriptImageLoaded { src: String, result: Result<rune::Image, Option<String>> },
    /// A chat's prompt-cache countdown, last refresh or last miss changed.
    PromptCacheChanged,
    /// A stored chat's title changed (`chats:metadata-updated` reveal trigger).
    ChatTitleChanged { chat_id: String },
    /// `chats:renameWithFoundationModels`: manual "Rename with Apple" finished on its worker thread.
    AppleRenameFinished {
        chat_id: String,
        result: Result<aiden_chat_orchestration::title::ChatTitleRenameResult, String>,
    },
    /// Background external editor discovery finished (`workspaces:externalEditors`).
    ExternalEditorsLoaded { editors: Vec<ResolvedExternalEditor> },
    /// NOTE V7-6: a folder could not be opened in an editor (`workspaces:openInEditor` rejected).
    ExternalEditorOpenFailed { label: String, message: String },
    /// NOTE V7-10: the Profile page's snapshot was drawn, as a PNG (`crate::profile_page`).
    ProfileSnapshotDrawn { result: Result<Vec<u8>, String> },
    /// A connector's live status changed (`mcp:statusChanged`, pushed by the status registry).
    McpStatusChanged { status: aiden_mcp::status_events::McpLiveStatus },
    /// A Settings → Connectors browser sign-in (`mcp:authorize`) finished on its worker thread.
    McpAuthorizeFinished { server_id: String, result: Result<aiden_feature_settings::mcp::McpAuthorizeResult, String> },
    /// A folder's files were listed for the `@` picker, or could not be (`crate::mention_index`).
    MentionFilesListed { root: PathBuf, files: Option<Vec<aiden_composer_core::mentions::MentionCandidate>> },
    /// The Changes card's background line totals for `folder` (`environment_ui::workspace_line_counts`).
    WorkspaceLineCounts { folder: String, additions: usize, deletions: usize },
    /// `aiden_show_controls` presented an inert settings card in `chat_id`.
    AppControlPanelShown { chat_id: String, panel: crate::app_controls::AppControlPanel },
    /// `aiden_set_preference` applied a setting change on disk; mirror live in the window.
    AppControlChanged { control: String, value: aiden_json::Value },
    /// `aiden_open` requested navigating to a Settings destination.
    AppControlOpen { destination: String, reply: Option<std::sync::mpsc::Sender<&'static str>> },
    /// Progress line from an in-flight repository clone (`workspaces:clone-progress`).
    WorkspaceCloneProgress { progress: aiden_feature_composer::WorkspaceCloneProgress },
    /// Background repository clone finished (`workspaces:clone`).
    WorkspaceCloneFinished {
        clone_id: String,
        destination: String,
        result: Result<(), aiden_feature_composer::WorkspaceCloneOutcome>,
    },
    /// A paired phone started a turn on `chat_id`: its saved message shows and the window follows
    /// the run live (read-only: the phone owns its stop, approvals and questions).
    RemoteTurnStarted { chat_id: String, stream_id: String, provider_id: String, model: String },
    /// A paired phone's turn saved its reply (or failed to start); refresh the chat list and the
    /// open transcript, and drop the live run of `stream_id`.
    RemoteChatChanged { chat_id: String, stream_id: Option<String> },
    /// A paired phone deleted `chat_id` (the store removal and its journals already landed).
    RemoteChatDeleted { chat_id: String },
    /// `chats:pendingAttention` changed with no generation event to carry it (a detached prompt
    /// was recorded or dismissed): the Inbox and Dock badge recount.
    PendingAttentionChanged,
    /// GitHub pull requests and follow-through (`crate::github_pr`).
    GitHub(crate::github_pr::GitHubEvent),
    /// Chats that run other chats (`crate::child_chats`).
    ChildChats(crate::child_chats::ChildChatEvent),
    /// Subagents runtime snapshots, live transcripts, and background counts (`crate::subagents_ui`).
    Subagents(crate::subagents_ui::SubagentsEvent),
    /// NOTE R-sched-A1: scheduled tasks' chats, turns and notifications (`crate::schedule_runtime`).
    Scheduled(crate::schedule_runtime::ScheduleUiEvent),
    /// NOTE D-remote-d: the keep-awake controller's status changed (`schedule:keep-awake-changed`).
    KeepAwakeChanged,
    /// NOTE D-remote-d: a paired phone created, updated or removed a workspace
    /// (`workspaces:changed`): the side window re-reads its workspaces and chats.
    WorkspacesChanged,
    /// A workspace's access or record is changing: its terminals and Git watch close.
    CloseWorkspacePanes { workspace_id: String },
    /// An agent tool may have changed files in this workspace (`workspace:files-touched`).
    WorkspaceFilesTouched { workspace_id: String },
    /// NOTE DS-git: a Git mutation changed `workspace_id`'s repository (`git:changed`).
    GitChanged { workspace_id: String },
    /// Computer Use readiness or pending-continue state changed.
    ComputerUseChanged,
    /// The OS went back online after a drop (the window's `online` event; `online_signal`).
    WentOnline,
    /// System woke from sleep, screen unlocked, or network interfaces changed (`peer-host-manager-main.ts`).
    PeerWake,
    /// Design mode was toggled from an agent tool (`design_mode`) or runtime event.
    DesignModeChanged { chat_id: String, enabled: bool },
    /// Live updater snapshot changed (Checking / Downloading / Ready / Error / Idle).
    UpdaterChanged,
    /// Asynchronous manual or background update check settled.
    UpdaterCheckFinished { manual: bool, outcome: aiden_updater::AppUpdateCheckOutcome },
    /// Asynchronous privileged package install / restart settled.
    UpdaterRestartFinished { result: Result<aiden_updater::AppUpdateRestartResult, String> },
    /// Armed update restart requesting protected app quit so `main.rs` drops `ProfileLease` before relaunch.
    UpdaterQuitForUpdate,
    /// Manual update dialog notice emitted by [`aiden_updater::AppUpdateService`].
    UpdaterDialog(aiden_updater::UpdaterDialog),
}

/// State of the `⌘/` Keyboard shortcuts modal dialog (`KeyboardShortcutsDialog`).
#[derive(Debug, Clone, Default)]
pub struct ShortcutsDialogState {
    pub query: rune::TextEdit,
    pub query_focused: bool,
    pub dialog_state: aiden_ui::components::overlay::DialogState,
}

/// Wakes the UI thread; set once the event loop exists (`AppSpec::setup`).
#[derive(Clone, Default)]
pub struct WakeSlot(Arc<Mutex<Option<rune::Waker>>>);

impl WakeSlot {
    /// Installs the event loop's waker.
    pub fn set(&self, waker: rune::Waker) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    /// Wakes the event loop, if there is one.
    pub fn wake(&self) {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(wake) = waker {
            wake();
        }
    }
}

/// The sending half: queues an event and wakes the UI thread.
#[derive(Clone)]
pub struct UiSender {
    tx: Sender<UiEvent>,
    wake: WakeSlot,
}

impl UiSender {
    /// A channel and its sender.
    pub fn channel(wake: WakeSlot) -> (Self, Receiver<UiEvent>) {
        let (tx, rx) = channel();
        (Self { tx, wake }, rx)
    }

    /// Queues `event` (dropped once the app is gone) and wakes the loop.
    pub fn send(&self, event: UiEvent) {
        let _ = self.try_send(event);
    }

    /// Queues `event` and wakes the loop, returning `false` once the receiver is dropped.
    pub fn try_send(&self, event: UiEvent) -> bool {
        if self.tx.send(event).is_ok() {
            self.wake.wake();
            true
        } else {
            false
        }
    }

    /// Wakes the UI loop without queuing an event.
    pub fn wake(&self) {
        self.wake.wake();
    }
}

pub use aiden_ui::toast::ToastKind;

/// A toast's measured height for the stack's placements: Sonner's 16 pt padding, a 13 pt title
/// at line height 1.5, and a description at 1.4 after the 6 pt gap (`toast_view`).
pub(crate) fn toast_height(description: bool) -> f32 {
    let font = aiden_ui::components::toast_view::TOAST_FONT_SIZE;
    let title = 16.0 * 2.0 + font * 1.5;
    if description { title + 6.0 + font * 1.4 } else { title }
}

/// The background half: services that run off the UI thread.
pub struct Background {
    pub runtime: tokio::runtime::Runtime,
    pub commands: CommandSender,
    pub service: GenerationService,
    pub remote: Arc<crate::remote_access::DesktopRemoteHost>,
    pub computer_use: Arc<crate::computer_use::DesktopComputerUse>,
    pub antigravity: Arc<aiden_acp::antigravity::AntigravityService>,
    pub codex: Option<Arc<crate::providers::codex::DesktopCodex>>,
    pub foundation_models: Arc<crate::foundation_models::DesktopFoundationModels>,
    pub suppress_graceful_shutdown: Arc<std::sync::atomic::AtomicBool>,
    /// Aborts any still-open provider HTTP/SSE streams during quit so `tokio::runtime::Runtime`
    /// drop never hangs on stalled socket reads.
    pub stream_shutdown: Arc<crate::turns::generation::StreamShutdownRegistry>,
    /// `contextLifecycleService`: every `/compact`, from a window or Telegram.
    pub context_lifecycle: Arc<crate::turns::context_lifecycle::DesktopContextLifecycle>,
    /// `notifyWorkspaceFilesTouched`: tells the window that a tool may have changed its files.
    pub files_touched: aiden_skills::workspace_files_touched::WorkspaceFilesTouched,
}

/// How long quitting waits for live replies (`SHUTDOWN_GENERATION_GRACE_MS`): longer than a stopped
/// child may take, so the child can report before its parent's deadline.
pub const SHUTDOWN_GENERATION_GRACE_MS: u64 =
    aiden_subagents::child_runtime::DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS + 1_000;

impl Drop for Background {
    fn drop(&mut self) {
        self.foundation_models.dispose();
        if let Some(codex) = &self.codex {
            codex.shutdown();
        }
        // Shut down owed turns before waiting on live runs (TS `llmClient.abortAll()`), so no
        // queued/owed turn begins while the app is tearing down.
        self.service.shut_down_owed_turns();
        if !self.suppress_graceful_shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            let grace = std::time::Duration::from_millis(SHUTDOWN_GENERATION_GRACE_MS);
            if !self.runtime.block_on(self.service.shutdown(grace)) {
                eprintln!("aiden: a reply did not settle before Aiden quit");
            }
            self.runtime.block_on(self.antigravity.shutdown());
        }
        // Abort any remaining stalled provider HTTP/SSE streams (side calls, watchdogs, timed-out
        // turns, or simulated hard-crash teardown) before dropping the tokio runtime.
        self.stream_shutdown.abort_all();
        self.computer_use.shutdown();
        self.remote.stop_and_settle(&self.runtime);
        self.foundation_models.settle_stops();
    }
}

/// `scopeAliases` of the shared store (`memory-store-main.ts`): a workspace with a folder keeps
/// its legacy uuid scope for downgrade compatibility and duplicates it into the folder-hash scope
/// chats use. No workspace chats keep the default workspace's id scope.
fn memory_scope_aliases(local: Option<&Value>) -> Vec<aiden_memory::ScopeAlias> {
    local
        .and_then(|doc| doc.get("workspaces"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|workspace| !workspace.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|workspace| {
            let id = workspace.get("id").and_then(Value::as_str)?;
            let folder = workspace.get("folderPath").and_then(Value::as_str).filter(|path| !path.is_empty())?;
            Some(aiden_memory::ScopeAlias {
                from: aiden_memory::MemoryScope::workspace(id),
                to: aiden_memory::MemoryScope::workspace(crate::turns::generation::shared_workspace_scope_id(
                    std::path::Path::new(folder),
                )),
            })
        })
        .collect()
}

/// `interruptedWaits`: what a reply was waiting on, saved in `<userData>/interrupted-waits.json`
/// so the Resume card and the Inbox can offer it after a quit or crash.
pub type InterruptedWaits = aiden_chat_orchestration::interrupted_wait::InterruptedWaitStore<
    aiden_chat_orchestration::interrupted_wait::InterruptedWaitFile,
    Box<dyn Fn() -> f64 + Send + Sync>,
>;

/// The headless services the window runs on.
/// `readTodo(chatId)`: the chat's durable todo journal, projected for progress reads.
pub type TodoSnapshots = Arc<dyn Fn(&str) -> Option<aiden_json::Value> + Send + Sync>;

pub struct Services {
    pub stores: Arc<PortableConfigStores>,
    /// The config store that ran `ensureSeeded`; later reads retry a deferred key migration.
    pub config: Arc<aiden_settings_service::ConfigStore>,
    pub settings: SettingsService,
    pub onboarding: OnboardingService,
    pub profile: ProfileService,
    pub chats: Arc<ChatStore>,
    /// The one `GitService` for display reads and mutations (TS `main.ts`), so the read caches
    /// and mutation epochs are shared.
    pub git: Arc<aiden_git::GitService>,
    /// Headless browser service (CEF sidecar started only on explicit use).
    pub browser: Arc<aiden_browser::engine::BrowserService>,
    /// Local workspace HTML/PDF preview file server (lazy loopback server started only on preview).
    pub browser_files: Arc<aiden_browser::files::BrowserFileService>,
    _title_subscription: aiden_chats::Subscription,
    /// `chatStore.onTitleChanged((chatId) => designTitleFollow.follow(chatId))`.
    _design_title_subscription: aiden_chats::Subscription,
    pub rules: Arc<ToolApprovalRuleBook>,
    pub providers: ProviderBook,
    /// The provider key store, the models.dev catalog service and the pi.dev refresher.
    pub provider_services: crate::providers::services::ProviderServices,
    pub discovery: Arc<ModelDiscovery>,
    pub sessions: Arc<Sessions>,
    /// What running turns and the window share about chat prompt caches.
    pub prompt_caches: Arc<crate::prompt_cache::DesktopPromptCaches>,
    pub effects: Arc<EffectStore>,
    /// The shared memory database (`<configDir>/memory`), read for prompts and written by chat.
    pub memory: Arc<aiden_memory::MemoryStore>,
    pub folder_memory_moves: aiden_memory::FolderMemoryMoves<aiden_memory::FileFolderMemoryMovesDeps>,
    pub memory_facts: Arc<dyn MemoryFactsPort>,
    pub stable_heads: Arc<Mutex<StableHeadRegistry>>,
    /// `chatDeletionGate`: closes turn admission while a chat and its runtime state are deleted.
    pub deleting_chats: Arc<aiden_chats::deletion::ChatDeletionGate>,
    /// `deletedChatIds`: exact tombstones for the window's life, so a late delivery (a held
    /// copy, a navigation) cannot reinstall a chat the person deleted.
    pub deleted_chats: Arc<aiden_chats::chat_cache::DeletedChats>,
    pub tool_folders: Arc<Mutex<HashMap<String, PathBuf>>>,
    pub chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub wake: WakeSlot,
    pub ui: UiSender,
    pub events: Receiver<UiEvent>,
    /// TS `chatTurnAdmission` (`llm-turn-gates-main.ts`): the one process-wide append-to-
    /// generation lease owner the send path admits through.
    pub admission: ChatTurnAdmission,
    pub background: Option<Background>,
    pub pi_runtime: Option<PiRuntime>,
    /// `forkSummaryService`: summarizes a fork's source after the cut (set in `start`).
    pub fork_summaries: Arc<std::sync::OnceLock<aiden_chat_orchestration::fork_summary::ForkSummaryService>>,
    /// `interruptedWaits`: approvals and questions a reply was waiting on when Aiden quit or
    /// crashed (`interrupted-waits-main.ts`).
    pub interrupted_waits: Arc<InterruptedWaits>,
    /// `hostRunRegistry`: every local run and what it is waiting on, for the Inbox and dock badge.
    pub host_runs: Arc<aiden_chat_orchestration::host_runs::HostRunRegistry>,
    /// `createHostRunRecorders`: the one writer that feeds both the attention registry above and
    /// the Remote run journal the paired-device `/runs/*` routes stream from.
    pub run_records: aiden_remote_server::run_records::RunRecorders,
    /// `chatProgressEvents`: the invalidations the paired-device progress channel observes.
    pub progress_events: Arc<aiden_remote_host::progress_events::ChatProgressEvents>,
    /// `readTodo(chatId)`: the chat's durable todo journal for an idle progress read.
    pub todo_snapshots: TodoSnapshots,
    /// The runs started as owed turns (`owed:<stream>` owners): the cards `owedTurnPrompts` keeps,
    /// which another surface may answer and which are denied once their lifetime ends.
    pub owed_runs: aiden_chat_orchestration::owed_turn_approvals::OwedTurnRuns,
    /// `detachedPrompts`: prompts a window left behind, kept for the Inbox's Unavailable rows.
    pub detached_prompts: Arc<aiden_chat_orchestration::pending_attention::DetachedPromptLog>,
    /// `chatTitleService`: a first turn's model-generated title (set in `start`).
    pub titles: Arc<std::sync::OnceLock<aiden_chat_orchestration::title::ChatTitleService>>,
    pub limits: Limits,
    pub web_tools: Arc<crate::turns::tools::WebToolsRuntime>,
    /// The bounded local diagnostics journal (`diagnostic-journal.ts`).
    pub diagnostics: Arc<aiden_analytics::diagnostic_journal::Journal>,
    /// Product analytics (`createAnalyticsService`): consent, the crash tap and the transport.
    pub analytics: Arc<aiden_analytics::service::AnalyticsService>,
    /// `AppUpdaterService`: a source build answers `unavailable` and never checks (integrations
    /// 1.16, 2.1). It is also where a signed distribution build's controller would sit.
    pub updater: aiden_updater::UpdaterService,
    /// The 90-day closed-outcome counters beside the journal (`diagnostic-health.ts`).
    pub diagnostic_health: Arc<aiden_analytics::diagnostic_health::DiagnosticHealth>,
    /// `toolOutputStore`: `<userData>/tool-output-spills.json` (retained oversized tool output).
    pub tool_outputs: Arc<aiden_tools::tool_output_store::ToolOutputStore>,
    /// `displayImageArtifactStore`: `<userData>/display-image-artifacts.json` (staged image recovery).
    pub display_image_artifacts: Arc<aiden_chats::display_image_store::DisplayImageArtifactStore>,
    /// Desktop-hosted Remote Access (`RemoteAccessService`, lazy until enabled).
    pub remote: Arc<crate::remote_access::DesktopRemoteHost>,
    /// Shared Agent Skills registry (composer `$` picker, Settings → Skills, tool catalog, prompt, handoff).
    pub skills: Option<Arc<aiden_skills::HostSkills>>,
    /// Lazy MCP client manager (connects only on turns or explicit Settings status/test actions).
    pub mcp: Arc<aiden_chat_orchestration::mcp::McpManager>,
    /// Portable credential snapshot listener & serialized mutation lane (`portable-credential-snapshot.ts`).
    pub credential_snapshot: Arc<aiden_config::credential_snapshot::PortableCredentialSnapshot>,
    /// Per-turn desktop extensions (`ask_user_question`, `rpiv-todo`, `advisor`, `display_image`, `AGENTS.md`).
    pub extensions: Arc<crate::turns::extensions::DesktopExtensions>,
    /// Ephemeral `/btw` side-question service.
    pub btw: Arc<crate::turns::btw::DesktopBtwService>,
    /// GitHub pull requests, PR follows, chat check-backs, and Composio service tool wiring.
    pub github: crate::github_pr::DesktopGitHubState,
    /// Chats that run other chats (`chat-orchestration.json`, tool runtime, completions).
    pub child_chats: Arc<crate::child_chats::DesktopChildChats>,
    /// Subagents runtime (`subagent` tool, snapshots, transcripts, cancellation).
    pub subagents: Arc<crate::subagents_ui::DesktopSubagentRuntime>,
    /// Durable subagent core services (V1/V2 run store dispatcher, transcript store, runtime diagnostics, control).
    pub subagents_core: Arc<crate::subagents_core::DesktopSubagentCore>,
    /// Subagent tools, watchdog + LSP prepass, and workflow runtime (`G-subtools`).
    pub subagent_tools: Arc<crate::subagent_tools::DesktopSubagentTools>,
    /// Chat background jobs registry shared between `WorkspaceTools` and `keep_awake`.
    pub background_jobs: Arc<aiden_chat_orchestration::background_jobs::BackgroundJobs>,
    /// Computer Use & Form Fill service (macOS desktop control + form fill artifact store).
    pub computer_use: Arc<crate::computer_use::DesktopComputerUse>,
    /// Apple Foundation Models: the on-device connection chat titles and Settings share.
    pub foundation_models: Arc<crate::foundation_models::DesktopFoundationModels>,
    /// NOTE H1-bot-computers: Bot computers host/control/sessions/viewer service (manual-only).
    pub bot_computers: Arc<crate::bot_computers::DesktopBotComputers>,
    /// NOTE H2H-desktop-bots-mount: Full Bots subsystem (runtime, handlers, Telegram, bubbles, remote).
    pub bots: Arc<crate::bots::DesktopBots>,
    /// The app's one schedule store (Scheduled page, scheduler and Bot routines).
    pub schedule_store: Arc<aiden_schedule::store::ScheduleStore>,
    /// NOTE G-agent: workspace artifacts store, runner, handlers, tool, and remote saved pages.
    pub artifacts: Arc<crate::artifacts_ui::DesktopArtifacts>,
    /// NOTE G-subtools2: pending approval card bridge for ACP harness permission requests.
    pub acp_approvals: Arc<crate::turns::acp::DesktopAcpApprovals>,
    /// Live Design Mode & Studio runtime (`v0.6`).
    pub design: Arc<crate::design::DesktopDesignRuntime>,
    /// Owned Tokio runtime backing `design` when launched outside an ambient runtime.
    design_runtime_owner: Option<Arc<tokio::runtime::Runtime>>,
}

/// The desktop app's state.
pub struct App {
    pub paths: AppPaths,
    pub env: LaunchEnv,
    pub services: Services,
    pub kernel: Rc<Kernel<App>>,
    // Navigation.
    pub history: Vec<Route>,
    /// Per-history-entry `aidenBotList` flag (`renderer/lib/bot-routes.ts`), kept parallel to [`Self::history`].
    pub bot_list_history: Vec<bool>,
    pub history_index: usize,
    /// The draft chat's id (`/`), used when its first message creates it.
    pub draft_id: String,
    // Data.
    pub settings: Option<AppSettings>,
    pub appearance: AppearanceConfig,
    pub applied: AppliedAppearance,
    /// The provider list, the chat model in force and the Providers requests.
    pub providers: ProvidersState,
    /// The Agent Slider projected from the portable config (`agentSlider`), validated on read.
    pub agent_slider: Option<aiden_provider_prefs::agent_slider_view::AgentSliderSettings>,
    /// `agentSliderUnreadable`: `config.json` holds an `agentSlider` that does not validate.
    pub agent_slider_unreadable: bool,
    pub workspaces: Vec<WorkspaceEntry>,
    /// Every chat's live reply, queue and busy mode.
    pub turns: crate::turns::TurnsState,
    /// The unsent follow-up queues, their pause and compaction holds (DT-queue).
    pub queue: crate::turns::queue::QueueState,
    /// The open chat could not be read from disk (`chat.isError` in chat-pane.tsx): the page
    /// shows "This chat couldn’t be loaded" with Try again instead of an empty transcript.
    pub chat_load_failed: bool,
    /// Sonner's toaster.
    pub toasts: aiden_ui::toast::ToastStack,
    // Feature UI state.
    pub shell: ShellUi,
    pub sidebar: SidebarData,
    pub inbox: crate::dock_badge::InboxDesktopState,
    pub top: TopBarData,
    pub transcript_ui: TranscriptUi,
    /// Queued `/copy` / `/export` and the one-export-at-a-time gate (`chat_copy_export`).
    pub chat_copy_export: crate::chat_copy_export::ChatCopyExportState,
    /// The chat's shared math engine (`renderer/lib/markdown-math.ts`): loaded at launch, so
    /// every reply's Markdown typesets formulas and a re-parse reuses its formula cache.
    pub markdown_math: std::rc::Rc<std::cell::RefCell<aiden_markdown::math::MathTypesetter>>,
    /// The transcript deadline `poll` last asked a frame for (a reveal release, a fold landing,
    /// Copied expiring, the jump button showing): reaching it redraws even when no state changed.
    pub transcript_due: Option<f64>,
    /// NOTE Gate-e2e2: fixed-period `poll` wakes, one pending deadline per source (an idle
    /// window stops polling every frame once a turn ends).
    pub periodic_wakes: crate::periodic_wake::PeriodicWakes,
    pub transcript: TranscriptSnapshot,
    /// Monotonic revision bumped whenever transcript-visible local or remote state changes,
    /// letting Find-in-chat fingerprint in O(1) without hashing every stored message per tick.
    pub transcript_find_rev: u64,
    /// Cached fork-summary card for the open local chat (populated by [`Self::reload_transcript`]),
    /// so per-tick Find-in-chat fingerprinting and painting never re-read the chat JSON from disk.
    pub(crate) open_chat_fork_summary: Option<aiden_feature_transcript::fork_summary::ForkSummary>,
    /// Last O(1) digest of the non-`messages` live/overlay transcript fields populated by
    /// [`Self::sync`], used to bump [`Self::transcript_find_rev`] only when those fields change.
    transcript_live_digest: u64,
    pub composer: ComposerState,
    pub composer_snap: ComposerSnapshot,
    /// The open chat's approvals (the card above the composer).
    pub approvals: ApprovalsState,
    /// Every other chat's approvals: a pending card belongs to its chat and comes back with it.
    pub(crate) approvals_by_chat: HashMap<String, ApprovalsState>,
    /// The chat [`Self::approvals`] belongs to.
    pub(crate) approvals_owner: String,
    pub settings_ui: SettingsUi,
    /// Settings → Voice & Speech (`aiden-feature-voice`).
    pub voice_ui: aiden_feature_voice::VoiceSpeechPageState,
    /// Composer voice dictation state (`aiden-feature-voice`).
    pub composer_dictation: aiden_feature_voice::composer_dictation::ComposerDictationState,
    /// 280×56 floating dictation pill state (`aiden-feature-voice`).
    pub dictation_pill: aiden_feature_voice::pill::DictationPillState,
    /// Global dictation + composer voice runtime (R-voice): hotkey, recorder, transcription, paste.
    pub dictation: crate::dictation::DictationRuntime,
    /// Manual on-device model downloads in flight (R-voice).
    pub voice_downloads: Vec<(String, std::sync::mpsc::Receiver<crate::hosts::voice::ModelDownloadDone>)>,
    /// Text-to-Speech / Read Aloud runtime (`aiden-tts`).
    pub tts: crate::tts::DesktopTtsState,
    /// NOTE Fix-H1-live: Aiden Live voice runtime, views and app-control window port.
    pub live: crate::live::LiveDesktop,
    /// Simulators & Devices runtime (`aiden-devices` + `aiden-feature-devices`).
    pub devices: crate::devices::DesktopDevicesState,
    pub onboarding_ui: OnboardingUi,
    pub models_ui: ModelsUi,
    /// Settings → Agent Slider (`agent-slider-settings.tsx`).
    pub slider_settings_ui: aiden_feature_models::slider_settings::SliderSettingsUi,
    /// The Agent Slider page's one action toast (`id: "agent-slider-action"`).
    pub slider_action_toast: Option<aiden_ui::toast::ToastId>,
    pub providers_ui: ProvidersUi,
    pub foundation_models_ui: crate::foundation_models::FoundationModelsUi,
    /// The ready-to-show gate passed (`ready-to-show`).
    pub ready: bool,
    /// Writes the app made (debug write guard).
    pub writes: Vec<PathBuf>,
    /// The draft workspace the sidebar last expanded for (`draftWorkspaceId` effect).
    expanded_for_draft: Option<String>,
    /// The active workspace was expanded once (`initializedExpansionRef`).
    expansion_initialized: bool,
    /// The chat the composer's text and attachments belong to (the composer is keyed by chat).
    composer_owner: String,
    /// Unsent text and attachments of the chats the person left.
    composer_drafts: HashMap<String, (rune::TextEdit, Vec<aiden_protocol::Attachment>)>,
    /// Guidance still waiting for its answer in a chat the person has left.
    pub(crate) detached_sends: HashMap<String, aiden_feature_composer::DetachedSubmission>,
    /// Drafts the person left with unsent text, by id → workspace (session only, never on disk).
    pub(crate) draft_workspaces: HashMap<String, String>,
    /// NOTE R-git2: `createFirstMessageCommitter` for this window (`turns::first_message`).
    pub(crate) first_message_committer: Option<Arc<crate::turns::first_message::DesktopFirstMessageCommitter>>,
    /// The system appearance the last frame saw (`nativeTheme.shouldUseDarkColors`); the view
    /// records it and `poll` applies a change.
    pub system_dark_seen: std::cell::Cell<Option<bool>>,
    /// The system's `prefers-reduced-motion` the last frame saw; `poll` applies a change, so a
    /// "System" Reduce Motion preference follows the OS as the TS appearance engine does.
    pub system_reduced_motion_seen: std::cell::Cell<Option<bool>>,
    /// The system reduced-motion state `apply_appearance` resolves "System" against.
    pub system_reduced_motion: bool,
    /// The window's size now (starts at the launch size).
    viewport: (f32, f32),
    /// The keyboard shortcuts in force: the profile's `keybindings` (with the legacy global
    /// keys migrated, as `setupApplicationMenu` does) over the catalog defaults.
    bindings: aiden_keymap::overrides::EffectiveBindings,
    /// The profile's canonical keybinding overrides.
    keybinding_overrides: aiden_keymap::overrides::KeybindingOverrides,
    /// The root's size the last frame laid out at; `poll` applies a change.
    viewport_seen: std::cell::Cell<Option<(f32, f32)>>,
    /// Wired shell/composer/transcript pure cores (lifecycle, window controls, navigation,
    /// readiness, guarded history, drafts, broadcasts, transcript image handler).
    pub shell_cores: crate::shell_wiring::ShellCores,
    /// The native menu, the global-shortcut registrations and the keybinding transaction queue.
    pub menu: crate::menu::Menu,
    /// The tracked `main-window-state.json` state and its pending debounced write.
    pub window_state: crate::window_state::WindowState,
    /// Pending in-window fallback popup menu for platforms without native popups (`on_popup_menu`).
    pub popup_menu: Option<rune::PopupMenuRequest>,
    /// Last seen stored chat titles, to emit [`TitleReveal`] only on changes after startup.
    pub(crate) known_titles: HashMap<String, String>,
    /// Active generated-title reveal animation for the sidebar row and header host.
    pub title_reveal: Option<TitleReveal>,
    /// Host clock (ms) when `title_reveal` expires.
    pub title_reveal_until_ms: Option<f64>,
    /// Discovered external editors and preferred editor choice (`Open` top-bar control).
    pub external_editors: ExternalEditorsState,
    /// State of the "Choose editor" menu in the top bar while open.
    pub editor_menu: Option<aiden_ui::components::overlay::MenuState>,
    /// State of the `⌘/` "Keyboard shortcuts" modal dialog while open.
    pub shortcuts_dialog: Option<ShortcutsDialogState>,
    /// State of the `⌘K` Command palette modal dialog while open (v0.2).
    pub command_palette: Option<crate::command_palette::PaletteState>,
    pub palette_faults: crate::command_palette::PaletteFaultSeams,
    /// Resolved window chrome for this window (`Mac`, `Aiden` Linux title bar, or `System`).
    pub window_chrome: aiden_shared::window_chrome::WindowChrome,
    /// Missing workspace/worktree notice and draft New-worktree selection.
    pub workspace_folder: crate::workspace_folder::WorkspaceFolderState,
    /// In-flight repository clones for the workspace picker (v0.2).
    pub workspace_clones: crate::workspace_intake::WorkspaceCloneManager,
    /// NOTE R-worktrees: draft New worktree sends and the Work in menu state.
    pub worktree_sends: crate::worktree_send::WorktreeSendState,
    /// NOTE DS-git: the window's Git display queries and the active repository's metadata watcher.
    pub git_queries: crate::git_queries::GitQueries,
    pub git_watch: crate::git_queries::GitWatch,
    /// NOTE R-git-wt: the sidebar's Delete worktree… confirmation.
    pub worktree_delete: crate::worktree_delete::WorktreeDeleteState,
    /// The sidebar's Remove “name” confirmation.
    pub workspace_remove: crate::workspace_remove::WorkspaceRemoveState,
    /// Floating Quick Chat window & state machine (v0.2).
    pub quick_chat: crate::quick_chat::FloatingChatState,
    /// Shared bridge connecting the main `App` to the secondary Quick Chat Rune window.
    pub quick_chat_bridge: Arc<crate::quick_chat::QuickChatBridge>,
    /// Workspace files the `@` picker has listed.
    pub mention_index: crate::mention_index::MentionIndex,
    /// Every running turn, background run and waiting prompt, per chat (`chat-activity.ts`).
    pub chat_activity: aiden_chat_orchestration::chat_activity::ChatActivityRegistry,
    /// The "Attach to workspace" / "Move to workspace" dialog.
    pub attach_workspace: crate::attach_workspace::AttachWorkspaceState,
    /// Quick View docked panel state (v0.2).
    pub quick_view: crate::quick_view::QuickViewState,
    /// Workspace terminal drawer state and active PTY panes (v0.2).
    pub terminal: crate::terminal::TerminalState,
    /// The session's stored-image Copy/Save actions, made on first use.
    pub image_actions: std::cell::OnceCell<crate::image_actions::ImageActions>,
    /// Keep-going goals, `/until` checks, PR follow-through, and pending questions (v0.2).
    pub goals: crate::turns::goals::GoalsState,
    /// NOTE G-hooksgoals: Owner-approved shell hooks service (`<userData>/hooks`).
    pub hooks: aiden_hooks::HookService,
    /// Tests only: suppress graceful shutdown hooks on drop to simulate a crash (`SIGKILL`).
    pub suppress_graceful_shutdown: Arc<std::sync::atomic::AtomicBool>,
    /// Post-exit update handoff slot executed in `main.rs` after `ProfileLease` is released.
    pub(crate) post_exit_update: crate::hosts::settings::desktop_updater::PostExitUpdateSlot,
    /// Set when an accepted "Update and restart" is quitting the app so quit prompts do not stall it.
    pub(crate) update_quit_requested: bool,
    /// Top-bar Environment work surface, Quick View, branch picker, and workspace settings state.
    pub environment_ui: crate::environment_ui::EnvironmentUi,
    /// Environment Browser UI state, shared strip state, and launcher URL input.
    pub browser: crate::browser::DesktopBrowser,
    /// NOTE O-browser7b: live inline HTML visual guests (preview store + offline engine tabs).
    pub html_guests: crate::html_guests::HtmlGuests,
    /// NOTE Gate-rest: the window's one notice delivery (`notice-delivery.ts`).
    pub notice_delivery: crate::notice_delivery::DesktopNotices,
    /// NOTE Gate-rest2: the open chat's follow-through and its composer chips.
    pub follow_through_chips: crate::follow_through_chips::DesktopFollowThroughChips,
    /// NOTE O-browser9: open browser Picture in Picture windows (`crate::browser_pip`).
    pub browser_pips: crate::browser_pip::BrowserPips,
    /// `workspaceApplicationService` and the gates its chats share.
    pub workspace_changes: Arc<crate::workspace_host::DesktopWorkspaces>,
    /// Open chat PR chip/popover and Scheduled tasks check-backs toggle state.
    pub github_pr: crate::github_pr::GitHubPrUiState,
    /// Open chat Started chats chip/popover state (`crate::child_chats`).
    pub child_chats: crate::child_chats::ChildChatsUiState,
    /// Subagents UI state (`crate::subagents_ui`): Environment panel, helper chat, composer pill.
    pub subagents_ui: crate::subagents_ui::SubagentsUi,
    /// NOTE G-sched: Settings → Storage, Scheduled tasks, and Apps using Aiden state.
    pub(crate) scheduled: crate::hosts::scheduled::DesktopScheduledState,
    /// NOTE V7-10: the Profile page (`crate::profile_page`).
    pub profile_page: aiden_feature_settings::profile::ProfilePageState,
    /// NOTE D-remote-d: keep-awake while Aiden works (TS `startKeepAwake`).
    pub keep_awake: crate::keep_awake::DesktopKeepAwake,
    /// NOTE R-sched-C: Settings → Storage (scan, review, cleanup) over `aiden-storage-usage`.
    pub(crate) storage: crate::hosts::storage::DesktopStorage,
    /// The Images studio and image generation.
    pub create_images: crate::create_images::DesktopImages,
    /// Environment → Review: the reviewed change list, diffs, compare, and the commit/push dialogs.
    pub git: crate::git_review_ui::GitPanel,
    /// In-chat inert settings cards (`aiden_show_controls`) and confirmation dialog state.
    pub app_controls: crate::app_controls::AppControlsUi,
    /// The open chat's read marker writer (`useMarkChatRead` → `chats:markRead`).
    pub read_marks: crate::read_marks::ReadMarks,
    /// `ambientProfiles`: the composer meter's per-chat ambient options (`RecentChatCache`, 16).
    pub ambient_profiles: crate::chat_application::AmbientProfiles,
    /// What returning to a chat whose prompt cache lapsed does (`useExpiredCacheReturn`).
    pub expired_cache: crate::prompt_cache::ExpiredCacheUi,
    /// The renderer-diagnostics limiter and the UI error boundary's fault.
    pub ui_diagnostics: crate::diagnostics::UiDiagnostics,
    /// Settings → Approvals rules page state backed by `approval-rules.json`.
    pub approval_rules: crate::hosts::approval_rules::ApprovalRulesState,
    /// The renderer document the window's chat mutations are admitted under
    /// (`rendererDocumentOwner`; invalidated on window reload, never in this single-window app).
    pub renderer_owner: Arc<aiden_chat_orchestration::renderer_mutations::RendererDocumentOwner>,
    /// Paired computers (peers) registry, supervisor manager, discovery, and UI state (G-peers).
    pub peers: crate::peers::DesktopPeersHost,
    /// NOTE G-agent: Environment panel Artifacts tab UI state and controller.
    pub artifacts_ui: aiden_feature_transcript::artifacts_panel::ArtifactsPanelUi,
    pub artifacts_tab: aiden_feature_transcript::artifacts_panel::ArtifactsTabController,
    pub artifacts_workspace_cache: Option<aiden_feature_transcript::artifacts_panel::ArtifactsWorkspace>,
    /// NOTE H2H-desktop-bots-mount: Bots sidebar, create flow, delete dialog, chat pane, and bubbles UI state.
    pub bots_ui: crate::bots::ui::BotsUiState,
    /// Live per-window Design Mode pane (`DesktopDesignPane`, `v0.6`).
    pub design_pane: crate::design::DesktopDesignPane,
    /// Design mode's split, sidebar, banner and widening rules for the main window.
    pub design_layout: crate::design::layout::DesignLayoutHost,
}

fn str_of<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn num_of(o: &Object, key: &str) -> f64 {
    o.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

impl Services {
    fn new(paths: &AppPaths, env: &LaunchEnv) -> Self {
        let roots = ConfigRoots {
            portable: paths.config_dir.clone(),
            user_data: paths.user_data.clone(),
            home: paths.home.clone(),
        };
        let hooks = StoreHooks { clock: Some(env.clock.clone()), ids: Some(env.ids.clone()), ..StoreHooks::default() };
        let stores = Arc::new(PortableConfigStores::new(roots, hooks));
        // `ensureMigrated` before anything reads or writes (main.ts): a fresh or already-split
        // profile becomes writable; anything else stays read-only for the Electron app to migrate.
        // The full `ensureSeeded` (provider identity, cache and key re-homing, the default
        // workspace and the seeded marker) runs below once the key store exists.
        let _ = stores.ensure_migrated();
        // `ensureUserDataDir("chats")` (main/services/chat-store.ts): the store's directory exists
        // before anything lists it, so a fresh profile lists no chats instead of failing.
        let chats_dir = paths.user_data.join("chats");
        drop(std::fs::create_dir_all(&chats_dir));
        let chats = Arc::new(ChatStore::new(
            chats_dir,
            ChatStoreOptions {
                clock: Some(env.clock.clone()),
                ids: Some(env.ids.clone()),
                // Unused picture files are removed a couple of minutes after a chat is deleted
                // or cleared, and once after startup (main/services/chat-store.ts).
                image_sweep_delay_ms: Some(aiden_chats::sweeper::APP_IMAGE_SWEEP_DELAY_MS),
                ..ChatStoreOptions::default()
            },
        ));
        let settings =
            SettingsService::new(stores.clone(), env.platform, Arc::new(crate::computer_use::DesktopSettingsEffects));
        let limits = Limits::open(&paths.user_data, stores.clone(), env.clock.clone(), env.ids.clone());
        let onboarding = OnboardingService::new(stores.clone());
        let profile = ProfileService::new(stores.clone());
        // Remove picture files left behind by chats deleted while Aiden was closed.
        chats.schedule_image_sweep();
        let rules = Arc::new(open_rule_book(paths.user_data.clone(), env.clock.clone(), env.ids.clone()));
        let wake = WakeSlot::default();
        let (ui, events) = UiSender::channel(wake.clone());
        let title_ui = ui.clone();
        let title_subscription = chats.on_title_changed(move |chat_id| {
            title_ui.send(UiEvent::App(AppEvent::ChatTitleChanged { chat_id: chat_id.to_owned() }));
        });
        let discovery = Arc::new(ModelDiscovery::new(
            Arc::new(crate::generation::RedirectFetch {
                inner: aiden_providers::http::UreqFetch,
                redirect: env.redirect.clone(),
            }),
            env.clock.clone(),
        ));
        let provider_book = ProviderBook::default();
        limits.set_providers(provider_book.clone());
        let mut provider_services = crate::providers::services::ProviderServices::new(
            paths,
            env,
            stores.clone(),
            provider_book.clone(),
            ui.clone(),
        );
        // `createConfigStore(...).ensureSeeded()` over the real key store: a deferred migration
        // leaves the profile read-only, and a keychain failure defers only key migration.
        let config = Arc::new(
            aiden_settings_service::ConfigStore::new_shared(stores.clone(), provider_services.key_store.clone())
                .with_deferred_error_reporter(Arc::new(|area: &str, error: &str| eprintln!("{area}: {error}"))),
        );
        config.ensure_seeded();
        let effects = Arc::new(EffectStore::open(&paths.user_data, env.clock.clone()));
        if let Err(err) = effects.initialize() {
            eprintln!("aiden: runtime effect store initialization failed: {err}");
        }
        let memory = Arc::new(
            aiden_memory::MemoryStore::new(paths.config_dir.join("memory"), env.clock.clone())
                .with_busy_timeout_ms(aiden_memory::MAIN_MEMORY_BUSY_TIMEOUT_MS)
                .with_imports(vec![aiden_memory::MemoryImportSource {
                    file: paths.user_data.join("memory").join(aiden_memory::MEMORY_DATABASE_FILENAME),
                    scope_ids: std::collections::BTreeMap::new(),
                }])
                .with_scope_aliases(memory_scope_aliases(stores.local.load().ok().as_ref())),
        );
        let folder_memory_moves = aiden_memory::FolderMemoryMoves::new(aiden_memory::FileFolderMemoryMovesDeps::new(
            &paths.user_data,
            memory.clone(),
            {
                let stores = stores.clone();
                move |workspace_id: &str| {
                    stores.local.load().ok().and_then(|doc| {
                        doc.get("workspaces")?.as_array()?.iter().find_map(|ws| {
                            if ws.get("id").and_then(Value::as_str) != Some(workspace_id)
                                || ws.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false)
                            {
                                return None;
                            }
                            ws.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from)
                        })
                    })
                }
            },
            |message, error| eprintln!("aiden memory: {message}: {error}"),
        ));
        folder_memory_moves.settle();
        let memory_facts: Arc<dyn MemoryFactsPort> = Arc::new(DesktopMemoryFacts::new(memory.clone()));
        // `resolveRuntimeProfile` decides the log name and the production field projection
        // (`main/bootstrap.ts`); production can be narrowed to fatal-only tombstones.
        let diagnostics_profile = if aiden_profile::is_development_runtime(&env.env_snapshot, !cfg!(debug_assertions)) {
            aiden_analytics::diagnostic_journal::JournalProfile::Development
        } else {
            aiden_analytics::diagnostic_journal::JournalProfile::Production
        };
        let diagnostics_write_mode = if diagnostics_profile
            == aiden_analytics::diagnostic_journal::JournalProfile::Production
            && env.env_snapshot.get("AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS") == Some("1")
        {
            aiden_analytics::diagnostic_journal::WriteMode::FatalOnly
        } else {
            aiden_analytics::diagnostic_journal::WriteMode::All
        };
        let log_name = if diagnostics_profile == aiden_analytics::diagnostic_journal::JournalProfile::Production {
            "aiden.log"
        } else {
            "aiden-dev.log"
        };
        let diagnostics = Arc::new(aiden_analytics::diagnostic_journal::Journal::open(
            aiden_analytics::diagnostic_journal::JournalOptions::new(
                paths.user_data.join("logs").join(log_name),
                diagnostics_profile,
                env.clock.clone(),
            )
            .ids(env.ids.clone())
            .write_mode(diagnostics_write_mode),
        ));
        // `initDiagnosticHealth(...)`: 90 days of closed-outcome counters beside the journal, fed
        // by every event the journal admits and off entirely when production diagnostics are
        // disabled.
        let health_disabled = diagnostics_profile == aiden_analytics::diagnostic_journal::JournalProfile::Production
            && env.env_snapshot.get("AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS") == Some("1");
        let health_options = aiden_analytics::diagnostic_health::HealthOptions::new(
            paths.user_data.join("logs").join("diagnostic-health.json"),
            env.clock.clone(),
        );
        let diagnostic_health =
            Arc::new(aiden_analytics::diagnostic_health::DiagnosticHealth::open(if health_disabled {
                health_options.disabled()
            } else {
                health_options
            }));
        // `recordDiagnosticHealth` runs in the journal's write path (only admitted events count);
        // the journal's one observer stays free for analytics, as in TS.
        diagnostics.record_health(Some((*diagnostic_health).clone()));
        // `analyticsService()` + `installAnalyticsCrashCapture()`: the real service over
        // settings.json, the build's transport and the journal's crash tap.
        let analytics = crate::analytics_wiring::desktop_analytics(
            env,
            &stores,
            &paths.user_data,
            &paths.user_data.join("logs").join(log_name),
        );
        provider_services.consent.analytics = Some(Arc::clone(&analytics));
        crate::analytics_wiring::install_crash_capture(&analytics, &diagnostics);
        // `installAnalyticsReporter()`: shared services report registry events to this service.
        crate::analytics_wiring::install_reporter(&analytics);
        // `writeRemoteLog`: desktop-hosted Remote requests feed the same health and journal.
        let remote_diagnostics = crate::remote_access::RemoteDiagnostics {
            journal: Arc::clone(&diagnostics),
            health: Arc::clone(&diagnostic_health),
            production: diagnostics_profile == aiden_analytics::diagnostic_journal::JournalProfile::Production,
        };
        // References in diagnostics are salted per install, beside this journal, and forgotten
        // when the person deletes diagnostic data.
        aiden_analytics::diagnostic_ref_salt::bind_diagnostic_ref_salt_journal(diagnostics.path().as_deref());
        // `pruneExpiredDiagnosticCrashDumps(runtimeProfile.crashDumpsPath)` at launch.
        drop(aiden_analytics::diagnostic_support::prune_expired_diagnostic_crash_dumps(
            &paths.user_data.join("Crashpad"),
        ));
        let skills = crate::turns::skills::host_skills_from_stores(&config, &stores, env);
        let sessions = Arc::new(
            Sessions::persistent(&paths.user_data, env.clock.clone(), env.ids.clone())
                .with_skill_projection(stores.clone())
                .with_fork_summaries(chats.clone()),
        );
        let prompt_caches =
            Arc::new(crate::prompt_cache::DesktopPromptCaches::new(config.clone(), chats.clone(), ui.clone()));
        let chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>> = Arc::default();
        // `interruptedWaits` (`interrupted-waits-main.ts`): one store for the extensions that save
        // a reply's cards, the turns that clear them and the Resume/Inbox readers.
        let interrupted_waits: Arc<InterruptedWaits> = Arc::new(InterruptedWaits::new(
            aiden_chat_orchestration::interrupted_wait::InterruptedWaitFile::at(paths.user_data.clone()),
            {
                let clock = env.clock.clone();
                Box::new(move || clock.now_ms() as f64) as Box<dyn Fn() -> f64 + Send + Sync>
            },
        ));
        // `hostRunRegistry`: every run this host starts, for the Inbox, dock badge and Remote.
        let host_runs: Arc<aiden_chat_orchestration::host_runs::HostRunRegistry> =
            Arc::new(aiden_chat_orchestration::host_runs::HostRunRegistry::new({
                let clock = env.clock.clone();
                Arc::new(move || clock.now_ms() as f64)
            }));
        // `hostRunRegistry`'s Remote journal (`HostRunService`): the same lifecycle, written by one
        // recorder so a phone-origin run on this desktop host appears in both registries.
        let run_journal: Arc<aiden_remote_host::host_runs::HostRunRegistry> = Arc::new(
            aiden_remote_host::host_runs::HostRunRegistry::new(aiden_remote_host::host_runs::HostRunOptions::new({
                let clock = env.clock.clone();
                Arc::new(move || clock.now_ms() as f64)
            })),
        );
        let run_records =
            aiden_remote_server::run_records::RunRecorders::new(Arc::clone(&host_runs), Arc::clone(&run_journal));
        let progress_events = Arc::new(aiden_remote_host::progress_events::ChatProgressEvents::new());
        let display_image_artifacts = {
            let store = Arc::new(aiden_chats::display_image_store::DisplayImageArtifactStore::at(&paths.user_data));
            if let Err(error) = store.initialize() {
                eprintln!("aiden: display-image artifact store init failed: {error}");
            }
            store
        };
        // NOTE R-browser: browser preferences persist in `<userData>/browser/state.json` (service.ts).
        let browser = Arc::new(aiden_browser::engine::BrowserService::with_storage(
            // NOTE O-browser3: the engine's CEF profile lives in `<userData>/browser/engine-profile`.
            Arc::new({
                // The app's own engine keeps its cookies under the Keychain's Safe Storage key
                // (Electron's session); engines tests start use the mock key.
                let engine = aiden_browser::engine::SidecarBrowserEngine::discover(None)
                    .with_profile_dir(paths.user_data.join("browser").join("engine-profile"))
                    .with_os_keychain();
                // The e2e harness turns discovery off: tests inject a real engine explicitly.
                if env.env_snapshot.get("AIDEN_BROWSER_ENGINE_DISCOVERY") == Some("off") {
                    engine.without_binary()
                } else {
                    engine
                }
            }),
            paths.user_data.join("browser").join("state.json"),
        ));
        let browser_files =
            aiden_browser::files::BrowserFileService::new(aiden_browser::files::BrowserFileServiceOptions {
                get_workspace: {
                    let stores = Arc::clone(&stores);
                    Arc::new(move |ws_id: &str| {
                        let local = stores.local.load().ok()?;
                        let ws = local
                            .get("workspaces")?
                            .as_array()?
                            .iter()
                            .find(|w| w.get("id").and_then(aiden_json::Value::as_str) == Some(ws_id))?;
                        let folder_path = ws
                            .get("folderPath")
                            .and_then(aiden_json::Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(PathBuf::from);
                        let permission =
                            ws.get("permission").and_then(aiden_json::Value::as_str).unwrap_or("ask").to_owned();
                        Some(aiden_browser::files::BrowserFileWorkspace {
                            id: ws_id.to_owned(),
                            folder_path,
                            permission,
                        })
                    })
                },
                before_read: None,
                before_discovery_read: None,
                on_lifecycle: None,
            });
        // NOTE O-browser6b: preview leases follow the tabs that show them (TS service.ts).
        browser.attach_files(Arc::clone(&browser_files));
        let extensions =
            crate::turns::extensions::DesktopExtensions::new(crate::turns::extensions::DesktopExtensionsDeps {
                ui: ui.clone(),
                stores: Arc::clone(&stores),
                chats: Arc::clone(&chats),
                workspaces: Arc::clone(&chat_workspaces),
                providers: provider_book.clone(),
                pi_runtime: None,
                display_image_artifacts: Arc::clone(&display_image_artifacts),
                usage: Arc::clone(&limits.usage),
                user_data: paths.user_data.clone(),
                config_dir: paths.config_dir.clone(),
                clock: env.clock.clone(),
                sessions: Some(Arc::clone(&sessions)),
                interrupted_waits: Arc::clone(&interrupted_waits),
                host_runs: Arc::clone(&host_runs),
                run_records: run_records.clone(),
                progress_events: Arc::clone(&progress_events),
                browser: Arc::clone(&browser),
            });
        let todo_snapshots: TodoSnapshots = {
            let extensions = Arc::clone(&extensions);
            Arc::new(move |chat_id: &str| extensions.progress_todo_snapshot(chat_id))
        };
        let btw =
            crate::turns::btw::DesktopBtwService::new(Arc::clone(&chats), provider_book.clone(), None, ui.clone());
        let mcp = {
            let mcp_stores = Arc::clone(&stores);
            Arc::new(aiden_chat_orchestration::mcp::McpManager::new(
                Arc::new(move || {
                    mcp_stores
                        .portable
                        .load()
                        .map(|doc| aiden_chat_orchestration::mcp::load_mcp_servers_from_value(&doc))
                        .unwrap_or_default()
                }),
                paths.user_data.join("mcp-stdio-approvals.json"),
                env.env_snapshot.clone(),
                env.clock.clone(),
            ))
        };
        // `emitNotification("mcp:statusChanged")`: every pushed live status reaches Settings →
        // Connectors (a background connect after a save lands without another interaction). The
        // listener lives as long as the registry; the handle has nothing to release.
        let status_ui = ui.clone();
        drop(mcp.status_registry().subscribe(move |status| {
            status_ui.send(UiEvent::App(AppEvent::McpStatusChanged { status: status.clone() }));
        }));
        if let Err(error) = crate::providers::reconcile_pending_credential_rotation(&provider_services) {
            eprintln!("aiden: a provider credential rotation is still pending: {error}");
        }
        let credential_snapshot = crate::credential_snapshot::install(
            Arc::clone(&provider_services.credential_snapshot),
            Arc::clone(&stores),
            Arc::clone(&config),
            Arc::clone(&provider_services.key_store),
            Arc::clone(&mcp),
        );
        let acp_approvals = Arc::new(crate::turns::acp::DesktopAcpApprovals::default());
        let subagents_core = Arc::new(crate::subagents_core::DesktopSubagentCore::open(
            &paths.user_data,
            &env.env_snapshot,
            env.clock.clone(),
        ));
        let subagent_tools = Arc::new(crate::subagent_tools::DesktopSubagentTools::open(
            &paths.user_data,
            &env.env_snapshot,
            Arc::clone(&stores),
            env.clock.clone(),
            ui.clone(),
            env.ids.clone(),
            Arc::clone(&acp_approvals),
            subagents_core.run_store.as_ref().and_then(|d| d.v2_store()).cloned(),
        ));
        subagent_tools.set_home_dir(paths.home.clone());
        // NOTE O-subcore8: the subagent worktree manager shares the app's Git service (`git` below).
        let shared_git = Arc::new(crate::workspace_folder::git_service_from_env(env));
        subagent_tools.install_worktree_manager(Arc::clone(&shared_git));
        let bot_computers = Arc::new(crate::bot_computers::DesktopBotComputers::new(
            paths.user_data.join("bot-computers"),
            env.platform == aiden_core::Platform::MacOs,
        ));
        let sched_clock = env.clock.clone();
        let schedule_store = Arc::new(aiden_schedule::store::ScheduleStore::open_with_now(
            &paths.user_data,
            Arc::new(move || sched_clock.now_ms()),
        ));
        let bots = crate::bots::DesktopBots::new(
            &paths.user_data,
            &paths.config_dir,
            env.platform,
            Arc::clone(&stores),
            Arc::clone(&provider_services.key_store),
            provider_services.pi_credentials.clone(),
            Arc::clone(&chats),
            provider_book.clone(),
            Arc::new(Mutex::new(None)),
            Arc::clone(&browser),
            Arc::clone(&subagents_core.runtime_registry),
            Arc::clone(&rules),
            Arc::clone(&bot_computers),
            Arc::clone(&schedule_store),
            env.clock.clone(),
            &env.env_snapshot,
            ui.clone(),
        );
        bots.set_opener(Arc::clone(&env.opener));
        bots.runtime.set_mcp_manager(Arc::clone(&mcp));
        let design_mode_enabled = env.env_snapshot.get("AIDEN_DESIGN_MODE").map(str::trim) != Some("0");
        let design_live_enabled = design_mode_enabled
            && env.env_snapshot.get("AIDEN_DESIGN_LIVE").map(str::trim) != Some("0")
            && env.env_snapshot.get("AIDEN_E2E_DESIGN_LIVE_OFF_ALL").map(str::trim) != Some("1");
        let create_images_enabled =
            env.env_snapshot.get("AIDEN_EXPERIMENTAL_CREATE_IMAGES").map(str::trim) == Some("1");
        let (design, design_runtime_owner) = crate::design::DesktopDesignRuntime::new_for_desktop_with_env(
            &paths.user_data,
            &paths.home,
            &env.env_snapshot,
        );
        design.set_design_mode_enabled(design_mode_enabled);
        design.set_design_live_enabled(design_live_enabled);
        design.set_create_images_enabled(create_images_enabled);
        design.bind_desktop_stores(Arc::clone(&chats), Arc::clone(&stores));
        // A canvas page made for a chat follows the chat's title (`design-canvas/main.ts`).
        let title_follow = Arc::downgrade(&design.title_follow);
        let title_runtime = design.rt_handle.clone();
        let design_title_subscription = chats.on_title_changed(move |chat_id| {
            if let (Some(follow), Some(runtime)) = (title_follow.upgrade(), &title_runtime) {
                let chat_id = chat_id.to_owned();
                runtime.spawn(async move { follow.follow(&chat_id).await });
            }
        });
        design.bind_browser(Arc::clone(&browser));
        design.bind_generative_ui_artifacts(Arc::clone(extensions.generative_ui_artifacts()));
        // Preload persisted workspaces (with real permissions) into the design directory before
        // startup recovery runs.
        if let Ok(doc) = stores.local.load()
            && let Some(list) = doc.get("workspaces").and_then(Value::as_array)
        {
            for entry in list.iter().filter_map(Value::as_object) {
                let Some(id) = entry.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let folder_path =
                    entry.get("folderPath").and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
                let no_workspace = entry.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false);
                let permission =
                    crate::design::design_workspace_permission(entry.get("permission").and_then(Value::as_str));
                design.register_workspace(crate::design::DesignWorkspaceRecord {
                    id: id.to_owned(),
                    folder_path,
                    permission,
                    no_workspace,
                });
            }
        }
        let _ = design.startup_recovery(&[]);
        Self {
            stores: Arc::clone(&stores),
            config,
            settings,
            onboarding,
            profile,
            chats: Arc::clone(&chats),
            browser,
            browser_files,
            _title_subscription: title_subscription,
            _design_title_subscription: design_title_subscription,
            rules,
            providers: provider_book,
            provider_services,
            discovery,
            sessions,
            prompt_caches,
            effects,
            memory,
            folder_memory_moves,
            memory_facts,
            stable_heads: Arc::new(Mutex::new(StableHeadRegistry::new())),
            deleting_chats: Arc::default(),
            deleted_chats: Arc::default(),
            tool_folders: Arc::default(),
            chat_workspaces: Arc::clone(&chat_workspaces),
            wake,
            ui: ui.clone(),
            events,
            admission: ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()),
            background: None,
            pi_runtime: None,
            fork_summaries: Arc::default(),
            interrupted_waits,
            host_runs,
            run_records,
            progress_events,
            todo_snapshots,
            owed_runs: aiden_chat_orchestration::owed_turn_approvals::OwedTurnRuns::new(),
            detached_prompts: Arc::default(),
            titles: Arc::default(),
            limits,
            web_tools: Arc::default(),
            diagnostics,
            analytics,
            updater: crate::hosts::settings::desktop_updater::build_desktop_updater(paths, env, ui.clone()),
            diagnostic_health,
            tool_outputs: Arc::new(aiden_tools::tool_output_store::ToolOutputStore::new(
                {
                    let root = paths.user_data.clone();
                    Arc::new(move || root.clone())
                },
                {
                    let clock = env.clock.clone();
                    Arc::new(move || clock.now_ms())
                },
                None,
                // `randomUUID()`: handles must be UUID v4 whatever id source the app runs with.
                Arc::new(aiden_core::RandomIds),
            )),
            display_image_artifacts,
            remote: Arc::new(crate::remote_access::DesktopRemoteHost::new(crate::remote_access::DesktopRemoteConfig {
                user_data: paths.user_data.clone(),
                app_version: env.version.clone(),
                platform: env.platform,
                clock: env.clock.clone(),
                profile: if aiden_profile::is_development_runtime(&env.env_snapshot, !cfg!(debug_assertions)) {
                    aiden_profile::RuntimeProfileId::Development
                } else {
                    aiden_profile::RuntimeProfileId::Production
                },
                loopback_only: env.env_snapshot.get("AIDEN_REMOTE_LOOPBACK_ONLY") == Some("1"),
                diagnostics: Some(remote_diagnostics),
            })),
            skills,
            mcp,
            credential_snapshot,
            extensions,
            btw,
            git: shared_git,
            github: crate::github_pr::DesktopGitHubState::open(
                paths.user_data.clone(),
                env.clock.clone(),
                chat_workspaces,
            ),
            child_chats: crate::child_chats::DesktopChildChats::open(
                &paths.user_data,
                Arc::clone(&stores),
                Arc::clone(&chats),
                env.clock.clone(),
                env.ids.clone(),
                Arc::new(crate::workspace_folder::git_service_from_env(env)),
                ui.clone(),
            ),
            background_jobs: Arc::new(
                aiden_chat_orchestration::background_jobs::BackgroundJobs::new(paths.user_data.clone())
                    .with_clock(env.clock.clone())
                    .with_on_ended(crate::follow_through::on_job_ended(ui.clone(), env.clock.clone()))
                    .with_log(Arc::new(|message, error| eprintln!("aiden background jobs: {message} {error}"))),
            ),
            subagents: Arc::new(
                crate::subagents_ui::DesktopSubagentRuntime::new(
                    ui.clone(),
                    Arc::clone(&chats),
                    env.ids.clone(),
                    Arc::clone(&subagent_tools),
                )
                .with_runtime_registry(Arc::clone(&subagents_core.runtime_registry))
                .with_escalation_registry(Arc::clone(&subagents_core.escalations)),
            ),
            subagents_core,
            subagent_tools,
            computer_use: Arc::new(
                crate::computer_use::DesktopComputerUse::new(
                    env.platform,
                    paths.user_data.clone(),
                    Arc::clone(&stores),
                    Arc::clone(&chats),
                    env.clock.clone(),
                    ui.clone(),
                )
                .with_base_env(&env.env_snapshot),
            ),
            foundation_models: Arc::new(crate::foundation_models::DesktopFoundationModels::for_launch(env)),
            bot_computers,
            bots,
            schedule_store,
            artifacts: Arc::new(crate::artifacts_ui::DesktopArtifacts::new(
                paths.user_data.clone(),
                Arc::clone(&stores),
                Arc::clone(&chats),
                &env.env_snapshot,
                env.clock.clone(),
                ui.clone(),
            )),
            acp_approvals,
            design,
            design_runtime_owner,
        }
    }
}

impl App {
    /// Open a Bot conversation (`/bots/<bot_id>`), pausing any active keep-going goal on the
    /// currently open chat before switching.
    pub fn open_bot_route(&mut self, bot_id: &str) {
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            self.pause_goal(&chat_id);
        }
        let bot = self.services.bots.get_bot(bot_id).ok().flatten();
        self.bots_ui.open_bot(bot.as_ref(), bot_id);
        self.services.bots.watch_bot(bot_id);
        self.navigate(Route::NotFound { pathname: format!("/bots/{bot_id}") });
    }

    /// Replace the current route (e.g. `/bots` index redirect) with `/bots/<bot_id>` without
    /// pushing a duplicate history entry.
    pub fn replace_bot_route(&mut self, bot_id: &str) {
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            self.pause_goal(&chat_id);
        }
        let bot = self.services.bots.get_bot(bot_id).ok().flatten();
        self.bots_ui.open_bot(bot.as_ref(), bot_id);
        self.services.bots.watch_bot(bot_id);
        self.replace_route(Route::NotFound { pathname: format!("/bots/{bot_id}") });
    }
    /// Opens the profile at `paths` with the launch environment `env`. Nothing runs in the
    /// background until [`App::start`].
    pub fn new(paths: AppPaths, env: LaunchEnv) -> Self {
        crate::step_recaps::install();
        let services = Services::new(&paths, &env);
        services.bots.runtime.attach_child_chats(&services.child_chats);
        // NOTE Fix-H1-live: the phone relay reads saved settings and the Google credential.
        {
            let stores = Arc::clone(&services.stores);
            let settings_reader: Arc<
                dyn Fn() -> aiden_live::live_session_bus::BoxFuture<Option<Object>> + Send + Sync,
            > = Arc::new(move || {
                let stores = Arc::clone(&stores);
                Box::pin(async move {
                    stores
                        .settings
                        .load()
                        .ok()
                        .and_then(|document| document.get("settings").and_then(Value::as_object).cloned())
                })
            });
            let credentials = services.provider_services.pi_credentials.clone();
            let credential_reader: Arc<
                dyn Fn() -> aiden_live::live_session_bus::BoxFuture<
                        aiden_live::remote_live_voice_desktop::SavedGoogleCredential,
                    > + Send
                    + Sync,
            > = Arc::new(move || {
                let credentials = credentials.clone();
                Box::pin(async move {
                    match credentials.read("google", None) {
                        Ok(None) => Ok(None),
                        Ok(Some(credential)) => {
                            let kind = credential.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let key = credential.get("key").and_then(Value::as_str).map(str::to_owned);
                            Ok(Some((kind, key)))
                        }
                        Err(error) => Err(error.to_string()),
                    }
                })
            });
            let environment: HashMap<String, String> =
                env.env_snapshot.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
            services.remote.configure_live_voice(environment, settings_reader, credential_reader);
        }
        // NOTE Gate-sub-b: background helper notifications reach the system outside tests.
        if env.redirect.is_none() {
            services.subagents.notifications.enable_system_notifications();
        }
        // Turn connections resolve sealed connector values from the same secure store Settings
        // writes them to; discovery failures reach the diagnostics journal (`mcpDiagnostics`).
        services.mcp.set_secret_store(Arc::new(crate::hosts::mcp_controls::ProviderKeyStoreMcpSecrets(Arc::clone(
            &services.provider_services.key_store,
        ))));
        // Browser sign-in for remote connectors (`mcp-oauth.ts`): sessions encrypted with the same
        // secureStorage as provider keys; the system browser opens only from Settings → Authorize.
        {
            let secure = crate::providers::services::secure_storage(
                &crate::providers::services::safe_storage_app_name(&paths.user_data),
                env.platform,
                &crate::providers::launch_snapshot(&env),
            );
            let opener = Arc::clone(&env.opener);
            services.mcp.install_oauth(
                Arc::new(aiden_mcp_oauth::store::EncryptedSessionStore::new(
                    paths.user_data.join("mcp-oauth.json"),
                    Arc::new(secure),
                )),
                Arc::new(move |url: &str| opener.open(aiden_core::OpenRequest::Url(url.to_owned()))),
                env.version.clone(),
            );
        }
        // NOTE Fix-sub: child agents' MCP connections resolve credentials from the same stores
        // (TS `resolveProductionSubagentMcpCredentialBoundary` / `resolveAuth`).
        services.subagent_tools.set_mcp_credentials(crate::subagent_mcp_boundary::ChildMcpCredentials {
            secrets: Some(Arc::new(crate::hosts::mcp_controls::ProviderKeyStoreMcpSecrets(Arc::clone(
                &services.provider_services.key_store,
            )))),
            oauth: services.mcp.oauth(),
        });
        // Provider-key sharing (`mcp-provider-auth.ts`): a connector reusing a built-in provider's
        // saved API key needs an opt-in and a per-connection grant in the same encrypted store.
        crate::hosts::mcp_controls::install_provider_auth(&services.provider_services, &services.mcp);
        // Web Search's existing-provider auth (`web-search-auth-reuse-main.ts`) and the provider-zoo
        // rollout pinned from the launch environment (`AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED`).
        services.web_tools.install_web_search(
            std::sync::Arc::new(crate::hosts::web_search_existing_auth::existing_auth_service(
                &paths.user_data,
                services.provider_services.pi_credentials.clone(),
                services.provider_services.pi_models.clone(),
                env.clock.clone(),
            )),
            aiden_web::search::rollout::WebSearchRolloutPolicy::new(
                aiden_web::search::rollout::web_search_provider_zoo_enabled(&|key| {
                    env.env_snapshot.get(key).map(str::to_owned)
                }),
            ),
        );
        // The durable credential-cleanup journal (`mcp-credential-cleanup.ts`): a save or removal
        // writes its intent before publishing the config; anything left after a crash is retried.
        services.mcp.install_cleanup_journal(std::sync::Arc::new(
            aiden_mcp_oauth::journal::McpCredentialCleanupJournal::new(&paths.user_data),
        ));
        {
            // Reconciliation decides from authoritative disk bytes; a corrupt or unsafe config
            // leaves the journal pending instead of reading every server as removed.
            let config = Arc::clone(&services.config);
            services.mcp.install_config_safety(Arc::new(move || {
                config.portable_config_safe_for_credential_reconciliation(true).unwrap_or(false)
            }));
        }
        {
            let journal = Arc::clone(&services.diagnostics);
            services.mcp.set_diagnostics_writer(Arc::new(move |event| {
                journal.write_event(event.clone());
            }));
        }
        let host = match env.platform {
            Platform::MacOs => Host::MacOs,
            _ => Host::Linux,
        };
        let appearance = AppearanceConfig::default();
        let applied =
            aiden_theme::apply(&appearance, SystemAppearance { dark: env.dark, ..SystemAppearance::default() });
        let mut shell = ShellUi::new(host, env.viewport, false, 272.0);
        shell.dark = env.dark;
        let saved_ui_state = crate::ui_state::load_from(&paths.user_data);
        crate::ui_state::restore_sidebar(&mut shell, &saved_ui_state);
        let environment_ui = crate::environment_ui::EnvironmentUi::restore(&saved_ui_state);
        shell.docked_right_panel = environment_ui.is_docked(env.viewport.0);
        let external_editors = ExternalEditorsState {
            preferred_id: saved_ui_state.get(PREFERRED_EDITOR_STORAGE_KEY).and_then(Value::as_str).map(str::to_owned),
            ..ExternalEditorsState::default()
        };
        let quick_view = crate::quick_view::QuickViewState::load_from(&saved_ui_state);
        let draft_id = env.ids.uuid();
        let shell_cores = crate::shell_wiring::ShellCores::new(&env, services.wake.clone());
        let window_state = crate::window_state::WindowState::load(&paths.user_data, env.viewport);
        // The Settings route reuses the chat sidebar's width and collapsed flag so the chrome
        // does not jump (REVIEW-W1-16).
        let settings_ui = SettingsUi::with_sidebar(
            SettingsSection::Providers,
            env.viewport.0,
            shell.split.state().collapsed,
            shell.split.width(),
        );
        // The v0.1 command table plus the Agent Slider's two step commands (REVIEW-W1-13).
        let mut kernel = crate::commands::kernel();
        crate::providers::register_slider_commands(&mut kernel);
        let create_images_cap = services.design.create_images_enabled();
        services.design.set_window_viewport(env.viewport.0.max(0.0) as u32, env.viewport.1.max(0.0) as u32);
        // NOTE S-final2: the keep-going loop restores here (`startGoalLoop`).
        let goals = crate::turns::goals::GoalsState::open(&paths.user_data, &services, &env);
        let approval_rules =
            crate::hosts::approval_rules::ApprovalRulesState::open(paths.user_data.clone(), env.clock.clone());
        let workspace_changes = Arc::new(crate::workspace_host::DesktopWorkspaces::new(
            crate::workspace_host::WorkspaceProfile {
                stores: Arc::clone(&services.stores),
                chats: Arc::clone(&services.chats),
                ids: Arc::clone(&env.ids),
                clock: Arc::clone(&env.clock),
                home: paths.home.clone(),
                user_data: paths.user_data.clone(),
                operations: Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
                mutations: Arc::new(aiden_skills::workspace_gate::WorkspaceMutationGate::new()),
            },
            crate::workspace_host::WorkspaceRuntime {
                ui: services.ui.clone(),
                rules: Arc::clone(&services.rules),
                approval_rules: Arc::clone(&approval_rules.book),
                links: Arc::clone(&goals.engine.links),
                goal_loop: Arc::clone(&goals.engine.goal_loop),
                checks: Arc::clone(&goals.checks),
                background_jobs: Arc::clone(&services.background_jobs),
                pr_follows: services.github.pr_follows.clone(),
                subagents: Arc::clone(&services.subagents),
                browser: Arc::clone(&services.browser),
                design: Arc::clone(&services.design),
                folder_memory_moves: services.folder_memory_moves.clone(),
                analytics: Arc::clone(&services.analytics),
                chat_application: std::sync::OnceLock::new(),
            },
        ));
        let mut app = Self {
            kernel: Rc::new(kernel),
            history: vec![Route::Home],
            bot_list_history: vec![false],
            history_index: 0,
            draft_id,
            settings: None,
            appearance,
            applied,
            providers: ProvidersState::default(),
            agent_slider: None,
            agent_slider_unreadable: false,
            workspaces: Vec::new(),
            turns: crate::turns::TurnsState::default(),
            queue: crate::turns::queue::QueueState::default(),
            chat_load_failed: false,
            toasts: aiden_ui::toast::ToastStack::new(),
            shell,
            // NOTE R-sched-A2: the sidebar's Scheduled entry opens the Scheduled view.
            sidebar: SidebarData {
                caps: aiden_shell::host::NavCapabilities {
                    scheduled: true,
                    bots: services.bots.capabilities.bots,
                    create_images: create_images_cap,
                    profile: true,
                    ..aiden_shell::host::NavCapabilities::V0_2
                },
                ..SidebarData::default()
            },
            inbox: crate::dock_badge::InboxDesktopState::new(
                paths.user_data.clone(),
                env.clock.clone(),
                &env.env_snapshot,
            ),
            top: TopBarData::default(),
            transcript_ui: TranscriptUi::default(),
            chat_copy_export: crate::chat_copy_export::ChatCopyExportState::default(),
            markdown_math: {
                let engine = std::rc::Rc::new(std::cell::RefCell::new(aiden_markdown::math::MathTypesetter::new()));
                engine.borrow_mut().load();
                engine
            },
            transcript_due: None,
            periodic_wakes: Default::default(),
            transcript: TranscriptSnapshot::default(),
            transcript_find_rev: 0,
            open_chat_fork_summary: None,
            transcript_live_digest: 0,
            // The slash palette sizes to the window (`App::set_viewport` keeps it current).
            composer: ComposerState { viewport: [env.viewport.0, env.viewport.1], ..ComposerState::default() },
            composer_snap: ComposerSnapshot::default(),
            approvals: ApprovalsState::default(),
            approvals_by_chat: HashMap::new(),
            approvals_owner: String::new(),
            settings_ui,
            voice_ui: aiden_feature_voice::VoiceSpeechPageState::default(),
            composer_dictation: aiden_feature_voice::composer_dictation::ComposerDictationState::default(),
            dictation_pill: aiden_feature_voice::pill::DictationPillState::default(),
            dictation: crate::dictation::DictationRuntime::new(
                &paths.user_data,
                &paths.home,
                env.clock.clone(),
                env.platform,
            ),
            voice_downloads: Vec::new(),
            tts: crate::tts::DesktopTtsState::new(&paths.user_data, &services, &env),
            // NOTE Fix-H1-live: real LiveDesktop over production seams (lazy until Start/Choose).
            live: crate::live::LiveDesktop::new(&paths.user_data, &services, &env),
            devices: crate::devices::DesktopDevicesState::new(&paths, env.platform, &env.env_snapshot),
            onboarding_ui: OnboardingUi { open: false, ..OnboardingUi::default() },
            models_ui: ModelsUi::default(),
            slider_settings_ui: aiden_feature_models::slider_settings::SliderSettingsUi::default(),
            slider_action_toast: None,
            providers_ui: ProvidersUi::default(),
            foundation_models_ui: crate::foundation_models::FoundationModelsUi::default(),
            ready: false,
            writes: Vec::new(),
            expanded_for_draft: None,
            expansion_initialized: false,
            composer_owner: String::new(),
            composer_drafts: HashMap::new(),
            detached_sends: HashMap::new(),
            draft_workspaces: HashMap::new(),
            first_message_committer: None,
            system_dark_seen: std::cell::Cell::new(None),
            system_reduced_motion_seen: std::cell::Cell::new(None),
            system_reduced_motion: false,
            viewport: env.viewport,
            bindings: aiden_keymap::overrides::effective_bindings(aiden_keymap::overrides::Undefined, None),
            keybinding_overrides: aiden_keymap::overrides::normalize_keybinding_overrides(
                aiden_keymap::overrides::Undefined,
            ),
            viewport_seen: std::cell::Cell::new(None),
            shell_cores,
            menu: crate::menu::Menu::default(),
            window_state,
            popup_menu: None,
            known_titles: HashMap::new(),
            title_reveal: None,
            title_reveal_until_ms: None,
            external_editors,
            editor_menu: None,
            shortcuts_dialog: None,
            command_palette: None,
            palette_faults: crate::command_palette::PaletteFaultSeams::default(),
            window_chrome: aiden_shell_core::chrome::v0_1_window_chrome(env.platform),
            workspace_folder: crate::workspace_folder::WorkspaceFolderState::default(),
            workspace_clones: crate::workspace_intake::WorkspaceCloneManager::default(),
            worktree_sends: crate::worktree_send::WorktreeSendState::default(),
            git_queries: crate::git_queries::GitQueries::new(),
            git_watch: crate::git_queries::GitWatch::new(),
            worktree_delete: crate::worktree_delete::WorktreeDeleteState::default(),
            workspace_remove: crate::workspace_remove::WorkspaceRemoveState::default(),
            quick_chat: crate::quick_chat::FloatingChatState::default(),
            quick_chat_bridge: Arc::new(crate::quick_chat::QuickChatBridge::new()),
            mention_index: crate::mention_index::MentionIndex::default(),
            chat_activity: aiden_chat_orchestration::chat_activity::ChatActivityRegistry::new(|_| {}),
            attach_workspace: crate::attach_workspace::AttachWorkspaceState::default(),
            quick_view,
            terminal: crate::terminal::TerminalState::default(),
            image_actions: std::cell::OnceCell::new(),
            goals,
            workspace_changes,
            hooks: {
                let hooks_root = paths.user_data.join("hooks");
                aiden_tools::coding::add_protected_agent_config_roots(std::slice::from_ref(&hooks_root));
                // `process.env`: hook commands inherit it, and `AIDEN_HOOKS=0` turns hooks off.
                let mut deps = aiden_hooks::HookServiceDeps::new(hooks_root, paths.home.clone());
                deps.env = env.env_snapshot.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
                aiden_hooks::HookService::new(deps)
            },
            suppress_graceful_shutdown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            post_exit_update: crate::hosts::settings::desktop_updater::PostExitUpdateSlot::new(),
            update_quit_requested: false,
            environment_ui,
            browser: crate::browser::DesktopBrowser::default(),
            html_guests: crate::html_guests::HtmlGuests::default(),
            notice_delivery: crate::notice_delivery::DesktopNotices::default(),
            follow_through_chips: crate::follow_through_chips::DesktopFollowThroughChips::default(),
            browser_pips: crate::browser_pip::BrowserPips::default(),
            github_pr: crate::github_pr::GitHubPrUiState::default(),
            child_chats: crate::child_chats::ChildChatsUiState::default(),
            subagents_ui: crate::subagents_ui::SubagentsUi::new(),
            profile_page: aiden_feature_settings::profile::ProfilePageState::default(),
            scheduled: crate::hosts::scheduled::DesktopScheduledState::new(
                &paths,
                env.platform,
                Arc::clone(&services.schedule_store),
            ),
            // NOTE D-remote-d: started in `start()` once the services its inputs read exist.
            keep_awake: crate::keep_awake::DesktopKeepAwake::default(),
            storage: crate::hosts::storage::DesktopStorage::default(),
            create_images: crate::create_images::DesktopImages::new(
                env.platform == aiden_core::Platform::MacOs,
                env.ids.uuid(),
            ),
            git: crate::git_review_ui::GitPanel::default(),
            app_controls: crate::app_controls::AppControlsUi::with_saved_panels(&paths.user_data),
            read_marks: crate::read_marks::ReadMarks::open(&paths.user_data, env.clock.clone()),
            ambient_profiles: Arc::new(std::sync::Mutex::new(aiden_chats::recent_cache::RecentChatCache::with_limit(
                crate::hosts::transcript::RECENT_CHAT_PROFILE_LIMIT,
            ))),
            expired_cache: crate::prompt_cache::ExpiredCacheUi::new(&paths.user_data),
            ui_diagnostics: crate::diagnostics::UiDiagnostics::default(),
            approval_rules,
            renderer_owner: aiden_chat_orchestration::renderer_mutations::RendererDocumentOwner::new(DOCUMENT_ID),
            peers: {
                let wake = services.wake.clone();
                let mut peers = crate::peers::DesktopPeersHost::new(
                    paths.user_data.clone(),
                    env.platform,
                    env.version.clone(),
                    env.clock.clone(),
                    Arc::clone(&services.remote),
                    Arc::clone(&services.stores),
                    Arc::new(move || wake.wake()),
                    // NOTE O-peers2: `peer_mac_paired` through the analytics service.
                    Some(Arc::clone(&services.analytics)),
                    // NOTE Fix-peers: paired computers and queued requests encrypt with `secureStorage`.
                    Arc::new(crate::providers::services::secure_storage(
                        &crate::providers::services::safe_storage_app_name(&paths.user_data),
                        env.platform,
                        &crate::providers::launch_snapshot(&env),
                    )),
                );
                crate::ui_state::restore_machines(&mut peers.sidebar, &saved_ui_state);
                peers
            },
            artifacts_ui: aiden_feature_transcript::artifacts_panel::ArtifactsPanelUi::default(),
            artifacts_tab: aiden_feature_transcript::artifacts_panel::ArtifactsTabController::default(),
            artifacts_workspace_cache: None,
            bots_ui: crate::bots::ui::BotsUiState::new(paths.user_data.clone(), Arc::clone(&env.clock)),
            design_pane: {
                let wake = services.wake.clone();
                let mut pane = crate::design::DesktopDesignPane::new(
                    Arc::clone(&services.design),
                    DOCUMENT_ID,
                    Some(Arc::new(move || wake.wake())),
                );
                // A snapshot from a session that ended in design mode: the first chat shown
                // either keeps it (a design chat) or gives the panel back.
                pane.saved_workbench = crate::environment_ui::SavedWorkbench::restore(&saved_ui_state);
                pane.last_design_active = pane.saved_workbench.is_some();
                pane.restore_storage(&saved_ui_state);
                pane
            },
            design_layout: crate::design::layout::DesignLayoutHost::restore(&saved_ui_state, env.viewport.0),
            paths,
            env,
            services,
        };
        app.shell_cores.readiness.reset();
        app.devices.attach_peers(Arc::clone(&app.peers.registry));
        app.devices.set_wake(app.services.wake.clone());
        app.services.bot_computers.set_wake(app.services.wake.clone());
        app.services.bot_computers.share_key_store(Arc::clone(&app.services.provider_services.key_store));
        app.services.remote.configure_speech(crate::tts::remote_speech::create(&app));
        app.services.remote.configure_read_aloud(app.tts.remote_read_aloud());
        if app.services.bots.capabilities.bots {
            app.services.remote.configure_bots(crate::bots::remote::build_remote_bots_extensions_with_attachments(
                &app.services.bots.runtime,
                Some(Arc::clone(&app.services.limits.spending)),
                Some(app.services.remote.attachment_store()),
            ));
        }
        app.terminal.restore_height(&app.paths.user_data, app.viewport().1);
        app.reload_settings();
        crate::hosts::approval_rules::refresh_cache(&mut app);
        crate::hosts::approval_rules::follow(&app);
        {
            let pref = match app.appearance.linux_title_bar {
                aiden_theme::LinuxTitleBar::Auto => aiden_shared::window_chrome::LinuxTitleBarPreference::Auto,
                aiden_theme::LinuxTitleBar::Aiden => aiden_shared::window_chrome::LinuxTitleBarPreference::Aiden,
                aiden_theme::LinuxTitleBar::System => aiden_shared::window_chrome::LinuxTitleBarPreference::System,
            };
            app.window_chrome =
                aiden_shared::window_chrome::resolve_window_chrome(app.env.platform, pref, &app.env.env_snapshot);
            app.shell.window_chrome = app.window_chrome;
        }
        app.reload_providers();
        app.reconcile_mcp_credential_cleanup();
        drop(app.workspace_changes.runtime.chat_application.set(app.chat_application()));
        crate::workspaces::prepare_no_workspace_chats(&app);
        app.reload_workspaces();
        // main/index.ts: recover staged artifacts, then the one-time legacy empty-chat cleanup,
        // before chats, schedules or remote clients can write. Skip when `App::new` is constructed
        // inside an active Tokio runtime (e.g. `#[tokio::test]`), where `migrate_empty_chats`'s
        // nested `Runtime` would panic on drop.
        if tokio::runtime::Handle::try_current().is_err() {
            crate::startup_artifacts::recover_and_migrate_at_launch(&mut app);
        } else {
            drop(app.services.tool_outputs.prune_expired());
        }
        app.reload_chats();
        if tokio::runtime::Handle::try_current().is_err() {
            app.reconcile_runtime_chats();
        }
        // `void interruptedWaits.prune()`: waits too old to offer leave the disk.
        app.services.interrupted_waits.prune();
        app.open_latest_chat_on_launch();
        app.sync_current_draft(None);
        app.open_onboarding_if_needed();
        app.sync();
        app.quick_chat_bridge.attach_runtime(app.quick_chat_runtime());
        crate::quick_chat::sync_main_bridge(&mut app);
        app.shell_cores.readiness.mark_ready();
        app.ready = app.shell_cores.readiness.is_ready();
        app
    }

    /// What the Quick Chat window shares with this one.
    fn quick_chat_runtime(&self) -> crate::quick_chat::window::QuickChatRuntime {
        crate::quick_chat::window::QuickChatRuntime {
            chats: Arc::clone(&self.services.chats),
            stores: Arc::clone(&self.services.stores),
            paths: self.paths.clone(),
            ids: Arc::clone(&self.env.ids),
            clock: Arc::clone(&self.env.clock),
            workspaces: Arc::clone(&self.workspace_changes.service),
            chat_application: self.chat_application(),
        }
    }

    /// Replaces this app's Quick Chat bridge with the shared instance created by `rune_app` for
    /// the secondary Quick Chat window, attaching the shared runtime and pushing the initial snapshot.
    pub fn attach_quick_chat_bridge(&mut self, bridge: Arc<crate::quick_chat::QuickChatBridge>) {
        bridge.attach_runtime(self.quick_chat_runtime());
        self.quick_chat_bridge = bridge;
        crate::quick_chat::sync_main_bridge(self);
    }

    /// Attach the post-exit update handoff slot owned by `main.rs` so update installation and
    /// relaunch run only after protected shutdown completes and `ProfileLease` is released.
    pub fn attach_post_exit_update(&mut self, slot: crate::hosts::settings::desktop_updater::PostExitUpdateSlot) {
        self.post_exit_update = slot;
    }

    /// `reconcilePendingMcpCredentialCleanup`: finish a cleanup a crash interrupted between the
    /// portable config publication and the credential deletion. Cheap when no journal exists.
    fn reconcile_mcp_credential_cleanup(&self) {
        let store = crate::hosts::mcp_controls::mcp_secret_store(self);
        if let Err(error) = self.services.mcp.reconcile_pending_credential_cleanup(store.as_ref()) {
            eprintln!("Could not reconcile an interrupted MCP credential cleanup: {error}");
        }
    }

    /// `AppSpec::setup`: the tokio runtime and the generation service, woken through `waker`.
    pub fn start(&mut self, waker: rune::Waker) {
        self.services.wake.set(waker);
        // `applyShortcutFromSettings` runs once at startup: legacy keys migrate, the canonical
        // document is persisted, and the global registrations reconcile (v0.1 registers none).
        crate::menu::apply_shortcuts(self);
        // NOTE G-voice3: schedule on-device voice model preload when enabled & installed.
        crate::dictation::schedule_preload(self);
        if self.services.background.is_some() {
            return;
        }
        // The one allowed launch network call (AGENTS.md): hydrate the pinned pi.dev catalogs
        // offline, then refresh only stale overlays whose auth resolves, hourly after that.
        self.services.provider_services.start_launch_refresh();
        self.services.provider_services.clean_up_retired_model_scoring(self.paths.user_data.clone());
        // Eligible packaged production builds schedule deferred background update checks; source
        // and dev builds are a strict zero-network no-op.
        self.services.updater.start();
        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else {
            self.toast_error_now("Aiden could not start its background work.", None);
            return;
        };
        // NOTE R-github: follow-through restore, timers and the follow tick (TS `startFollowThrough`).
        {
            let (ui, stores, chats) =
                (self.services.ui.clone(), Arc::clone(&self.services.stores), Arc::clone(&self.services.chats));
            self.services.github.start(ui, stores, chats);
            self.github_pr.chat_check_backs = crate::github_pr::saved_chat_check_backs(self);
            self.scheduled.settings_state.settings.chat_check_backs = self.github_pr.chat_check_backs;
        }
        // NOTE R-git-wt: finish crash-left managed worktree deletions before scheduled work starts.
        crate::worktree_delete::reconcile_at_launch(self);
        // NOTE G-subcore: attach tokio runtime and reconcile crash-left subagent runs / chat deletions.
        self.services.subagents_core.start(runtime.handle().clone());
        // NOTE I3C-M1: roll forward any crash-interrupted chat deletions across design canvases.
        self.reconcile_pending_design_chat_deletions();
        // NOTE O-subcore6: background subagent runtime host bound onto the V2 control plane.
        self.services
            .subagents
            .install_background_controls(Arc::clone(&self.services.subagents_core.control), runtime.handle());
        // NOTE G-subui: attach tokio runtime handle to child-chat completion notifications.
        self.services.child_chats.attach_runtime(runtime.handle().clone());
        // NOTE G-sched: attach tokio runtime handle to Storage/Schedule/MCP-server host.
        self.scheduled.attach_runtime(runtime.handle().clone());
        // NOTE G-peers: attach tokio runtime handle to paired-computer peers subsystem.
        self.peers.attach_runtime(runtime.handle().clone());
        // NOTE V7-2: image generation, and Create Images over the studio asset store opened above.
        crate::create_images::start(self, runtime.handle().clone());
        // NOTE V7-4: chats make images with the same registry and keys.
        if let Some((handle, images)) = self.create_images.image_generation() {
            self.services.extensions.set_images(crate::turns::model_operations::ImageServices {
                handle,
                images,
                design: Arc::clone(&self.services.design),
                audiences: self.services.subagents.turn_audiences(),
            });
        }
        // NOTE R-sched-A1: scheduled tasks run (timer, catch-up, kill switch) from here on.
        crate::schedule_runtime::start(self, runtime.handle().clone());
        // NOTE H2H-desktop-bots-mount: start Bots application service (`start_bot_application_then_reconcile`) & Telegram.
        self.services.bots.start(runtime.handle().clone());
        let s = &self.services;
        let mut workspace_tools = crate::turns::tools::workspace_tools(s, &self.env);
        workspace_tools.ui = Some(s.ui.clone());
        // NOTE Fix-H1-devices-3: agent device tools and the agent-device PATH shim use this app's service.
        workspace_tools.devices = Some(Arc::clone(&self.devices.service));
        workspace_tools.telegram = Some(Arc::clone(&self.services.bots.telegram));
        workspace_tools.app_controls = Some(self.app_controls_service());
        workspace_tools.design = Some(Arc::clone(&s.design));
        workspace_tools.design_on_mode_change = Some(self.make_design_mode_change_fn());
        let skills = workspace_tools.skills.clone();
        let tools: Arc<WorkspaceTools> = Arc::new(workspace_tools);
        // A Bot searches the web with the same settings and saved keys as a chat.
        let (search_tools, search_stores) = (Arc::downgrade(&tools), Arc::clone(&s.stores));
        drop(s.bots.runtime.services.web_search.set(Arc::new(move || {
            let tools = search_tools.upgrade()?;
            let (settings, local) = (search_stores.settings.load().ok(), search_stores.local.load().ok());
            tools.web_search_for_turn(settings.as_ref(), local.as_ref()).1
        })));
        // NOTE D-remote-d: keep the computer awake while Aiden works (TS `startKeepAwake`), over
        // the host-run, usage-limit, goal, check and check-back services the window already runs.
        let keep_awake = crate::keep_awake::start(self);
        self.keep_awake = keep_awake;
        // Desktop-hosted Remote: the phone's chats, streams, workspaces, models and usage, and
        // the bridge that mirrors its turns into the same generation service the window uses.
        // A phone's turn asks its questions on the phone (`aiden serve`'s extensions).
        let remote_extensions = aiden_remote_server::turn_extensions::RemoteTurnExtensions::new();
        s.extensions.set_remote(Arc::clone(&remote_extensions));
        // NOTE R-remote: `remote:approval-changed` — the window shows a phone turn's question too.
        {
            let ui = s.ui.clone();
            remote_extensions.set_question_listener(Arc::new(move |chat_id: &str, prompt_id: &str| {
                ui.send(crate::app::UiEvent::Turns(crate::turns::Event::RemoteQuestionChanged {
                    chat_id: chat_id.to_owned(),
                    prompt_id: prompt_id.to_owned(),
                }));
            }));
        }
        let remote_runtime =
            Arc::new(crate::remote_api::DesktopRemoteRuntime::new(crate::remote_api::DesktopRemoteDeps {
                workspaces: Arc::clone(&self.workspace_changes.service),
                workspace_mutations: Arc::clone(&self.workspace_changes.mutations),
                chat_delete_guard: {
                    let telegram = Arc::clone(&s.bots.telegram);
                    Arc::new(move |chat_id: &str| telegram.check_chat_may_be_deleted(chat_id))
                },
                chat_bots: s.bots.capabilities.bots.then(|| crate::bots::remote::build_chat_bots(&s.bots.runtime)),
                bot_feed: s
                    .remote
                    .bots_host()
                    .map(|bots| crate::bots::remote_lists::RemoteBotFeed::new(&s.bots.runtime, bots)),
                chats: s.chats.clone(),
                providers: s.providers.clone(),
                stores: s.stores.clone(),
                usage: s.limits.usage.clone(),
                sessions: s.sessions.clone(),
                effects: s.effects.clone(),
                deletion: s.deleting_chats.clone(),
                fork_summaries: s.fork_summaries.clone(),
                titles: s.titles.clone(),
                tool_folders: s.tool_folders.clone(),
                chat_workspaces: s.chat_workspaces.clone(),
                skills: s.skills.clone(),
                home: self.paths.home.clone(),
                user_data: self.paths.user_data.clone(),
                // NOTE V7-6: the host feed's repository identities come from the window's Git reads.
                git: Arc::clone(&s.git),
                platform: self.env.platform,
                ui: s.ui.clone(),
                clock: self.env.clock.clone(),
                ids: self.env.ids.clone(),
                random: Arc::new(aiden_remote_crypto::OsRandom),
                extensions: remote_extensions,
                host_runs: Arc::clone(&s.host_runs),
                run_records: s.run_records.clone(),
                progress_events: Arc::clone(&s.progress_events),
                todo_snapshots: s.todo_snapshots.clone(),
                owed_runs: s.owed_runs.clone(),
                attachments: s.remote.attachment_store(),
            }));
        remote_runtime.set_provider_services(s.provider_services.clone());
        // NOTE D-remote-d: `/server/keep-awake` reads and applies this window's controller.
        remote_runtime.set_keep_awake(self.keep_awake.slot());
        // NOTE R-remote/F3: `answerQuestionnaireAsHost` — a paired controller answers a window
        // run's question (`/runs/{id}/questions/*`).
        {
            let extensions = s.extensions.clone();
            remote_runtime.set_window_questions(Arc::new(move |prompt_id: &str, response: &aiden_json::Value| {
                use aiden_extensions::ask_user_question::AskUserQuestionRespondOutcome as Outcome;
                match extensions.respond_question_as_host(prompt_id, response) {
                    Outcome::Answered => aiden_remote_host::host_runs::AskOutcome::Answered,
                    Outcome::Expired => aiden_remote_host::host_runs::AskOutcome::Expired,
                    Outcome::Rejected => aiden_remote_host::host_runs::AskOutcome::Rejected,
                }
            }));
        }
        let deleting_chats = s.deleting_chats.clone();
        let pi_runtime = PiRuntime::new(
            self.env.clock.clone(),
            s.providers.clone(),
            crate::providers::credential_source(s.provider_services.clone()),
            self.env.redirect.clone(),
        )
        .with_stable_heads(s.stable_heads.clone())
        .with_usage_limits(crate::turns::generation::UsageLimitWaitBridge {
            limits: s.limits.clone(),
            ui: s.ui.clone(),
            clock: self.env.clock.clone(),
        })
        .with_acp(crate::turns::acp::DesktopAcpBridge {
            antigravity: Arc::clone(&s.provider_services.antigravity),
            provider: Arc::clone(&s.provider_services.antigravity_provider),
            scratch: Arc::clone(&s.provider_services.acp_scratch),
            stores: Arc::clone(&s.stores),
            chats: Arc::clone(&s.chats),
            chat_workspaces: Arc::clone(&s.chat_workspaces),
            ui: s.ui.clone(),
            approvals: Arc::clone(&s.acp_approvals),
            extensions: Arc::clone(&s.extensions),
            clock: self.env.clock.clone(),
            ids: self.env.ids.clone(),
            owner: owner(),
            remote_mirror: Some(remote_runtime.mirror()),
        });
        s.extensions.set_pi_runtime(pi_runtime.clone());
        s.btw.set_pi_runtime(pi_runtime.clone());
        s.subagents.set_pi_runtime(pi_runtime.clone());
        s.bots.set_pi_runtime(pi_runtime.clone());
        s.bots.runtime.attach_host(
            crate::bots::tools::BotHostEnv { home: self.paths.home.clone(), child_env: self.env.child_env.clone() },
            Arc::clone(&s.remote),
        );
        let model_load = Arc::new(crate::turns::model_load::ModelLoadSink::new(
            Arc::new(crate::remote_api::DesktopGenerationSink::new(
                Arc::new(CoalescingSink::new(s.ui.clone(), owner(), self.env.clock.clone())),
                remote_runtime.mirror(),
            )),
            Arc::new(crate::generation::RedirectFetch {
                inner: aiden_providers::http::UreqFetch,
                redirect: self.env.redirect.clone(),
            }),
        ));
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(pi_runtime.clone()),
            models: Arc::new(s.providers.clone()),
            tools: tools.clone(),
            prompts: Arc::new(DesignPromptSource {
                inner: Prompt {
                    stores: s.stores.clone(),
                    chats: s.chats.clone(),
                    tools,
                    workspaces: s.chat_workspaces.clone(),
                    memory: s.memory_facts.clone(),
                    stable_heads: s.stable_heads.clone(),
                    skills,
                    extensions: Some(s.extensions.clone()),
                    git_branch: Some(crate::turns::generation::git_branch_lookup(Arc::clone(&s.git))),
                    // NOTE O-subui6: a chat-only started-chat ceiling states No Access.
                    child_links: Some(Arc::clone(&s.child_chats.links)),
                },
                design: Arc::clone(&s.design),
                chats: s.chats.clone(),
                workspaces: s.chat_workspaces.clone(),
            }),
            approvals: Arc::new(AskPolicy {
                stores: s.stores.clone(),
                chats: Some(s.chats.clone()),
                // NOTE O-subui5: started chats run under their stored approval ceiling.
                child_links: Some(Arc::clone(&s.child_chats.links)),
                // NOTE O-subui6: each run registers its live taint (`leadRunTaint`).
                run_taints: Some(Arc::clone(&s.child_chats.live_taints)),
                computer_use: Some(Arc::clone(&s.computer_use)),
                workspaces: s.chat_workspaces.clone(),
                home: self.paths.home.clone(),
                extensions: Some(Arc::clone(&s.extensions)),
            }),
            rules: Some(s.rules.clone()),
            limits: Arc::new(s.limits.clone()),
            usage: Some(s.limits.usage_port()),
            spending: Some(s.limits.spending.clone()),
            sessions: s.sessions.clone(),
            sink: Arc::clone(&model_load) as Arc<dyn aiden_chat_orchestration::service::GenerationSink>,
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: self.env.clock.clone(),
            ids: self.env.ids.clone(),
        })
        .with_usage_recorder(s.limits.usage_recorder(s.providers.clone()))
        .with_turn_registered({
            let providers = s.providers.clone();
            Arc::new(move |stream_id, owner, params| {
                if let Some(provider) = providers.get(&params.provider_id) {
                    model_load.watch(stream_id, owner, provider, &params.model);
                }
            })
        })
        // The retry countdown ("Trying again in 2s") and its wait read the one app clock.
        .with_retry_wait_on_clock()
        .with_show_local_model_reasoning({
            // `llm-client.ts` reads `showLocalModelReasoning` from settings at each turn.
            let config = Arc::clone(&s.config);
            Arc::new(move || {
                config.get_settings().ok()?.get("showLocalModelReasoning").and_then(aiden_json::Value::as_bool)
            })
        })
        .with_compaction_preferences({
            // `llm-client.ts` reads `compactionEngine` / `compactionModelOverrides` at each turn.
            let stores = Arc::clone(&s.stores);
            Arc::new(move || crate::turns::context_lifecycle::turn_compaction_preferences(&stores))
        })
        .with_prompt_cache(s.prompt_caches.clone())
        .with_memory_facts(s.memory_facts.clone())
        .with_effect_store(s.effects.clone())
        .with_turn_continuation(
            Arc::clone(&s.subagents) as Arc<dyn aiden_chat_orchestration::service::TurnContinuationHook>
        )
        .with_chat_store(s.chats.clone())
        .with_is_chat_deleting(Arc::new(move |chat_id| deleting_chats.is_deleting(chat_id)))
        .with_owed_turn_host(Arc::new(DesktopOwedTurnHost {
            ui: s.ui.clone(),
            deleting_chats: s.deleting_chats.clone(),
        }))
        // NOTE R-hooksgoals: the person's Aiden hooks run on every ordinary chat turn.
        .with_chat_hooks(crate::chat_hooks::factory(self));
        // NOTE R-hooksgoals: `initializeHookService`: load `<userData>/hooks/` before any turn.
        crate::chat_hooks::load(self, &runtime);
        let commands = {
            let _entered = runtime.enter();
            service.start()
        };
        remote_runtime.attach(commands.clone(), service.clone(), s.admission.clone());
        // `forkSummaryService` + `initializeForkSummaries()`: a summary pending from an earlier
        // run settles as interrupted.
        let fork_summaries = crate::turns::fork_summary::desktop_fork_summaries(
            &self.services,
            &self.env,
            &pi_runtime,
            self.services.sessions.pi_store(),
            runtime.handle().clone(),
        );
        drop(self.services.fork_summaries.set(fork_summaries));
        // `chatTitleService`: a first turn's title comes from the chat's model.
        if crate::turns::titles::chat_titles_enabled(&self.env) {
            drop(self.services.titles.set(crate::turns::titles::desktop_chat_titles(
                &self.services,
                &self.env,
                &pi_runtime,
            )));
        }
        self.services.remote.attach_runtime(remote_runtime);
        // NOTE R-sched-B: the MCP server starts only when it was left on (`runtime.mcp.initialize()`).
        crate::hosts::apps_mcp::start(self, &runtime);
        self.services.remote.start_if_enabled(&runtime);
        // NOTE S-final2: the keep-going loop's runtime, generation service and model runtime.
        self.goals.engine.attach(
            runtime.handle().clone(),
            service.clone(),
            self.services.admission.clone(),
            commands.clone(),
            pi_runtime.clone(),
        );
        let stream_shutdown = pi_runtime.stream_shutdown();
        self.services.pi_runtime = Some(pi_runtime);
        crate::computer_use::attach_stream_canceller(&self.services.computer_use, &commands);
        let context_lifecycle = Arc::new(crate::turns::context_lifecycle::DesktopContextLifecycle::new(
            crate::turns::context_lifecycle::DesktopLifecycleDeps {
                chats: Arc::clone(&self.services.chats),
                stores: Arc::clone(&self.services.stores),
                sessions: Arc::clone(&self.services.sessions),
                service: service.clone(),
                admission: self.services.admission.clone(),
                providers: self.services.providers.clone(),
                hooks: self.hooks.clone(),
                home: self.paths.home.clone(),
                clock: self.env.clock.clone(),
                ids: self.env.ids.clone(),
            },
        ));
        let files_touched = crate::turns::skills::workspace_files_notifier(
            self.services.skills.clone(),
            self.services.ui.clone(),
            runtime.handle().clone(),
        );
        self.services.background = Some(Background {
            context_lifecycle,
            files_touched,
            runtime,
            commands,
            service,
            remote: Arc::clone(&self.services.remote),
            computer_use: Arc::clone(&self.services.computer_use),
            antigravity: Arc::clone(&self.services.provider_services.antigravity),
            codex: self.services.provider_services.codex.clone(),
            foundation_models: Arc::clone(&self.services.foundation_models),
            suppress_graceful_shutdown: Arc::clone(&self.suppress_graceful_shutdown),
            stream_shutdown,
        });
        // The window's chat service is bound to the replies and hooks that just started.
        self.quick_chat_bridge.attach_runtime(self.quick_chat_runtime());
        crate::foundation_models::check_status(self);
    }

    // ---------------------------------------------------------------------------------------
    // Reads.

    /// The current route.
    pub fn route(&self) -> &Route {
        &self.history[self.history_index]
    }

    /// The open chat id (`/chat/:id`).
    pub fn open_chat_id(&self) -> Option<&str> {
        match self.route() {
            Route::Chat { chat_id } => Some(chat_id),
            _ => None,
        }
    }

    /// The chat the composer writes to: the open chat, or the draft on `/`.
    pub fn composer_chat_id(&self) -> String {
        self.open_chat_id().map_or_else(|| self.draft_id.clone(), str::to_owned)
    }

    pub fn now(&self) -> i64 {
        self.env.clock.now_ms()
    }

    pub fn reload_settings(&mut self) {
        self.app_controls.generation += 1;
        match self.services.settings.get() {
            Ok(settings) => {
                if let Some(appearance) = &settings.appearance {
                    self.appearance = appearance.clone();
                }
                self.providers.selection = ModelSelection {
                    provider_id: settings.last_provider_id.clone().unwrap_or_default(),
                    model: settings.last_model.clone().unwrap_or_default(),
                    thinking_level: settings.last_thinking_level.clone(),
                };
                self.settings = Some(settings);
            }
            Err(e) => self.toast_error_now("Settings could not be read.", Some(&e.to_string())),
        }
        self.services.limits.apply_wait_setting();
        self.reload_keybindings();
        self.apply_appearance();
        // NOTE Fix-H1-live: mirror saved Live preferences into the Live UI and phone relay.
        crate::live::sync_settings(self);
        if let Some(settings) = &self.settings {
            self.services.bots.bubbles.settings_changed(&aiden_json::Value::Object(settings.extra.clone()));
        }
        self.services.remote.recheck_live_voice();
    }

    /// `effectiveBindings(migrateLegacyKeybindings(settings.keybindings, settings))`: the
    /// shortcuts the person set in either app apply here too. A document the rules reject falls
    /// back to the defaults rather than half-applying.
    fn reload_keybindings(&mut self) {
        use aiden_keymap::overrides::{
            LegacyAssistantHotkey, LegacyGlobalKeybindings, Undefined, effective_bindings, migrate_legacy_keybindings,
            normalize_keybinding_overrides,
        };
        let raw = self.services.settings.get_raw().unwrap_or_default();
        let flag = |o: &Object, key: &str| o.get(key).and_then(Value::as_bool);
        let text = |o: &Object, key: &str| o.get(key).and_then(Value::as_str).map(str::to_owned);
        let legacy = LegacyGlobalKeybindings {
            shortcut_enabled: flag(&raw, "shortcutEnabled"),
            shortcut_accelerator: text(&raw, "shortcutAccelerator"),
            dictation_enabled: flag(&raw, "dictationEnabled"),
            dictation_accelerator: text(&raw, "dictationAccelerator"),
            assistant: raw.get("assistant").and_then(Value::as_object).map(|a| LegacyAssistantHotkey {
                hotkey_enabled: flag(a, "hotkeyEnabled"),
                hotkey_accelerator: text(a, "hotkeyAccelerator"),
            }),
        };
        let overrides = migrate_legacy_keybindings(raw.get("keybindings"), Some(&legacy))
            .unwrap_or_else(|_| normalize_keybinding_overrides(Undefined));
        self.bindings = effective_bindings(&overrides, None);
        self.shell.follow_chat_jump_bindings(&self.bindings);
        self.keybinding_overrides = overrides;
        // `setupApplicationMenu` reruns on a settings change: the menu shows the new chords.
        self.menu.refresh_native(self);
    }

    /// The keyboard shortcuts in force.
    pub fn bindings(&self) -> &aiden_keymap::overrides::EffectiveBindings {
        &self.bindings
    }

    /// The person changed `id`'s shortcut (`id in overrides.commands`).
    pub fn binding_overridden(&self, id: aiden_keymap::CommandId) -> bool {
        self.keybinding_overrides.command_entry(id.as_str()).is_some()
    }

    /// The chord `id`'s override keeps (`overrides.commands[id].binding`), disabled or not.
    pub fn retained_binding(&self, id: aiden_keymap::CommandId) -> Option<String> {
        self.keybinding_overrides
            .command_entry(id.as_str())
            .and_then(|entry| entry.get("binding"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    /// The keybinding transaction applied a new canonical document (menu.rs).
    pub(crate) fn set_bindings(
        &mut self,
        bindings: aiden_keymap::overrides::EffectiveBindings,
        overrides: aiden_keymap::overrides::KeybindingOverrides,
    ) {
        self.bindings = bindings;
        self.shell.follow_chat_jump_bindings(&self.bindings);
        self.keybinding_overrides = overrides;
    }

    /// The system preferences the appearance is applied with.
    pub(crate) fn system_appearance(&self) -> SystemAppearance {
        SystemAppearance {
            dark: self.env.dark,
            reduced_motion: self.system_reduced_motion,
            ..SystemAppearance::default()
        }
    }

    pub fn apply_appearance(&mut self) {
        let system = self.system_appearance();
        self.applied = aiden_theme::apply(&self.appearance, system);
        self.dictation.pill.follow_appearance(&self.appearance, system);
        self.shell.appearance = Some(self.applied.clone());
        self.shell.dark = self.applied.scheme == aiden_theme::Scheme::Dark;
        crate::dock_badge::sync_dock_icon(self);
    }

    pub fn reload_workspaces(&mut self) {
        self.app_controls.generation += 1;
        let local = self.services.stores.local.load().unwrap_or(Value::Null);
        self.workspaces = local
            .get("workspaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter_map(|w| {
                let id = str_of(w, "id")?.to_owned();
                Some(WorkspaceEntry {
                    name: str_of(w, "name").unwrap_or("Workspace").to_owned(),
                    folder_path: str_of(w, "folderPath").map(str::to_owned),
                    created_at: num_of(w, "createdAt") as i64,
                    scratch: w.get("scratch").and_then(Value::as_bool).unwrap_or(false),
                    no_workspace: w.get("noWorkspace").and_then(Value::as_bool).unwrap_or(false),
                    managed_worktree: w.get("managedWorktree").is_some(),
                    worktree_branch: w
                        .get("managedWorktree")
                        .and_then(|managed| managed.get("branch"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    id,
                })
            })
            .collect();
        if self.composer_snap.active_workspace_id.is_none() {
            let last = self.settings.as_ref().and_then(|s| s.last_workspace_id.clone());
            self.composer_snap.active_workspace_id = last
                .filter(|id| self.workspaces.iter().any(|w| w.id == *id))
                .or_else(|| self.workspaces.first().map(|w| w.id.clone()));
        }
    }

    pub fn reload_chats(&mut self) {
        self.palette_faults.chats_list_calls += 1;
        if self.palette_faults.chats_list_fails {
            self.sidebar.load = LoadState::Error;
            return;
        }
        // `chats:list` is `listRegular`: Quick Chat's temporary chats, Bot and feature-owned
        // chats stay out of the sidebar.
        match self.services.chats.list_regular(None) {
            Ok(rows) => {
                self.sidebar.chats = rows
                    .iter()
                    .filter_map(|m| {
                        let id = str_of(m, "id")?;
                        let workspace = str_of(m, "workspaceId").unwrap_or(aiden_chats::DEFAULT_WORKSPACE_ID);
                        let mut chat = SidebarChat::new(
                            id,
                            workspace,
                            str_of(m, "title").unwrap_or("New chat"),
                            num_of(m, "createdAt"),
                        );
                        chat.last_activity_at = num_of(m, "updatedAt").max(chat.created_at);
                        chat.last_assistant_at = m.get("lastAssistantAt").and_then(Value::as_f64);
                        chat.last_assistant_sequence = m.get("lastAssistantSequence").and_then(Value::as_f64);
                        chat.failed = m.get("lastAssistantFailed").and_then(Value::as_bool).unwrap_or(false);
                        if let Some(branch) =
                            crate::workspace_folder::workspace_record_value(self, workspace).and_then(|r| {
                                r.get("managedWorktree")
                                    .and_then(|mw| mw.get("branch"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                        {
                            chat.worktree_branch = Some(branch);
                        }
                        if self.turns.live.contains_key(id) || self.subagents_ui.has_active_background_run(id) {
                            chat.state = aiden_shared::chat_row_state::ChatRowState::Working;
                        }
                        if m.get("forkedFrom").and_then(|f| f.get("chatId")).and_then(Value::as_str).is_some() {
                            chat.forked_from = Some("Fork".to_owned());
                        }
                        chat.started_by_chat = m
                            .get("startedBy")
                            .and_then(|lineage| crate::chat_lead::ChatLeadName::of(self, lineage))
                            .map(|lead| aiden_shell::host::started_by_label(lead.lead()));
                        Some(chat)
                    })
                    .collect();
                self.sidebar.load = LoadState::Ready;
                if self.ready {
                    let duration_ms = f64::from(CHAT_TITLE_FADE_OUT_MS + CHAT_TITLE_REVEAL_DURATION_MS + 50);
                    let until = self.now() as f64 + duration_ms;
                    for chat in &self.sidebar.chats {
                        if let Some(previous) = self.known_titles.get(&chat.id)
                            && *previous != chat.title
                        {
                            self.title_reveal = Some(TitleReveal::new(&chat.id, previous, &chat.title));
                            self.title_reveal_until_ms = Some(until);
                        }
                    }
                }
                for chat in &self.sidebar.chats {
                    self.known_titles.insert(chat.id.clone(), chat.title.clone());
                }
            }
            // A profile that never saved a chat has no `chats/` folder yet: that is an empty list,
            // and reading it must not create the folder.
            Err(_) if !self.paths.user_data.join("chats").exists() => {
                self.sidebar.chats.clear();
                self.sidebar.load = LoadState::Ready;
            }
            Err(_) => self.sidebar.load = LoadState::Error,
        }
    }

    /// Whether a modal layer is open (TS `hasOpenLayer(isModalLayer)`): a shell dialog,
    /// onboarding, Keyboard shortcuts sheet, or a provider dialog (API key, local server,
    /// built-in sign-in, editor, remove confirmation). Commands other than the palette toggle are
    /// suppressed while one is.
    pub fn modal_open(&self) -> bool {
        let providers = &self.providers_ui;
        self.shell.dialog.is_some()
            || self.onboarding_ui.open
            || self.shortcuts_dialog.is_some()
            || self.command_palette.is_some()
            || self.chat_copy_export.modal_open()
            || providers.key_dialog.is_some()
            || providers.local_dialog.is_some()
            || providers.builtin.is_some()
            || providers.editor.is_some()
            || providers.remove.is_some()
    }

    /// `ChatIndex`: at launch, `/` replace-navigates to the most recent chat of the active
    /// workspace (`chats:list` is `listRegular`, newest first); a workspace with no chats keeps
    /// the draft. The renderer's append-reconciliation gate is never set at launch.
    fn open_latest_chat_on_launch(&mut self) {
        if !matches!(self.route(), Route::Home) {
            return;
        }
        let Some(workspace) = self.composer_snap.active_workspace_id.clone() else { return };
        let Ok(rows) = self.services.chats.list_regular(Some(&workspace)) else { return };
        if let Some(chat_id) = rows.first().and_then(|m| str_of(m, "id")) {
            self.replace_route_in_history(Route::Chat { chat_id: chat_id.to_owned() });
        }
    }

    fn open_onboarding_if_needed(&mut self) {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let providers = crate::providers::onboarding::onboarding_providers(&self.providers.list);
        if let Ok(snapshot) = self.services.onboarding.snapshot(profile_ready, &providers) {
            let next_open = aiden_settings_core::onboarding::should_open_onboarding(snapshot.state.outcome);
            // Under the in-process E2E harness (`AIDEN_E2E_KEEP_AWAKE_LOG`), ordinary E2E tests
            // mirror the TS Electron E2E fixture (where no Keychain authority means `bots:list`
            // rejects and `finishLmStudioOnboarding` lands on the regular chat composer); Bot
            // onboarding tests opt into the first-Bot step explicitly.
            let e2e_harness = self.env.env_snapshot.get("AIDEN_E2E_KEEP_AWAKE_LOG").is_some();
            let bots_visible = next_open
                && !e2e_harness
                && self.services.bots.capabilities.bots
                && self.services.bots.list_bots().map(|b| b.is_empty()).unwrap_or(false);
            self.onboarding_ui.open = next_open;
            self.onboarding_ui.first_bot_shown = bots_visible
                && snapshot.state.last_satisfied_step != aiden_settings_core::onboarding::SatisfiedStep::Bots;
            self.onboarding_ui.state_ready = true;
        }
    }

    /// Rebuilds every snapshot the views read from the state above.
    /// Each sidebar row's live state (`chatRowState`): a waiting approval outranks a waiting
    /// question, which outranks a running turn.
    /// Every running turn, background run and waiting prompt, per chat.
    fn chat_activity_now(&self) -> aiden_chat_orchestration::chat_activity::ChatActivityNow {
        use aiden_chat_orchestration::chat_activity::{ChatActivityNow, ChatAttentionKind};
        let open = (&self.approvals_owner, &self.approvals);
        let others = self.approvals_by_chat.iter().filter(|(id, _)| **id != self.approvals_owner);
        let approvals = std::iter::once(open).chain(others).filter_map(|(chat_id, state)| {
            let pending = state.pending.as_ref()?;
            Some((pending.approval_id.clone(), chat_id.clone(), ChatAttentionKind::Approval))
        });
        let questions = self
            .turns
            .pending_questions
            .iter()
            .map(|(chat_id, prompt)| (prompt.prompt_id.clone(), chat_id.clone(), ChatAttentionKind::Input));
        ChatActivityNow {
            streams: self
                .turns
                .live
                .iter()
                // A turn still starting has no stream yet.
                .map(|(id, turn)| (turn.stream_id.clone().unwrap_or_else(|| format!("starting:{id}")), id.clone()))
                .collect(),
            background_runs: self.subagents_ui.active_background_runs(),
            prompts: approvals.chain(questions).collect(),
        }
    }

    fn sync_chat_row_states(&mut self) {
        use aiden_shared::chat_activity::{ChatActivityState, apply_chat_activity_snapshot, chat_row_state_for};
        let now = self.chat_activity_now();
        self.chat_activity.reconcile(&now);
        let mut state = ChatActivityState::default();
        apply_chat_activity_snapshot(&mut state, self.chat_activity.snapshot());
        for chat in &mut self.sidebar.chats {
            chat.state = chat_row_state_for(&state, &chat.id, false);
        }
    }

    fn sync_bot_inbox_rows(&mut self) {
        self.sidebar.chats.retain(|c| c.workspace_id != aiden_shell::sidebar::SIDEBAR_BOT_WORKSPACE_ID);
        if !self.services.bots.capabilities.bots {
            return;
        }
        // While the list can't be read, the last one read stays.
        let listed = self.services.bots.list_bots();
        let bots = listed.clone().unwrap_or_else(|_| self.bots_ui.cached_bots.clone());
        self.bots_ui.cached_bots = bots.clone();
        if !bots.is_empty() {
            self.bots_ui.start_seen_record();
        }
        crate::bots::sidebar::refresh(self, listed);
        for bot in bots {
            let summary = self.bots_ui.inbox_summaries.get(&bot.id);
            let updated_at = summary.map(|s| s.updated_at).unwrap_or(bot.updated_at as f64);
            let last_reply_at = summary.and_then(|s| s.last_reply_at);
            let needs_you = summary.is_some_and(|s| s.needs_you);
            let state_kind = summary.map(|s| s.state_kind.as_str()).unwrap_or("idle");
            // Replies from before this Mac kept a record are not all news.
            let seen_at = self.bots_ui.seen_up_to(&bot.id).unwrap_or(self.bots_ui.sidebar.prefs_snapshot.since);
            let unread = last_reply_at.is_some_and(|t| t > seen_at as f64);
            let mut row = SidebarChat::new(
                &bot.id,
                aiden_shell::sidebar::SIDEBAR_BOT_WORKSPACE_ID,
                &bot.name,
                bot.created_at as f64,
            );
            row.last_activity_at = updated_at;
            row.last_assistant_at = last_reply_at;
            row.unread = unread;
            row.failed = state_kind == "failed";
            row.state = if needs_you {
                aiden_shared::chat_row_state::ChatRowState::NeedsInput
            } else if state_kind == "running" {
                aiden_shared::chat_row_state::ChatRowState::Working
            } else {
                aiden_shared::chat_row_state::ChatRowState::Idle
            };
            self.sidebar.chats.push(row);
        }
    }

    pub fn sync(&mut self) {
        let now = self.now();
        let path = self.route().path();
        let open = self.open_chat_id().map(str::to_owned);
        // Sidebar.
        self.sidebar.workspaces = self
            .workspaces
            .iter()
            .map(|w| SidebarWorkspace {
                id: w.id.clone(),
                name: w.name.clone(),
                folder_path: w.folder_path.clone(),
                worktree_branch: w.worktree_branch.clone(),
                no_workspace: w.no_workspace,
                created_at: w.created_at as f64,
                updated_at: w.created_at as f64,
            })
            .collect();
        // NOTE D-remote-d: the keep-awake inputs re-read when their answer changed (TS re-reads on
        // the follow-through and run broadcasts).
        self.keep_awake.sync_checks(&self.goals.checks.list());
        self.keep_awake.refresh();
        self.key_composer_to_chat();
        self.key_approvals_to_chat();
        // NOTE Fix-H1-devices: the Devices tab follows the open chat.
        self.devices.ui.active_chat_id = Some(self.composer_chat_id());
        // NOTE S-final2: `chats:goal:view`: the window reports which chat it shows.
        self.goals.engine.report_view(self.route());
        self.goals.engine.links.set_live(self.turns.live.keys());
        // NOTE S-final3: the sidebar update banner's flags follow the updater snapshot.
        aiden_feature_settings::update_banner::sync_update_banner(self);
        self.sync_draft_rows();
        self.sync_chat_row_states();
        // NOTE R-browser: chat links route through the Environment browser surface like React's
        // `LinkOpenerProvider` (workspace, folder, chat, surface, onboarding blocker, preference).
        self.sync_link_opener_context();
        // NOTE O-browser6: BrowserSettings' profile-name / default-size fields follow the state.
        self.sync_browser_settings_fields();
        crate::dock_badge::sync_inbox(self);
        self.sync_bot_inbox_rows();
        self.expand_active_workspaces(open.as_deref());
        self.sidebar.open_chat =
            open.clone().or_else(|| matches!(self.route(), Route::Home).then(|| self.draft_id.clone()));
        self.sidebar.new_agent_disabled = self.turns.append_reconciliation_required;
        self.sidebar.pathname = path;
        self.sidebar.now = now as f64;
        // Top bar.
        self.top = match &open {
            Some(id) => {
                let chat = self.sidebar.chats.iter().find(|c| c.id == *id);
                let workspace = chat.and_then(|c| self.workspaces.iter().find(|w| w.id == c.workspace_id));
                TopBarData {
                    chat_id: Some(id.clone()),
                    title: chat.map_or_else(|| "New chat".to_owned(), |c| c.title.clone()),
                    persisted: chat.is_some(),
                    workspace: workspace.map(|w| ChipData {
                        name: w.name.clone(),
                        folder_path: w.folder_path.clone(),
                        access: true,
                        git: None,
                        no_workspace: w.no_workspace,
                    }),
                }
            }
            None => {
                let workspace = crate::hosts::active_workspace(self);
                TopBarData {
                    chat_id: None,
                    title: "New agent".to_owned(),
                    persisted: false,
                    workspace: workspace.map(|w| ChipData {
                        name: w.name.clone(),
                        folder_path: w.folder_path.clone(),
                        access: true,
                        git: None,
                        no_workspace: w.no_workspace,
                    }),
                }
            }
        };
        // `ToolbarPresenceScopeContext`: the workspace tool strip's presence scope follows the
        // open chat, so a chat switch lands the next chat's tools at once while a mid-chat
        // availability change still slides. A signature change on the same chat arms the slide;
        // a scope switch resets it, even when both land in the same sync.
        let chat_changed = self.shell.top_bar_tools_chat.as_deref() != open.as_deref();
        if chat_changed {
            self.shell.top_bar_tools_chat = open.clone();
            self.shell.top_bar_animate_tools = false;
        }
        if let Some(tools) = self.top_bar_tools() {
            let signature = (tools.has_workspace, tools.has_folder, tools.has_folder_access, tools.is_repo);
            if self.shell.top_bar_tools_signature != Some(signature) {
                let presented = self.shell.top_bar_tools_signature.is_some();
                if presented && !chat_changed {
                    self.shell.top_bar_animate_tools = true;
                }
                self.shell.top_bar_tools_signature = Some(signature);
            }
        }
        self.sync_environment_ui();
        crate::github_pr::sync_sidebar_pull_requests(self);
        crate::child_chats::sync_open_chat(self);
        self.sync_subagents_owner();
        // NOTE R-subcore: persisted subagent history comes back when its chat opens.
        self.restore_persisted_subagent_runs();
        self.maybe_discover_external_editors();
        // Transcript.
        let chat_id = self.composer_chat_id();
        // The transcript is read from disk when the open chat changes; everything else that
        // changes it (a send, a settled turn, Try again) reloads explicitly. A resize, an
        // appearance change or a retry tick never re-reads and re-parses the chat file.
        if self.transcript.chat_id != chat_id {
            self.transcript.chat_id.clone_from(&chat_id);
            self.reload_transcript();
            crate::workspace_folder::refresh_for_open_chat(self);
        }
        crate::tts::sync_transcript(self);
        crate::providers::codex_sign_in::track_surface(self);
        crate::workspace_folder::refresh_composer_branch(self);
        let image_recovery = crate::turns::recovery::image_recovery_state(self, &chat_id);
        let reconciliation_required = crate::turns::recovery::is_append_reconciliation_required(self, &chat_id);
        let persisted_failure = self.transcript.messages.last().is_some_and(|m| m.provider_failure.is_some());
        self.transcript.error = if persisted_failure {
            None
        } else {
            self.turns.turn_errors.get(&chat_id).cloned().or_else(|| {
                if image_recovery.unavailable {
                    Some(crate::turns::recovery::VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE.to_owned())
                } else if image_recovery.pending {
                    Some(crate::turns::recovery::IMAGE_RECOVERY_PENDING_TRANSCRIPT_MESSAGE.to_owned())
                } else {
                    None
                }
            })
        };
        let live = self.turns.live.get(&chat_id);
        self.transcript.streaming_text = live.map(|l| l.text.clone());
        self.transcript.streaming_reasoning = live.filter(|l| !l.reasoning.is_empty()).map(|l| l.reasoning.clone());
        self.transcript.streaming_artifacts = live.map(|l| l.displayed_images.clone()).unwrap_or_default();
        self.transcript.streaming_artifact_placements =
            if live.is_some() { self.services.extensions.live_image_placements(&chat_id) } else { Default::default() };
        // Generative UI (R-genui): the running turn's presented visuals draw live, and a visual's
        // confirmed follow-up offers "Add to draft" while a reply runs.
        let live_visuals =
            if live.is_some() { self.services.extensions.live_visuals(&chat_id) } else { Default::default() };
        self.transcript.streaming_ui_visuals = live_visuals.ui;
        self.transcript.streaming_html_artifacts = live_visuals.html;
        self.transcript.streaming_html_placements = live_visuals.placements;
        self.transcript.streaming_wide_visuals = live_visuals.wide;
        self.transcript.visual_follow_up_busy = live.is_some();
        self.transcript.timeline = live
            .and_then(|l| l.live_timeline.clone())
            .or_else(|| self.turns.manual_compacting.get(&chat_id).and_then(Clone::clone));
        self.transcript.stream_complete = false;
        self.transcript.work_details = match self.appearance.work_details {
            aiden_theme::WorkDetails::Compact => aiden_transcript_core::work_details::WorkDetailsMode::Compact,
            aiden_theme::WorkDetails::Standard => aiden_transcript_core::work_details::WorkDetailsMode::Standard,
            aiden_theme::WorkDetails::Detailed => aiden_transcript_core::work_details::WorkDetailsMode::Detailed,
            aiden_theme::WorkDetails::Verbose => aiden_transcript_core::work_details::WorkDetailsMode::Verbose,
        };
        self.transcript.retain_latest_work_details =
            self.appearance.work_details_collapse_timing == aiden_theme::CollapseTiming::NextInput;
        let is_open_persisted = self.open_chat_id() == Some(chat_id.as_str());
        self.transcript.can_fork = is_open_persisted;
        self.transcript.can_fork_with_summary = is_open_persisted;
        // TS chat-pane `forkDisabledReason`: busy, then reload, then visual-artifact recovery.
        self.transcript.fork_busy_reason = if live.is_some() || self.approvals.pending.is_some() {
            Some("Finish the current response or approval before forking".to_owned())
        } else if reconciliation_required {
            Some("Reload Aiden before forking this chat".to_owned())
        } else if image_recovery.pending || image_recovery.unavailable {
            Some("Recover this chat's visual artifacts before forking".to_owned())
        } else {
            None
        };
        // Read once, so the Resume card and the question that replaces it never show together.
        let recovered_question =
            is_open_persisted.then(|| crate::turns::interrupted::recovered_question_for_chat(self, &chat_id)).flatten();
        self.transcript.interrupted = if is_open_persisted
            && live.is_none()
            && crate::turns::interrupted::is_chat_reply_interrupted(&self.services.effects, &chat_id)
            // A question from before the restart takes the Resume card's place.
            && recovered_question.is_none()
        {
            // TS chat-pane: the saved approvals the reply was waiting on are named on the card.
            let approval_summaries = crate::turns::interrupted::saved_waits_for_chat(self, &chat_id)
                .into_iter()
                .filter_map(|wait| match wait {
                    aiden_chat_orchestration::interrupted_wait::InterruptedWait::Approval { summary, .. } => {
                        Some(summary)
                    }
                    aiden_chat_orchestration::interrupted_wait::InterruptedWait::Question { .. } => None,
                })
                .collect();
            Some(aiden_feature_transcript::InterruptedReply {
                approval_summaries,
                busy: self.transcript.interrupted.as_ref().is_some_and(|i| i.busy),
            })
        } else {
            None
        };
        // `resolveAgentActivity`: the live edge's one line (Preparing, Thinking, Trying again…).
        self.transcript.agent_activity = live.and_then(|l| {
            let usage_limit_wait = l.usage_limit_wait.as_ref().map(|wait| {
                let label = aiden_limits::usage_limits::usage_limit_wait_label(
                    &wait.provider_label,
                    wait.next_try_at,
                    wait.trying,
                    now,
                    &crate::turns::limits::IanaLocalZone::system(),
                );
                aiden_transcript_core::activity::UsageLimitWait {
                    trying: wait.trying,
                    next_try_at: wait.next_try_at,
                    label,
                }
            });
            aiden_transcript_core::activity::resolve_agent_activity(
                &aiden_transcript_core::activity::AgentActivityInput {
                    is_starting: !l.received,
                    is_stopping: l.stopping,
                    is_model_loading: l.model_loading,
                    streaming_text: Some(l.text.clone()),
                    text_streaming: l.text_streaming(now as f64) && l.retry.is_none(),
                    pending_approval: self.approvals.pending.is_some(),
                    tool_activity: l.tool_activity.clone(),
                    usage_limit_wait,
                    model_call_retry: l.retry,
                    now: now as f64,
                },
            )
        });
        self.composer_snap.spending = if is_open_persisted {
            use aiden_generation_core::contracts::SpendingState as State;
            let requests = aiden_limits::spending_requests::SpendingRequests(&self.services.limits.spending);
            requests.status("chat", &chat_id).ok().flatten().map(|view| aiden_feature_composer::SpendingStatus {
                bot_name: None,
                bot: false,
                period: view.period.clone(),
                limit_usd: view.limit_usd,
                extra_usd: view.extra_usd,
                spent_usd: view.spent_usd,
                state: match view.state {
                    State::Under => aiden_feature_composer::SpendingState::Under,
                    State::Nearing => aiden_feature_composer::SpendingState::Nearing,
                    State::Reached => aiden_feature_composer::SpendingState::Reached,
                },
            })
        } else {
            None
        };
        // Composer.
        let busy = live.is_some();
        self.composer_snap.stopping = live.is_some_and(|l| l.stopping);
        self.composer_snap.steer_available = live.is_some_and(|l| !l.stopping);
        // A manual compaction keeps the chat busy for sending (Queue) and shows its status row.
        let compacting = self.turns.manual_compacting.contains_key(&chat_id);
        if let Some(actions) = self.transcript.failure_actions.as_mut() {
            actions.busy = busy || compacting;
        }
        self.refresh_transcript_find_rev();
        crate::turns::queue::track_composer(self, &chat_id);
        self.composer_snap.queued = self.queue.rows(&chat_id);
        self.composer_snap.context = self.project_composer_context(&chat_id, now);
        self.composer_snap.show_context_meter =
            self.appearance.show_composer_context_usage && self.composer_snap.context.is_some();
        self.composer_snap.chat_id = chat_id.clone();
        if let Some(live_prompt) = self.turns.pending_questions.get(&chat_id).cloned() {
            self.turns.recovered_question_waits.remove(&chat_id);
            self.composer_snap.question = Some(live_prompt);
            self.composer_snap.expiry = None;
        } else if !busy && let Some((wait_id, recovered_prompt)) = recovered_question {
            self.turns.recovered_question_waits.insert(chat_id.clone(), wait_id);
            self.composer_snap.question = Some(recovered_prompt);
            self.composer_snap.expiry = Some(aiden_feature_composer::ExpiryState::Restarted);
        } else {
            self.turns.recovered_question_waits.remove(&chat_id);
            self.composer_snap.question = None;
            self.composer_snap.expiry = None;
        }
        if let Some(prompt) = self.composer_snap.question.as_ref() {
            if self.composer.question.prompt_id != prompt.prompt_id {
                self.composer.question = aiden_feature_composer::QuestionState::for_prompt(prompt);
            }
            if self.turns.recovered_question_waits.contains_key(&chat_id) {
                self.composer.question.submitting = self.turns.recovered_answer_sending.contains(&chat_id);
            }
            self.composer_snap.question_ms_left = prompt
                .expires_at
                .as_deref()
                .and_then(crate::turns::interrupted::parse_rfc3339_utc_ms)
                .map(|deadline| (deadline - now).max(0))
                .filter(|&ms| ms > 0);
        } else {
            self.composer_snap.question_ms_left = None;
        }
        self.composer_snap.todo = self.turns.todos.get(&chat_id).cloned();
        self.composer_snap.has_messages = !self.transcript.messages.is_empty() || busy;
        self.composer_snap.compacting = compacting;
        self.composer_snap.session_command_status =
            self.chat_copy_export.export_active.then(|| crate::chat_copy_export::EXPORTING_CHAT_STATUS.to_owned());
        let compaction_run = self.turns.compaction_runs.get(&chat_id);
        if let Some(engine) = compaction_run.and_then(|run| run.engine) {
            let label = aiden_generation_core::compaction::compaction_engine_label(engine);
            self.composer_snap.session_command_status = Some(if self.expired_cache.is_automatic(&chat_id) {
                crate::prompt_cache::automatic_compaction_status(engine)
            } else {
                format!("Compacting with {label}…")
            });
        }
        self.composer_snap.queue_during_compaction = compacting;
        self.composer_snap.can_cancel_compaction = compaction_run.is_some();
        self.composer_snap.is_generating = busy || compacting;
        // `workspaceChangeBusyReason`: no draft is retargeted while it is being sent.
        let sending_draft = self.open_chat_id().is_none()
            && self.worktree_sends.sends.contains_key(&self.draft_id.to_ascii_lowercase());
        self.composer_snap.workspace_busy_reason =
            aiden_feature_composer::workspace_menu::workspace_change_busy_reason(
                sending_draft,
                busy || compacting,
                self.environment_ui.git_busy,
            )
            .map(str::to_owned);
        self.composer_snap.workspaces = self.workspaces.clone();
        self.composer_snap.busy_mode = self.turns.busy_mode;
        let model_ready = !self.providers.selection.model.is_empty();
        let chat_readiness_message = if reconciliation_required {
            Some(crate::turns::recovery::APPEND_RECONCILIATION_COMPOSER.to_owned())
        } else if image_recovery.unavailable {
            Some(crate::turns::recovery::VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE.to_owned())
        } else if image_recovery.pending {
            Some(crate::turns::recovery::IMAGE_RECOVERY_PENDING_COMPOSER_MESSAGE.to_owned())
        } else {
            None
        };
        self.composer_snap.ready = model_ready && !reconciliation_required && !image_recovery.blocked();
        // NOTE O-browser5a: `visionSupported === false` (grabbed element chips say so).
        self.composer_snap.text_only_model = crate::browser_grab::text_only_model(self);
        // `modelReadinessMessage` (chat-pane.tsx).
        self.composer_snap.readiness_message = chat_readiness_message.clone().or_else(|| {
            (!model_ready).then(|| if self.providers.loaded { CHOOSE_MODEL } else { "Loading chat models…" }.to_owned())
        });
        self.composer_snap.readiness_settings_section =
            (chat_readiness_message.is_none() && !model_ready && self.providers.loaded).then(|| "providers".to_owned());
        let mut activity: Vec<(String, i64)> = Vec::new();
        for c in &self.sidebar.chats {
            let at = c.last_activity_at as i64;
            match activity.iter_mut().find(|(w, _)| *w == c.workspace_id) {
                Some(entry) => entry.1 = entry.1.max(at),
                None => activity.push((c.workspace_id.clone(), at)),
            }
        }
        self.composer_snap.activity = activity;
        if tokio::runtime::Handle::try_current().is_err() {
            crate::artifacts_ui::sync_artifacts(self);
        }
        self.sync_design_mode_state(open.as_deref());
        // NOTE O-peers2: a remote chat's composer follows its host (question, readiness).
        crate::peers::sync_remote_composer(self);
        crate::remote_chat::sync_composer(self);
        // Last: a return compacts only when everything above says the chat is idle.
        if tokio::runtime::Handle::try_current().is_err() {
            self.sync_expired_cache_return();
        }
    }

    /// Whether Design Mode is enabled for this launch (`AIDEN_DESIGN_MODE != "0"`).
    pub fn design_mode_enabled(&self) -> bool {
        self.services.design.design_mode_enabled()
    }

    /// Whether Design Mode live apps & `DESIGN.md` are enabled (`AIDEN_DESIGN_LIVE != "0"`).
    pub fn design_live_enabled(&self) -> bool {
        self.services.design.design_live_enabled()
    }

    /// Whether Create Images Studio is enabled (`AIDEN_EXPERIMENTAL_CREATE_IMAGES == "1"`).
    pub fn create_images_enabled(&self) -> bool {
        self.services.design.create_images_enabled()
    }

    /// Reconciles crash-interrupted chat deletions from the durable subagent deletion journal
    /// across design canvases (`recover_deleted_chat_canvas` + `reconcile_pending_chat_deletions`).
    pub(crate) fn reconcile_pending_design_chat_deletions(&self) {
        let journal =
            crate::subagents_core::DesktopSubagentDeletionJournal::new(Arc::clone(&self.services.subagents_core));
        let recovery = self.services.design.deleted_chat_recovery_for_store(Arc::clone(&self.services.chats), |err| {
            eprintln!("aiden: design: startup canvas recovery failed ({err})");
        });
        if let Err(err) = aiden_chats::application::reconcile_pending_chat_deletions(&journal, |chat_id| {
            aiden_chats::application::design::recover_deleted_chat_canvas(&recovery, chat_id)
        }) {
            eprintln!("aiden: design: pending chat deletion reconciliation failed ({err})");
        }
    }

    /// Builds a `Send + Sync` closure that toggles Design Mode for a chat through the canonical
    /// [`ChatApplicationService::set_design_mode`] path (handling workspace validation, entry page
    /// placement, decline reset, grant revocation, and `DESIGN.md` watch cleanup).
    pub(crate) fn make_design_mode_change_fn(&self) -> crate::design::DesignModeChangeFn {
        let chat_app = self.chat_application();
        let ui = self.services.ui.clone();
        let design_rt = Arc::clone(&self.services.design);
        Arc::new(move |chat_id: &str, enabled: bool| {
            if enabled && !design_rt.design_mode_enabled() {
                return Err("Design mode is disabled.".to_owned());
            }
            let options = aiden_chats::application::SetDesignModeOptions {
                mutation: aiden_chats::application::ChatMutationOptions {
                    reject_feature_owned: true,
                    ..Default::default()
                },
                await_entry: false,
            };
            chat_app.set_design_mode(chat_id, enabled, &options)?;
            design_rt.set_chat_design_mode(chat_id, enabled);
            ui.send(UiEvent::App(AppEvent::DesignModeChanged { chat_id: chat_id.to_owned(), enabled }));
            Ok(())
        })
    }

    /// Builds the consent-card callback that enters Design Mode through [`ChatApplicationService::set_design_mode`].
    pub(crate) fn make_design_mode_consent_enter_fn(&self) -> DesignModeConsentEnterFn {
        let on_change = self.make_design_mode_change_fn();
        let design_rt = Arc::clone(&self.services.design);
        Arc::new(move |chat_id: &str| {
            on_change(chat_id, true)?;
            design_rt.design_mode_entered(chat_id);
            Ok(())
        })
    }

    /// Whether Design Mode is currently active for the open chat.
    pub fn is_open_chat_design_mode_on(&self) -> bool {
        self.design_mode_enabled() && self.open_chat_id().is_some_and(|id| self.design_pane.is_design_mode_on(id))
    }

    /// Turns Design Mode on or off for `chat_id`, persisting via [`ChatApplicationService::set_design_mode`]
    /// and updating `design_pane` + `DesktopDesignRuntime`.
    pub fn set_chat_design_mode(
        &mut self,
        chat_id: &str,
        enabled: bool,
        source: aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource,
    ) -> bool {
        if enabled && !self.design_mode_enabled() {
            return false;
        }
        let service = self.chat_application();
        let was_on = self
            .services
            .chats
            .get_meta(chat_id)
            .ok()
            .flatten()
            .is_some_and(|m| m.get("designMode") == Some(&Value::Bool(true)));
        let options = aiden_chats::application::SetDesignModeOptions {
            mutation: aiden_chats::application::ChatMutationOptions {
                reject_feature_owned: true,
                ..Default::default()
            },
            await_entry: false,
        };
        match service.set_design_mode(chat_id, enabled, &options) {
            Ok(_) => {
                if enabled != was_on {
                    report_design_mode_change(enabled, source);
                }
                if enabled && !was_on {
                    self.design_layout.note_entry(chat_id, source);
                    self.services.wake.wake();
                }
                self.services.design.set_chat_design_mode(chat_id, enabled);
                if let Some(save_id) = self.design_pane.set_design_mode(chat_id, enabled, source) {
                    let meta = self.design_pane.mode_store.chat(chat_id).cloned();
                    self.design_pane.mode_store.settle_save(
                        save_id,
                        aiden_feature_design_mode::app_chrome::design_mode::DesignModeSaveOutcome::Saved(meta),
                    );
                } else {
                    self.design_pane.mode_store.apply_broadcast(chat_id, enabled);
                }
                if enabled && self.open_chat_id() == Some(chat_id) {
                    let ws_id = crate::workspaces::chat_workspace_id(self, chat_id)
                        .unwrap_or_else(|| aiden_chats::store::DEFAULT_WORKSPACE_ID.to_owned());
                    let ws_path = self
                        .workspaces
                        .iter()
                        .find(|w| w.id == ws_id)
                        .and_then(|w| w.folder_path.as_deref())
                        .filter(|p| !p.is_empty())
                        .map(std::path::PathBuf::from);
                    if !self.design_pane.is_mounted_for(chat_id, &ws_id) {
                        self.design_pane.open_for_chat(chat_id, Some(&ws_id), ws_path.as_deref());
                    }
                    self.design_pane.shell.sync_effects();
                }
                self.sync();
                if enabled && !was_on {
                    self.services.design.design_mode_entered(chat_id);
                }
                true
            }
            Err(err) => {
                self.toast_error_now(&err, None);
                false
            }
        }
    }

    /// Toggles Design Mode on the open chat (`⇧⌘L`, top-bar button, or command palette).
    pub fn toggle_open_chat_design_mode(
        &mut self,
        source: aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource,
    ) -> bool {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return false;
        };
        let next = !self.design_pane.is_design_mode_on(&chat_id);
        self.set_chat_design_mode(&chat_id, next, source)
    }

    fn sync_design_mode_state(&mut self, open_chat_id: Option<&str>) {
        use aiden_design_canvas::canvas_tools::handlers::DesignWorkspacePermission;
        use aiden_feature_design_mode::app_chrome::design_mode::{ChatDesignMeta, WorkspaceDesignMeta};
        let ws_entries: Vec<(WorkspaceDesignMeta, DesignWorkspacePermission)> = self
            .workspaces
            .iter()
            .map(|w| {
                let perm = crate::design::design_workspace_permission(Some(&self.workspace_permission_for(&w.id)));
                (
                    WorkspaceDesignMeta {
                        id: w.id.clone(),
                        name: w.name.clone(),
                        folder_path: w.folder_path.clone(),
                        no_workspace: w.no_workspace,
                    },
                    perm,
                )
            })
            .collect();
        self.design_pane.sync_workspaces_with_permissions(ws_entries);

        let prev_design_mode = self.transcript.design_mode.clone();
        let Some(chat_id) = open_chat_id else {
            self.transcript.design_mode = None;
            self.transcript.design_canvas_view_size = None;
            if prev_design_mode.is_some() {
                self.bump_transcript_find_rev();
            }
            self.sync_design_workbench_suspension();
            return;
        };
        if !self.design_mode_enabled() {
            self.transcript.design_mode = None;
            self.transcript.design_canvas_view_size = None;
            if prev_design_mode.is_some() {
                self.bump_transcript_find_rev();
            }
            self.sync_design_workbench_suspension();
            return;
        }
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        if let Some(ref m) = meta {
            let ws_id = aiden_chats::application::persisted_chat_workspace_id(m);
            let title = m.get("title").and_then(Value::as_str).unwrap_or("New chat").to_owned();
            let bot_id = m.get("botId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let owner_kind = m.get("owner").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let design_mode = (m.get("designMode") == Some(&Value::Bool(true))).then_some(true);
            self.design_pane.sync_chat_meta(ChatDesignMeta {
                id: chat_id.to_owned(),
                title,
                workspace_id: Some(ws_id.clone()),
                bot_id,
                owner_kind,
                design_mode,
            });
            let ws_path = self
                .workspaces
                .iter()
                .find(|w| w.id == ws_id)
                .and_then(|w| w.folder_path.as_deref())
                .filter(|p| !p.is_empty())
                .map(std::path::PathBuf::from);
            if !self.design_pane.is_mounted_for(chat_id, &ws_id) {
                self.design_pane.open_for_chat(chat_id, Some(&ws_id), ws_path.as_deref());
            }
        }
        self.transcript.design_mode = self
            .design_pane
            .mode_store
            .controls(Some(chat_id))
            .map(|c| aiden_feature_transcript::host::DesignModeControls { chat_id: c.chat_id, on: c.on });
        if self.transcript.design_mode != prev_design_mode {
            self.bump_transcript_find_rev();
        }
        self.transcript.design_canvas_view_size = self
            .design_pane
            .view_state
            .as_ref()
            .and_then(|v| v.view_size)
            .map(|vs| aiden_feature_transcript::host::DesignCanvasViewSize { w: vs.w as u32, h: vs.h as u32 });
        self.sync_design_workbench_suspension();
    }

    /// The window's size now.
    pub fn viewport(&self) -> (f32, f32) {
        self.viewport
    }

    /// The view saw the root laid out at `size`; a change is applied on the next poll.
    pub fn observe_viewport(&self, size: (f32, f32)) {
        if self.viewport_seen.replace(Some(size)) != Some(size) && size != self.viewport {
            self.services.wake.wake();
        }
    }

    /// The window resized: the shell (sidebar auto-collapse), Settings, onboarding and the
    /// toaster lay out at the new size.
    pub fn set_viewport(&mut self, size: (f32, f32), tx: &mut rune::Tx) {
        if size == self.viewport {
            return;
        }
        self.viewport = size;
        self.composer.viewport = [size.0, size.1];
        self.services.design.set_window_viewport(size.0.max(0.0) as u32, size.1.max(0.0) as u32);
        aiden_shell::split::set_viewport(self, size, tx);
        aiden_feature_settings::shell::set_viewport(self, size.0, tx);
        crate::design::layout::window_resized(self);
        self.sync_window_controls("resize", tx);
    }

    /// Bumps [`Self::transcript_find_rev`] whenever transcript-visible content or state changes so
    /// Find-in-chat can invalidate in O(1) without walking `transcript.messages` on every tick.
    pub fn bump_transcript_find_rev(&mut self) {
        self.transcript_find_rev = self.transcript_find_rev.wrapping_add(1);
    }

    /// Computes an O(1)-in-`messages.len()` digest of the non-`messages` live/overlay fields on
    /// [`Self::transcript`] that [`Self::sync`] updates every tick.
    fn compute_transcript_live_digest(&self) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut h = DefaultHasher::new();
        let snap = &self.transcript;
        snap.chat_id.hash(&mut h);
        self.chat_load_failed.hash(&mut h);
        snap.error.hash(&mut h);
        snap.streaming_text.hash(&mut h);
        snap.streaming_reasoning.hash(&mut h);
        snap.streaming_artifacts.len().hash(&mut h);
        for a in &snap.streaming_artifacts {
            a.id.hash(&mut h);
            a.name.hash(&mut h);
        }
        snap.streaming_artifact_placements.len().hash(&mut h);
        snap.streaming_ui_visuals.len().hash(&mut h);
        for v in &snap.streaming_ui_visuals {
            v.id.hash(&mut h);
        }
        snap.streaming_html_artifacts.len().hash(&mut h);
        for v in &snap.streaming_html_artifacts {
            v.id.hash(&mut h);
            v.title.hash(&mut h);
        }
        snap.visual_follow_up_busy.hash(&mut h);
        if let Some(tl) = &snap.timeline {
            1u8.hash(&mut h);
            std::mem::discriminant(&tl.status).hash(&mut h);
            tl.claim_check.is_some().hash(&mut h);
            tl.steps.len().hash(&mut h);
            for step in &tl.steps {
                match step {
                    aiden_protocol::AgentStep::Tool(t) => {
                        0u8.hash(&mut h);
                        t.id.hash(&mut h);
                        t.tool_name.hash(&mut h);
                        t.label.hash(&mut h);
                        t.target.hash(&mut h);
                        std::mem::discriminant(&t.status).hash(&mut h);
                        t.finished_at.is_some().hash(&mut h);
                        t.detail.hash(&mut h);
                    }
                    aiden_protocol::AgentStep::Thinking(t) => {
                        1u8.hash(&mut h);
                        t.id.hash(&mut h);
                        t.finished_at.is_some().hash(&mut h);
                        t.duration_ms.map(f64::to_bits).hash(&mut h);
                    }
                }
            }
        } else {
            0u8.hash(&mut h);
        }
        snap.stream_complete.hash(&mut h);
        snap.persisted_handoff_message_id.hash(&mut h);
        std::mem::discriminant(&snap.work_details).hash(&mut h);
        snap.retain_latest_work_details.hash(&mut h);
        snap.can_fork.hash(&mut h);
        snap.can_fork_with_summary.hash(&mut h);
        snap.fork_busy_reason.hash(&mut h);
        snap.lead_chat_label.hash(&mut h);
        if let Some(int) = &snap.interrupted {
            1u8.hash(&mut h);
            int.busy.hash(&mut h);
            int.approval_summaries.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        if let Some(act) = &snap.agent_activity {
            1u8.hash(&mut h);
            std::mem::discriminant(&act.phase).hash(&mut h);
            act.label.hash(&mut h);
            act.can_retry_now.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        if let Some(fa) = &snap.failure_actions {
            1u8.hash(&mut h);
            fa.message_id.hash(&mut h);
            fa.busy.hash(&mut h);
            fa.switch_model.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        snap.read_aloud.as_ref().map(|ra| (&ra.message_id, std::mem::discriminant(&ra.phase))).hash(&mut h);
        snap.subagents_enabled.hash(&mut h);
        snap.live_subagents.len().hash(&mut h);
        snap.background_subagents.len().hash(&mut h);
        snap.keep_visual_chat_id.hash(&mut h);
        snap.design_mode.as_ref().map(|d| (&d.chat_id, d.on)).hash(&mut h);
        h.finish()
    }

    fn refresh_transcript_find_rev(&mut self) {
        let digest = self.compute_transcript_live_digest();
        if digest != self.transcript_live_digest {
            self.transcript_live_digest = digest;
            self.bump_transcript_find_rev();
        }
    }

    /// Re-reads the open chat into the transcript. A chat that is not stored yet (a draft) is
    /// empty; a chat that cannot be read sets [`App::chat_load_failed`].
    pub fn reload_transcript(&mut self) {
        let chat_id = self.transcript.chat_id.clone();
        let loaded = match self.services.chats.get_with_image_references(&chat_id) {
            Ok(chat) => Ok(chat.map(|c| {
                let summary = c
                    .get("forkedFrom")
                    .and_then(|f| f.get("summary"))
                    .and_then(crate::chat_copy_export::summary_from_json);
                (aiden_chats::renderer::chat_for_renderer(&c), summary)
            })),
            Err(aiden_chats::store::ChatStoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        };
        match loaded {
            Ok(chat_and_summary) => {
                let (chat, summary) = match chat_and_summary {
                    Some((c, s)) => (Some(c), s),
                    None => (None, None),
                };
                let raw = chat
                    .as_ref()
                    .and_then(|c| c.get("messages"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                self.chat_load_failed = false;
                self.open_chat_fork_summary = summary;
                self.transcript.messages = raw.iter().filter_map(stored_message).collect();
                self.transcript.lead_chat_label = chat
                    .as_ref()
                    .and_then(|c| c.get("startedBy"))
                    .and_then(|lineage| crate::chat_lead::ChatLeadName::of(self, lineage))
                    .map(|lead| aiden_shell::host::from_lead_label(lead.lead()));
            }
            Err(_) => {
                self.chat_load_failed = true;
                self.open_chat_fork_summary = None;
                self.transcript.messages = Vec::new();
            }
        }
        // `ProviderFailureCallout` offers its action on the latest failed reply only.
        self.transcript.failure_actions =
            self.transcript.messages.last().filter(|m| m.provider_failure.is_some()).map(|m| {
                aiden_feature_transcript::host::FailureActions {
                    message_id: m.id.clone(),
                    busy: self.turns.live.contains_key(&chat_id) || self.turns.manual_compacting.contains_key(&chat_id),
                    switch_model: true,
                }
            });
        self.sync_subagents_transcript_snapshot();
        self.bump_transcript_find_rev();
    }

    /// "Try again" on the load-error state: read the chat again.
    pub fn retry_chat_load(&mut self) {
        self.reload_transcript();
        self.sync();
    }

    /// The stored messages of `chat_id` as raw JSON (empty when the chat is not stored yet).
    pub(crate) fn read_chat_messages(&self, chat_id: &str) -> Result<Vec<Value>, String> {
        let chat = match self.services.chats.get(chat_id) {
            Ok(chat) => chat,
            // A profile with no `chats/` yet holds no chat: that is a draft, not a failure.
            Err(aiden_chats::store::ChatStoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        Ok(chat.as_ref().and_then(|c| c.get("messages")).and_then(Value::as_array).cloned().unwrap_or_default())
    }

    // ---------------------------------------------------------------------------------------
    // Navigation.

    /// Pushes `route` (replacing forward history) and rebuilds.
    pub fn navigate(&mut self, route: Route) {
        if let Route::NotFound { pathname } = &route
            && let Some(bot_id) = pathname.strip_prefix("/__bot-mark-read/")
            && !bot_id.is_empty()
        {
            self.bots_ui.mark_bot_reply_seen(bot_id);
            self.sync();
            let _ = aiden_shell::sidebar::sync_inbox_view(self);
            return;
        }
        // Retired surfaces (`/design`, `/design/*`) always redirect to the chat home with a
        // replacing redirect; `/images` and `/images/*` open only when `AIDEN_EXPERIMENTAL_CREATE_IMAGES=1`.
        let route = match route {
            Route::Retired => Route::Home,
            Route::Studio { feature: aiden_keymap::StudioFeature::CreateImages, pathname }
                if self.create_images_enabled() =>
            {
                Route::Studio { feature: aiden_keymap::StudioFeature::CreateImages, pathname }
            }
            Route::Studio { .. } => Route::Home,
            other => other,
        };
        // A deleted chat is never reopened by a late navigation (`isChatCacheDeleted`).
        let route = match route {
            Route::Chat { chat_id } if self.is_chat_deleted(&chat_id) => Route::Home,
            route => route,
        };
        // An open image workflow saves its last edit first, and then goes on by itself.
        if crate::create_images::holds_navigation(self, &route, false) {
            return;
        }
        self.navigate_unguarded(route);
    }

    /// Whether the current history entry carries an explicit Bot-list ask (`aidenBotList`).
    pub(crate) fn bot_list_requested(&self) -> bool {
        self.bot_list_history.get(self.history_index).copied().unwrap_or(false)
    }

    /// Explicit ask for the Bot list (e.g. clicking "Bots" in the workspace/Inbox sidebar;
    /// `botListLocation` in `renderer/lib/bot-routes.ts`).
    pub fn navigate_to_bot_list(&mut self) {
        let route = Route::NotFound { pathname: crate::bots::ui::BOTS_PATH.to_owned() };
        if crate::create_images::holds_navigation(self, &route, false) {
            return;
        }
        if *self.route() == route {
            if let Some(flag) = self.bot_list_history.get_mut(self.history_index) {
                *flag = true;
            }
            self.after_navigation();
            return;
        }
        self.push_route_to_history_with_bot_list(route, true);
        self.after_navigation();
    }

    /// [`Self::navigate`] once nothing holds the page that is open.
    pub(crate) fn navigate_unguarded(&mut self, route: Route) {
        if *self.route() == route {
            return;
        }
        self.push_route_to_history(route);
        self.after_navigation();
    }

    /// Goes to `route` leaving no step for Back.
    pub(crate) fn replace_route(&mut self, route: Route) {
        if !crate::create_images::holds_navigation(self, &route, true) {
            self.replace_route_unguarded(route);
        }
    }

    pub(crate) fn replace_route_unguarded(&mut self, route: Route) {
        self.replace_route_in_history(route);
        self.after_navigation();
    }

    /// Back (`-1`) or forward (`1`).
    pub fn traverse_history(&mut self, direction: i32) {
        if !crate::create_images::holds_step(self, direction) {
            self.traverse_guarded_history(direction);
        }
    }

    pub(crate) fn after_navigation(&mut self) {
        let path = self.route().path();
        self.bots_ui.sidebar_bot_list_requested = self.bot_list_requested();
        match crate::bots::ui::parse_bots_route(&path) {
            Some(crate::bots::ui::DesktopBotsRoute::Home) => {
                self.bots_ui.bots_home_entered_at_ms = Some(self.now());
            }
            Some(crate::bots::ui::DesktopBotsRoute::Bot { bot_id }) => {
                self.bots_ui.bots_home_entered_at_ms = None;
                let bot = self.services.bots.get_bot(&bot_id).ok().flatten();
                self.bots_ui.open_bot(bot.as_ref(), &bot_id);
                let now = self.now();
                self.bots_ui.chat_pane.on_mount(now);
                self.services.bots.watch_bot(&bot_id);
            }
            Some(_) => {
                self.bots_ui.bots_home_entered_at_ms = None;
            }
            None => {
                self.bots_ui.bots_home_entered_at_ms = None;
            }
        }
        if let Route::Settings { section } = self.route().clone() {
            self.withdraw_pending_questions_on_unmount();
            self.adopt_chat_sidebar();
            crate::hosts::approval_rules::refresh_cache(self);
            if let Some(requested) = section.as_deref().and_then(aiden_settings_core::section::parse_settings_section) {
                let capabilities = aiden_feature_settings::SettingsHost::settings_capabilities(self);
                let resolved = aiden_settings_core::section::resolve_settings_section(Some(requested), &capabilities);
                let location = aiden_settings_core::section::settings_location(resolved, true, self.now());
                self.settings_ui.section = resolved;
                self.settings_ui.anchor = location.anchor;
                self.settings_ui.open_select = None;
            }
            if self.settings_ui.section == aiden_settings_core::SettingsSection::Providers {
                crate::foundation_models::check_status(self);
                aiden_feature_providers::codex::refresh_status(self);
            }
        }
        if matches!(self.route(), Route::Home) && self.services.chats.get(&self.draft_id).ok().flatten().is_some() {
            self.draft_id = self.env.ids.uuid();
            self.sync_current_draft(None);
        }
        crate::create_images::sync_route(self);
        crate::workspaces::sync_active_workspace_for_open_chat(self);
        self.sync_environment_navigation();
        self.sync_browser_for_active_chat();
        self.sync_subagents_owner();
        // NOTE R-sched-A2: the Scheduled view reads the workspaces, connectors and providers.
        if matches!(self.route(), Route::NotFound { pathname } if pathname == crate::hosts::scheduled::SCHEDULED_PATH) {
            crate::hosts::scheduled::sync_scheduled_view_inputs(self);
            crate::hosts::scheduled::refresh_selected_link_state(self);
        } else {
            crate::hosts::scheduled::forget_revealed_link(self);
        }
        crate::profile_page::sync_route(self);
        self.sync();
    }

    /// The approval card is keyed by chat like the composer: leaving a chat keeps its pending
    /// card, and coming back shows it again, still answerable. Any transient answered status
    /// line clears on chat switch, matching `renderer/lib/use-approval-status-line.ts`.
    fn key_approvals_to_chat(&mut self) {
        let owner = self.composer_chat_id();
        if owner == self.approvals_owner {
            return;
        }
        let previous = std::mem::replace(&mut self.approvals_owner, owner.clone());
        let mut state = std::mem::take(&mut self.approvals);
        state.clear_answered();
        if !previous.is_empty() {
            if let Some(pending) = state.pending.clone()
                && self.detach_local_approval_on_leave(&previous, &pending)
            {
                state.pending = None;
            }
            if state.pending.is_some() {
                self.approvals_by_chat.insert(previous, state);
            }
        }
        if !owner.is_empty() && self.open_chat_id() == Some(owner.as_str()) {
            crate::dock_badge::clear_detached_approval(self, &owner);
        }
        let mut restored = self.approvals_by_chat.remove(&owner).unwrap_or_default();
        restored.clear_answered();
        self.approvals = restored;
    }

    /// Keeps `text` as `chat_id`'s unsent draft (`persistComposerDraft`): typing in a history
    /// recall or a queued-edit close leaves the draft store in step with the composer.
    pub(crate) fn remember_draft(&mut self, chat_id: &str, text: &str) {
        let attachments = self.composer.attachments.clone();
        if chat_id == self.composer_owner {
            self.composer_drafts.insert(chat_id.to_owned(), (rune::TextEdit::new(text), attachments));
        }
    }

    /// `<Composer key={chatId}>`: each chat keeps its own unsent text and attachments, so a
    /// draft never follows the person into another chat and comes back when they return.
    fn key_composer_to_chat(&mut self) {
        let owner = self.composer_chat_id();
        if owner == self.composer_owner {
            return;
        }
        let focused = self.composer.edit.focused;
        // Guidance on its way belongs to the chat it was sent from, so the next chat can send.
        if let Some(sent) = aiden_feature_composer::detach_pending_send(self) {
            self.detached_sends.insert(sent.chat_id.clone(), sent);
        }
        let edit = std::mem::take(&mut self.composer.edit);
        let attachments = std::mem::take(&mut self.composer.attachments);
        let previous = std::mem::replace(&mut self.composer_owner, owner.clone());
        // NOTE O-browser5a: grabbed browser elements stay with their chat's draft, in memory only.
        crate::browser_grab::key_grabbed_to_chat(self, &previous, &owner);
        if !previous.is_empty() && (!edit.text.is_empty() || !attachments.is_empty()) {
            self.composer_drafts.insert(previous, (edit, attachments));
        }
        if let Some((edit, attachments)) = self.composer_drafts.remove(&owner) {
            self.composer.edit = edit;
            self.composer.attachments = attachments;
        }
        self.composer.edit.focused = focused;
        self.composer.send_error = None;
        // Files still being picked were for the chat the person left.
        self.composer.attach_op.cancel();
    }

    /// The answer to guidance sent from a chat the person has since left. Refused text returns to
    /// that chat's composer, above anything typed there since.
    pub(crate) fn settle_detached_send(&mut self, chat_id: &str, refused: bool) {
        let Some(sent) = self.detached_sends.remove(chat_id) else { return };
        if !refused {
            return;
        }
        let edit = if self.composer_owner == chat_id {
            &mut self.composer.edit
        } else {
            &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0
        };
        let focused = edit.focused;
        let text = aiden_slash::core::failed_send_draft(&sent.submitted_text, &edit.text);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
        edit.focused = focused;
    }

    /// `restoreUndeliveredGuidance(chatId, guidance)`: guidance the reply ended without reading
    /// returns to its chat's composer, or to that chat's draft while another chat is open.
    pub(crate) fn restore_undelivered_guidance(&mut self, chat_id: &str, guidance: &[String]) {
        if guidance.is_empty() {
            return;
        }
        if self.composer_owner == chat_id {
            let delivery = aiden_composer_core::draft_store::DraftDelivery::Guidance(guidance.to_vec());
            crate::turns::queue::deliver_draft(self, delivery);
            return;
        }
        let edit = &mut self.composer_drafts.entry(chat_id.to_owned()).or_default().0;
        let text = aiden_composer_core::draft_store::merge_restored_guidance(&edit.text, guidance);
        *edit = rune::TextEdit::new(&text);
        edit.set_caret(text.len());
    }

    /// `chat-sidebar.tsx`: a draft opened from anywhere shows its workspace expanded, and the
    /// first active chat's workspace starts expanded. Both only add, so a person can still
    /// collapse either afterwards.
    fn expand_active_workspaces(&mut self, open: Option<&str>) {
        let mut added = false;
        let draft = if open.is_none() && matches!(self.route(), Route::Home) {
            self.composer_snap.active_workspace_id.as_deref().map(|id| crate::workspaces::sidebar_group_id(self, id))
        } else {
            None
        };
        if draft != self.expanded_for_draft {
            if let Some(id) = &draft {
                added |= self.shell.expanded.insert(id.clone());
            }
            self.expanded_for_draft = draft;
        }
        if !self.expansion_initialized {
            let active = match open {
                Some(id) => self.sidebar.chats.iter().find(|c| c.id == id).map(|c| c.workspace_id.clone()),
                None => self.composer_snap.active_workspace_id.clone(),
            }
            .map(|id| crate::workspaces::sidebar_group_id(self, &id));
            if let Some(id) = active.filter(|id| !id.is_empty()) {
                added |= self.shell.expanded.insert(id);
                self.expansion_initialized = true;
            }
        }
        // The web stores every change to the set, not only a person's own toggles.
        if added {
            let ids = self.shell.expanded.iter().cloned().collect::<Vec<_>>().join(",");
            crate::ui_state::persist(self, "aiden-agent.sidebar.v1:expandedWorkspaceIds", &ids);
        }
    }

    /// New chat (`chat.new`): the draft on `/`, in `workspace_id` when given.
    pub fn new_chat(&mut self, workspace_id: Option<&str>) {
        if self.turns.append_reconciliation_required {
            return;
        }
        // A draft with unsent text or an in-flight first send is never reused as empty.
        let on_draft = matches!(self.route(), Route::Home);
        // The draft's own text: from a page such as Profile the composer still holds it, and
        // beside an open chat it is the one put aside.
        let typed = if on_draft || (self.composer_owner == self.draft_id && self.open_chat_id().is_none()) {
            !self.composer.edit.text.trim().is_empty() || !self.composer.attachments.is_empty()
        } else {
            self.composer_drafts
                .get(&self.draft_id)
                .is_some_and(|(edit, attachments)| !edit.text.trim().is_empty() || !attachments.is_empty())
        };
        let sending_draft = self.turns.test_seams.pending_post_append.iter().any(|p| p.chat_id == self.draft_id);
        if on_draft || typed {
            // `setChatDraftHasContent`: a draft left with something in it keeps its record.
            self.shell_cores.drafts.set_has_content(&self.draft_id, typed);
        }
        if typed || (on_draft && sending_draft) {
            if typed {
                let workspace = self.composer_snap.active_workspace_id.clone().unwrap_or_default();
                if on_draft {
                    self.draft_workspaces.insert(self.draft_id.clone(), workspace);
                } else {
                    self.draft_workspaces.entry(self.draft_id.clone()).or_insert(workspace);
                }
            }
            self.draft_id = self.env.ids.uuid();
        } else if on_draft
            && let Some(ws) = workspace_id
            && self.composer_snap.active_workspace_id.as_deref() != Some(ws)
        {
            // TS `findReusableChatDraft(workspaceId)` reuses an empty draft only in the same workspace.
            let old = std::mem::replace(&mut self.draft_id, self.env.ids.uuid());
            self.draft_workspaces.remove(&old);
            self.composer_drafts.remove(&old);
            self.shell_cores.drafts.discard(&old);
        }
        if workspace_id.is_none()
            && let Some(ws_id) = crate::workspaces::open_chat_workspace_id(self)
        {
            self.composer_snap.active_workspace_id = Some(ws_id);
        }
        if let Some(id) = workspace_id {
            self.composer_snap.active_workspace_id = Some(id.to_owned());
        }
        self.sync_current_draft(workspace_id);
        if matches!(self.route(), Route::Home) {
            self.after_navigation();
        } else {
            self.navigate(Route::Home);
        }
    }

    /// Opens a draft row: the draft becomes the composer's chat again, in its workspace.
    pub fn open_draft(&mut self, id: &str) {
        if id != self.draft_id {
            let typed = !self.composer.edit.text.trim().is_empty() || !self.composer.attachments.is_empty();
            if matches!(self.route(), Route::Home) {
                self.shell_cores.drafts.set_has_content(&self.draft_id, typed);
            }
            if typed && matches!(self.route(), Route::Home) {
                let workspace = self.composer_snap.active_workspace_id.clone().unwrap_or_default();
                self.draft_workspaces.insert(self.draft_id.clone(), workspace);
            }
            if let Some(workspace) = self.draft_workspaces.get(id).filter(|w| !w.is_empty()) {
                self.composer_snap.active_workspace_id = Some(workspace.clone());
            }
            self.draft_id = id.to_owned();
        }
        if matches!(self.route(), Route::Home) {
            self.after_navigation();
        } else {
            self.navigate(Route::Home);
        }
    }

    /// Whether `id` is an unsent draft this session knows.
    pub fn is_draft(&self, id: &str) -> bool {
        id == self.draft_id || self.draft_workspaces.contains_key(id)
    }

    /// The sidebar's draft rows (`[data-draft-chat]`): the open draft, and drafts left with
    /// unsent text. Saved chats replace their draft row.
    fn sync_draft_rows(&mut self) {
        self.sidebar.chats.retain(|c| !c.draft);
        let saved: std::collections::HashSet<String> = self.sidebar.chats.iter().map(|c| c.id.clone()).collect();
        self.draft_workspaces.retain(|id, _| !saved.contains(id));
        let composer_has_text = !self.composer.edit.text.trim().is_empty() || !self.composer.attachments.is_empty();
        let now = self.now() as f64;
        let mut rows = Vec::new();
        let on_draft = matches!(self.route(), Route::Home);
        if (on_draft || (composer_has_text && self.open_chat_id().is_none()))
            && let Some(workspace) = self.composer_snap.active_workspace_id.clone()
            && !saved.contains(&self.draft_id)
        {
            rows.push((self.draft_id.clone(), workspace));
        }
        for (id, workspace) in &self.draft_workspaces {
            let kept = self.composer_drafts.contains_key(id) || *id == self.draft_id;
            if kept && !rows.iter().any(|(r, _)| r == id) {
                rows.push((id.clone(), workspace.clone()));
            }
        }
        rows.sort();
        for (id, workspace) in rows {
            let group_workspace = crate::workspaces::sidebar_group_id(self, &workspace);
            let mut chat = SidebarChat::new(&id, &group_workspace, "New chat", now);
            chat.draft = true;
            self.sidebar.chats.push(chat);
        }
    }

    // ---------------------------------------------------------------------------------------
    // Toasts.

    pub fn toast_now(&mut self, kind: ToastKind, title: &str, description: Option<&str>) {
        let spec = aiden_ui::toast::ToastSpec {
            kind,
            title: title.to_owned(),
            description: description.map(str::to_owned),
            ..aiden_ui::toast::ToastSpec::default()
        };
        let now = self.now() as f64;
        self.toasts.push(spec, toast_height(description.is_some()), now);
    }

    /// The toasts that have not started leaving.
    pub fn live_toasts(&self) -> Vec<String> {
        self.toasts
            .placements()
            .into_iter()
            .filter(|p| !p.removed)
            .filter_map(|p| self.toasts.spec(p.id).map(|s| s.title.clone()))
            .collect()
    }

    pub fn toast_error_now(&mut self, title: &str, description: Option<&str>) {
        self.toast_now(ToastKind::Error, title, description);
    }

    // ---------------------------------------------------------------------------------------
    // Events.

    /// Applies one background event.
    pub fn apply_event(&mut self, event: UiEvent, tx: &mut rune::Tx) {
        match event {
            UiEvent::Turns(event) => crate::turns::apply_event(self, event),
            UiEvent::Providers(event) => crate::providers::apply_event(self, event, tx),
            UiEvent::App(event) => match event {
                AppEvent::TranscriptImageLoaded { src, result } => {
                    self.transcript_ui.image_fetched_src(&src, result);
                }
                AppEvent::ChatTitleChanged { .. } => {
                    self.reload_chats();
                }
                AppEvent::AppleRenameFinished { chat_id, result } => {
                    crate::foundation_models::finish_apple_rename(self, &chat_id, result);
                }
                AppEvent::PromptCacheChanged => self.sync(),
                AppEvent::MentionFilesListed { root, files } => self.mention_files_listed(root, files),
                AppEvent::WorkspaceLineCounts { folder, additions, deletions } => {
                    self.apply_workspace_line_counts(&folder, additions, deletions);
                }
                AppEvent::ExternalEditorOpenFailed { label, message } => {
                    self.toast_error_now(&format!("Couldn't open this workspace in {label}."), Some(&message));
                }
                AppEvent::ProfileSnapshotDrawn { result } => crate::profile_page::snapshot_drawn(self, result, tx),
                AppEvent::ExternalEditorsLoaded { editors } => {
                    self.external_editors.editors = editors;
                    self.external_editors.discovered = true;
                    self.external_editors.discovering = false;
                }
                AppEvent::AppControlPanelShown { chat_id, panel } => {
                    let list = self.app_controls.panels_by_chat.entry(chat_id).or_default();
                    if !list.iter().any(|p| p.topic == panel.topic) {
                        list.push(panel);
                    }
                }
                AppEvent::AppControlChanged { control, value } => {
                    self.apply_app_control_change(&control, &value);
                }
                AppEvent::AppControlOpen { destination, reply } => {
                    use aiden_shell_core::app_navigation::NavigationStatus;
                    let status = match self.request_app_navigation(&destination).map(|result| result.status) {
                        Ok(NavigationStatus::Opened) => "opened",
                        Ok(NavigationStatus::Blocked) => "blocked",
                        Ok(NavigationStatus::Unavailable) | Err(_) => "unavailable",
                    };
                    if let Some(reply) = reply {
                        // The call may have been stopped while the window was busy.
                        reply.send(status).ok();
                    }
                }
                AppEvent::McpStatusChanged { status } => {
                    self.settings_ui.mcp.apply_live_status(status);
                }
                AppEvent::PendingAttentionChanged => {
                    self.sync();
                }
                AppEvent::GitHub(event) => crate::github_pr::apply_event(self, event),
                AppEvent::ChildChats(event) => crate::child_chats::apply_event(self, event),
                AppEvent::Subagents(event) => {
                    let manifest = match &event {
                        crate::subagents_ui::SubagentsEvent::Snapshot { snapshot, .. } => {
                            let run_id = match snapshot {
                                aiden_subagents::wire::SubagentRunSnapshot::V1(s) => s.run_id.as_str(),
                                aiden_subagents::wire::SubagentRunSnapshot::V2(s) => s.run_id.as_str(),
                            };
                            self.services.subagents.manifest_for_run(run_id)
                        }
                        _ => None,
                    };
                    self.services.subagents_core.on_subagents_event_with_manifest(&event, manifest);
                    self.handle_subagents_event(event);
                }
                AppEvent::Scheduled(event) => crate::schedule_runtime::apply_ui_event(self, event),
                AppEvent::KeepAwakeChanged => crate::keep_awake::refresh_view(self),
                AppEvent::CloseWorkspacePanes { workspace_id } => self.close_workspace_panes(&workspace_id),
                AppEvent::WorkspaceFilesTouched { workspace_id } => self.workspace_files_touched(&workspace_id),
                AppEvent::WorkspacesChanged => {
                    self.reload_workspaces();
                    self.reload_chats();
                }
                AppEvent::GitChanged { workspace_id } => self.git_changed(&workspace_id),
                AppEvent::WentOnline => crate::online_signal::apply_went_online(self, tx),
                AppEvent::PeerWake => crate::online_signal::apply_peer_wake(self),
                AppEvent::DesignModeChanged { chat_id, enabled } => {
                    self.services.design.set_chat_design_mode(&chat_id, enabled);
                    self.design_pane.mode_store.apply_broadcast(&chat_id, enabled);
                    self.sync();
                    if enabled && self.open_chat_id() == Some(chat_id.as_str()) {
                        self.design_pane.shell.sync_effects();
                    }
                }
                AppEvent::UpdaterChanged => {
                    self.sync();
                }
                AppEvent::UpdaterCheckFinished { manual, outcome } => {
                    let about_busy = self.settings_ui.about.update_busy;
                    let banner_retrying = self.settings_ui.update_banner.retrying;
                    if about_busy {
                        aiden_feature_settings::about::finish_update_check(self, Ok(outcome));
                    }
                    if banner_retrying {
                        aiden_feature_settings::update_banner::finish_retry(self, Ok(outcome));
                        self.settings_ui.update_banner.retrying = false;
                    }
                    if manual && !about_busy && !banner_retrying {
                        self.settings_ui.about.update_busy = false;
                        self.settings_ui.update_banner.retrying = false;
                    }
                    self.sync();
                }
                AppEvent::UpdaterRestartFinished { result } => {
                    if self.settings_ui.about.update_busy {
                        aiden_feature_settings::about::finish_restart_to_update(self, result.clone());
                    }
                    if self.settings_ui.update_banner.restarting {
                        aiden_feature_settings::update_banner::finish_restart(self, result);
                    }
                    self.sync();
                }
                AppEvent::UpdaterQuitForUpdate => {
                    self.update_quit_requested = true;
                    tx.quit();
                }
                AppEvent::UpdaterDialog(dialog) => {
                    self.toast_now(ToastKind::Info, &dialog.title, Some(&dialog.message));
                }
                AppEvent::ComputerUseChanged => {
                    // The access gate may have saved Always allow (`computerUseAlwaysAllow`).
                    self.reload_settings();
                    self.sync();
                }
                AppEvent::McpAuthorizeFinished { server_id, result } => {
                    crate::hosts::mcp_controls::finish_authorize(self, &server_id, result);
                }
                AppEvent::WorkspaceCloneProgress { progress } => {
                    aiden_feature_composer::deliver_clone_progress(self, progress);
                }
                AppEvent::WorkspaceCloneFinished { clone_id, destination, result } => {
                    crate::workspace_intake::apply_clone_finished(self, &clone_id, &destination, result, tx);
                }
                AppEvent::RemoteTurnStarted { chat_id, stream_id, provider_id, model } => {
                    // The window's own turn on this chat would have refused the phone's, so the
                    // chat has no live turn here; never replace one regardless.
                    self.turns.live.entry(chat_id.clone()).or_insert_with(|| crate::turns::LiveTurn {
                        chat_id: chat_id.clone(),
                        stream_id: Some(stream_id),
                        provider_id,
                        model,
                        ..crate::turns::LiveTurn::default()
                    });
                    self.reload_chats();
                    if self.transcript.chat_id == chat_id {
                        self.reload_transcript();
                    }
                }
                AppEvent::RemoteChatDeleted { chat_id } => {
                    let deleted_workspace = crate::workspaces::chat_workspace_id(self, &chat_id);
                    self.after_chat_removed(&chat_id, deleted_workspace.as_deref());
                }
                AppEvent::RemoteChatChanged { chat_id, stream_id } => {
                    // NOTE R-git2: `chats:settled` for the phone's turn: its working-tree reads refetch.
                    crate::git_queries::turn_settled(self, &chat_id);
                    // The phone's run settled: its reply is saved, so the live run goes before the
                    // transcript reloads (the sink publishes the terminal event after this).
                    if let Some(stream_id) = stream_id
                        && self
                            .turns
                            .live
                            .get(&chat_id)
                            .is_some_and(|live| live.stream_id.as_deref() == Some(&stream_id))
                    {
                        self.turns.live.remove(&chat_id);
                        self.turns.live_streams.remove(&stream_id);
                    }
                    self.reload_chats();
                    if self.transcript.chat_id == chat_id {
                        self.reload_transcript();
                    }
                }
            },
        }
        self.sync();
    }

    /// The workspace currently shown in the chat top bar (open chat's workspace, else active draft workspace).
    pub fn top_bar_workspace_entry(&self) -> Option<&WorkspaceEntry> {
        if let Some(id) = self.open_chat_id()
            && let Some(chat) = self.sidebar.chats.iter().find(|c| c.id == id)
        {
            return self.workspaces.iter().find(|w| w.id == chat.workspace_id);
        }
        crate::hosts::active_workspace(self)
    }

    /// Discovers installed external editors lazily on a background thread once a workspace with a folder mounts.
    fn maybe_discover_external_editors(&mut self) {
        if self.external_editors.record_only
            || self.external_editors.discovered
            || self.external_editors.discovering
            || self.services.background.is_none()
        {
            return;
        }
        let has_folder = self.top_bar_workspace_entry().is_some_and(|w| !w.no_workspace && w.folder_path.is_some());
        if !has_folder {
            return;
        }
        self.external_editors.discovering = true;
        let platform = self.env.platform;
        let env = self.env.env_snapshot.clone();
        let ui = self.services.ui.clone();
        std::thread::spawn(move || {
            let editors = discover_external_editors(platform, &env);
            ui.send(UiEvent::App(AppEvent::ExternalEditorsLoaded { editors }));
        });
    }

    /// Tests only: sets installed external editors and keeps opens in-memory (`ExternalEditorsState::opened`).
    pub fn set_external_editors_for_test(&mut self, editors: Vec<ResolvedExternalEditor>) {
        self.external_editors.editors = editors;
        self.external_editors.discovered = true;
        self.external_editors.discovering = false;
        self.external_editors.record_only = true;
        self.sync();
    }

    /// Opens `workspace_id`'s folder in `editor_id` and remembers `editor_id` as preferred (`openWorkspaceInEditor`).
    pub fn open_workspace_in_editor(&mut self, editor_id: &str, workspace_id: &str) -> Result<(), String> {
        let workspace = self
            .workspaces
            .iter()
            .find(|w| w.id == workspace_id)
            .ok_or_else(|| "Workspace could not be found.".to_owned())?;
        let folder = workspace
            .folder_path
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "Workspace has no folder.".to_owned())?;
        let editor = self
            .external_editors
            .editors
            .iter()
            .find(|e| e.id == editor_id)
            .cloned()
            .ok_or_else(|| format!("Selected editor is not available: {editor_id}"))?;
        self.external_editors.preferred_id = Some(editor.id.clone());
        crate::ui_state::persist(self, PREFERRED_EDITOR_STORAGE_KEY, &editor.id);
        if self.external_editors.record_only {
            self.external_editors.opened.push((editor.id, folder));
            return Ok(());
        }
        // NOTE V7-6: `openFolderInExternalEditor` looks for the editor again before it opens the
        // folder; that and the launch run off the UI thread, and a failure comes back as a toast.
        let platform = self.env.platform;
        let env = self.env.env_snapshot.clone();
        let opener = Arc::clone(&self.env.opener);
        let ui = self.services.ui.clone();
        std::thread::spawn(move || {
            let deps = OpenFolderInEditor {
                platform,
                editors: &|| discover_external_editors(platform, &env),
                opener: &*opener,
                launcher: &SystemEditorLauncher,
            };
            if let Err(message) = open_folder_in_external_editor(&folder, &editor.id, &deps) {
                ui.send(UiEvent::App(AppEvent::ExternalEditorOpenFailed { label: editor.label, message }));
            }
        });
        Ok(())
    }

    /// Opens the `⌘/` Keyboard shortcuts modal dialog, returning focus on close.
    pub fn open_shortcuts_dialog(&mut self, tx: &mut rune::Tx) {
        self.shell.close_menu();
        self.close_editor_menu(tx);
        let opener = tx.focused().map(str::to_owned);
        let mut dialog_state = aiden_ui::components::overlay::DialogState::new();
        dialog_state.open(&mut self.shell.layers, opener.as_deref());
        self.shortcuts_dialog =
            Some(ShortcutsDialogState { query: rune::TextEdit::default(), query_focused: true, dialog_state });
        tx.focus_when_shown("shortcuts-dialog-search-input", false);
    }

    /// Closes the `⌘/` Keyboard shortcuts modal dialog.
    pub fn close_shortcuts_dialog(&mut self, tx: &mut rune::Tx) {
        let Some(mut state) = self.shortcuts_dialog.take() else { return };
        let opener = state.dialog_state.opener.clone();
        let closing = state.dialog_state.closing.clone();
        let ring = tx.focus_visible();
        state.dialog_state.close(&mut self.shell.layers);
        aiden_ui::focus_return::return_closing_focus(opener.as_deref(), &closing, ring, tx);
    }

    /// Opens the top-bar "Choose editor" menu.
    pub fn open_editor_menu(&mut self, tx: &mut rune::Tx) {
        self.shell.close_menu();
        let keyboard = tx.focus_visible();
        let mut menu = aiden_ui::components::overlay::MenuState::new();
        menu.set_open(&mut self.shell.layers, true, keyboard);
        self.editor_menu = Some(menu);
        if let (true, Some(first)) = (keyboard, self.external_editors.editors.first()) {
            tx.focus_when_shown(format!("editor-menu-{}", first.id), true);
        } else {
            tx.focus_when_shown("editor-menu", false);
        }
    }

    /// Closes the top-bar "Choose editor" menu without changing editor preference.
    pub fn close_editor_menu(&mut self, tx: &mut rune::Tx) {
        if let Some(mut menu) = self.editor_menu.take() {
            menu.set_open(&mut self.shell.layers, false, false);
            tx.return_focus(aiden_shell::top_bar_presence::CHOOSE_EDITOR_KEY, tx.focus_visible());
        }
    }

    /// The chat application service over this window's stores (`createChatApplicationService`).
    pub fn chat_application(
        &self,
    ) -> aiden_chats::application::ChatApplicationService<crate::chat_application::DesktopChatApplicationDeps> {
        let deps = Arc::new(crate::chat_application::DesktopChatApplicationDeps {
            store: Arc::clone(&self.services.chats),
            home: self.paths.home.clone(),
            stores: Arc::clone(&self.services.stores),
            generation: crate::chat_application::DesktopGenerationControl {
                service: self.services.background.as_ref().map(|background| background.service.clone()),
                admission: self.services.admission.clone(),
                deleting: Arc::clone(&self.services.deleting_chats),
                moves: self.workspace_changes.chat_moves.clone(),
            },
            display_images: Arc::clone(&self.services.display_image_artifacts),
            effects: Arc::clone(&self.services.effects),
            sessions: Arc::clone(&self.services.sessions),
            memory: Arc::clone(&self.services.memory),
            tool_outputs: Arc::clone(&self.services.tool_outputs),
            interrupted_waits: Arc::clone(&self.services.interrupted_waits),
            read_markers: Arc::clone(&self.read_marks.store),
            triage: Arc::clone(&self.inbox.triage_store),
            workspace_operations: Arc::clone(&self.workspace_changes.operations),
            workspaces: Arc::clone(&self.workspace_changes.service),
            empty_artifacts: crate::chat_application::EmptyStagedArtifacts,
            subagent_runs: crate::subagents_core::DesktopSubagentDeletionJournal::new(Arc::clone(
                &self.services.subagents_core,
            )),
            workspace_gate: crate::chat_application::DesktopWorkspaceMutationGate(Arc::clone(
                &self.workspace_changes.mutations,
            )),
            hooks: self.hooks.clone(),
            acp_scratch: Arc::clone(&self.services.provider_services.acp_scratch),
            hook_runtime: self.services.background.as_ref().map(|background| background.runtime.handle().clone()),
            ambient_profiles: Arc::clone(&self.ambient_profiles),
            design: Arc::clone(&self.services.design),
        });
        deps.service()
    }

    /// Closes what the window itself shows of a workspace whose access or record is changing: its
    /// terminals, its Git watch, and its pages once the browser closed them.
    pub(crate) fn close_workspace_panes(&mut self, workspace_id: &str) {
        self.terminal.close_workspace(workspace_id);
        if self.git_watch.watching() == Some(workspace_id) {
            self.git_watch.clear();
        }
        if self.active_browser_workspace_id() == workspace_id {
            let state = self.services.browser.get_state(workspace_id);
            self.browser_hide_native_pages();
            self.accept_browser_snapshot(state);
        }
        self.sync();
    }

    /// `workspacesApi.update(id, patch)`: changes one workspace through the shared service, which
    /// stops whatever its access or memory covers before saving.
    pub(crate) fn update_workspace(&mut self, workspace_id: &str, patch: &Value) -> Result<Object, String> {
        let service = Arc::clone(&self.workspace_changes.service);
        let saved = service.update(workspace_id, patch, Default::default());
        self.reload_workspaces();
        self.sync();
        saved
    }

    /// Deletes a draft or persisted chat (rejecting live replies, compactions, or active durable effects).
    pub(crate) fn delete_chat_entry(&mut self, id: &str) -> Result<(), String> {
        if self.turns.live.contains_key(id) || self.turns.manual_compacting.contains_key(id) {
            return Err("Finish or stop the current run before deleting this chat.".to_owned());
        }
        if self.is_draft(id) && self.services.chats.get(id).ok().flatten().is_none() {
            self.draft_workspaces.remove(id);
            if self.draft_id == id {
                self.draft_id = self.env.ids.uuid();
            }
            self.cleanup_deleted_chat_state(id);
            self.sync();
            return Ok(());
        }
        let deleted_workspace = crate::workspaces::chat_workspace_id(self, id);
        // `chatDeletionGate.begin` throws for a chat another surface (a paired phone) is already
        // deleting; the service's `beginChatDeletion` hook cannot refuse, so refuse here.
        if self.services.deleting_chats.is_deleting(id) {
            return Err("This chat is already being deleted.".to_owned());
        }
        self.services.bots.telegram.check_chat_may_be_deleted(id)?;
        // `chatApplicationService.remove(chatId, { rejectFeatureOwned: true })`: the service holds
        // `beginChatDeletion` across the runtime journals and the store removal, then settles it.
        let service = self.chat_application();
        service.remove(
            id,
            &aiden_chats::application::ChatMutationOptions { reject_feature_owned: true, ..Default::default() },
        )?;
        self.after_chat_removed(id, deleted_workspace.as_deref());
        Ok(())
    }

    /// The shared deletion's cleanup once `chat_id`'s store removal landed, from the window or a
    /// paired phone (`DELETE /chats/{id}` on the desktop-hosted Remote).
    pub(crate) fn after_chat_removed(&mut self, id: &str, deleted_workspace: Option<&str>) {
        if let Some(workspace) = deleted_workspace
            && crate::workspaces::hidden_without_remaining_chats(self, workspace, &[id.to_owned()])
        {
            self.design_pane.discard_refused_canvas(workspace);
        }
        self.forget_deleted_chat(id);
        // NOTE S-final2: `forgetDeletedChat` → `endChatWorkspaceSession`: SessionEnd hooks for a chat
        // deleted from the window or a paired phone, and `goalTurnHooks().chatDeleted`.
        crate::chat_hooks::end_chat_session(self, id);
        self.goals.engine.proposals.dismiss(id);
        self.goals.engine.goal_loop.delete_chat(id);
        // `interruptedWaits.forgetChat(chatId)`: a deleted chat's saved cards go with it.
        self.services.interrupted_waits.forget_chat(id);
        self.services.github.delete_chat(id);
        self.goals.follow_through.delete_chat(id);
        // NOTE O-subcore8: `backgroundSubagentMain.chatDeleted` + `tombstoneChatWorktrees(chatId)`.
        if let Some(handle) = self.services.subagents_core.runtime_handle() {
            self.services.subagents.chat_deleted(id, &handle);
        }
        // `memoryStore.deleteSourceChat(chatId)`: drop the facts and index the chat left behind.
        if let Err(error) = self.services.memory.delete_source_chat(id, None) {
            eprintln!("aiden: memory cleanup for {id} failed: {error}");
        }
        // `toolOutputStore.deleteByChat(chatId)`: retained tool output leaves with its chat.
        if let Err(error) = self.services.tool_outputs.delete_by_chat(id) {
            eprintln!("aiden: tool output cleanup for {id} failed: {error}");
        }
        if let Err(error) = self.services.display_image_artifacts.delete_chat(id) {
            eprintln!("aiden: display-image artifact cleanup for {id} failed: {error}");
        }
        self.turns.unpersisted_image_chats.remove(id);
        self.turns.pending_questions.remove(id);
        self.turns.todos.remove(id);
        self.turns.btw.clear_chat(id);
        self.services.extensions.clear_chat(id);
        self.services.btw.clear(id);
        self.cleanup_deleted_chat_state(id);
        crate::workspaces::after_chat_deleted(self, deleted_workspace);
        if self.open_chat_id() == Some(id) {
            self.replace_route_in_history(Route::Home);
            self.reload_chats();
            self.after_navigation();
        } else {
            self.reload_chats();
            self.sync();
        }
    }

    /// `removeDeletedChatFromCache(queryClient, chatId)`: tombstones a durably deleted chat and
    /// drops its cached view and per-chat state.
    pub(crate) fn forget_deleted_chat(&mut self, chat_id: &str) {
        let tombstones = Arc::clone(&self.services.deleted_chats);
        tombstones.remove_deleted_chat_from_cache(&DeletedChatCache(std::cell::RefCell::new(self)), chat_id);
    }

    /// Whether `chat_id` was deleted in this window (`isChatCacheDeleted`).
    pub fn is_chat_deleted(&self, chat_id: &str) -> bool {
        self.services.deleted_chats.is_deleted(chat_id)
    }

    /// Cleans up in-memory chat state after removing `chat_id` from storage and runtime journals.
    pub(crate) fn cleanup_deleted_chat_state(&mut self, chat_id: &str) {
        crate::turns::queue::forget_chat(self, chat_id);
        self.turns.turn_errors.remove(chat_id);
        self.approvals_by_chat.remove(chat_id);
        if self.approvals_owner == chat_id {
            self.approvals = ApprovalsState::default();
            self.approvals_owner.clear();
        }
        self.composer_drafts.remove(chat_id);
        self.detached_sends.remove(chat_id);
        self.draft_workspaces.remove(chat_id);
        // `forgetChatContextProfile`: the deleted chat's cached ambient profile goes with it.
        if let Ok(mut profiles) = self.ambient_profiles.lock() {
            profiles.delete(chat_id);
        }
        self.services.prompt_caches.forget(chat_id);
        self.known_titles.remove(chat_id);
        if self.title_reveal.as_ref().is_some_and(|r| r.chat_id == chat_id) {
            self.title_reveal = None;
            self.title_reveal_until_ms = None;
        }
        if let Ok(mut folders) = self.services.tool_folders.lock() {
            folders.remove(chat_id);
        }
        if let Ok(mut workspaces) = self.services.chat_workspaces.lock() {
            workspaces.remove(chat_id);
        }
    }

    /// The write allowlist this app runs under.
    pub const fn allowlist() -> WriteAllowlist {
        WriteAllowlist::desktop()
    }
}

/// The window's per-chat caches as a [`aiden_chats::chat_cache::ChatCache`].
struct DeletedChatCache<'a>(std::cell::RefCell<&'a mut App>);

impl aiden_chats::chat_cache::ChatCache for DeletedChatCache<'_> {
    fn cancel_chat_read(&self, chat_id: &str) {
        // A held copy into the deleted chat must not open it when it settles.
        self.0.borrow_mut().turns.test_seams.pending_copies.retain(|copy| copy.new_chat_id != chat_id);
    }

    fn remove_chat(&self, chat_id: &str) {
        let mut app = self.0.borrow_mut();
        if app.transcript.chat_id == chat_id {
            app.transcript.messages.clear();
            app.transcript.failure_actions = None;
            app.open_chat_fork_summary = None;
            app.bump_transcript_find_rev();
        }
    }

    fn discard_chat_state(&self, chat_id: &str) {
        self.0.borrow_mut().cleanup_deleted_chat_state(chat_id);
    }
}

/// The generation owner of this window.
pub fn owner() -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Renderer, id: DOCUMENT_ID.to_owned() }
}

/// `AppSpec::poll`: drains background events, expires toasts, ticks the approval tint.
pub fn poll(s: &mut App, _now: f64, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    // A focused workspace tool that lost its availability (folder access off) hands focus to
    // its neighbour before the frame that paints it leaving (`handOffFocus`).
    if let Some(focused) = s.shell.top_bar_focused_tool.clone()
        && let Some(tools) = s.top_bar_tools()
        && aiden_shell::top_bar::leaving_workspace_tool(Some(&focused), &tools)
    {
        aiden_shell::top_bar::handoff_leaving_tool_focus(Some(&focused), &tools, tx);
        s.shell.top_bar_focused_tool = None;
        changed = true;
    }
    while let Ok(event) = s.services.events.try_recv() {
        s.apply_event(event, tx);
        changed = true;
    }
    // Queued follow-ups deliver when their chat is idle; Steer receipts settle the composer
    // (DT-queue). Runs after the events above so a just-finished reply is already saved.
    if crate::turns::queue::tick(s) {
        changed = true;
    }
    changed |= crate::turns::queue::tick_steer(s, tx);
    changed |= crate::prompt_cache::poll(s);
    if s.shell_cores.take_decoded() {
        s.bump_transcript_find_rev();
        changed = true;
    }
    changed |= crate::bots::live::poll(s, tx);
    changed |= crate::hosts::approval_rules::poll(s);
    // NOTE D-gitmut: Environment → Review rereads Git while its tab or a dialog is open.
    // NOTE S-final3: poll also lands the background commit/push (it needs `tx` for focus and wakes).
    changed |= crate::git_review_ui::poll(s, tx);
    // NOTE R-worktrees: a New worktree draft's first send (progress, failure, ready).
    changed |= crate::worktree_send::poll(s, tx);
    // NOTE DS-git: Git display queries — the trailing tool-result refresh and the active
    // repository's metadata watcher (external commits, checkouts and index writes).
    changed |= crate::git_queries::poll(s, tx);
    // NOTE R-sched-A1: a scheduled turn that ended without a terminal event settles its run.
    changed |= crate::schedule_runtime::poll(s);
    // NOTE O-peers2: pairing match codes/results and project transfers that settled off the UI thread.
    changed |= crate::peers::poll_background(s);
    changed |= crate::remote_chat::poll(s);
    // NOTE R-sched-C: Settings → Storage mounts on open and lands its background answers.
    changed |= crate::hosts::storage::poll(s);
    // NOTE V7-2: the Images studio, Settings → Image Generation, and the close they may hold.
    changed |= crate::create_images::poll(s, tx);
    // Settings → Agent Slider: a name saves after its pause, and one still waiting is saved
    // when the page goes.
    changed |= aiden_feature_models::slider_settings::tick(s, tx);
    changed |= crate::turns::tick_text_streaming(s, tx);
    // `useMarkChatRead`: the open chat reads as seen while the window shows.
    if crate::read_marks::tick(s, tx.window_visible()) {
        s.sync();
        changed = true;
    }
    if s.shell.view == aiden_shell_core::sidebar::organize::SidebarView::Inbox {
        // The Inbox's Needs-you linger and freeze run on the clock, not only on data changes:
        // re-time it now, and redraw when a lingering row has left.
        s.sidebar.now = s.now() as f64;
        let shown = s.shell.inbox_state.shown_needs_you.clone();
        let frozen = s.shell.inbox_frozen;
        let due = aiden_shell::sidebar::sync_inbox_view(s);
        if s.shell.inbox_state.shown_needs_you != shown || s.shell.inbox_frozen != frozen {
            changed = true;
        }
        if let Some(due) = due {
            let remaining = (due - s.now() as f64).max(16.0).ceil() as u64;
            tx.wake_after(std::time::Duration::from_millis(remaining));
        }
    }
    changed |= crate::turns::tick_owed_turn_card_lifetime(s, tx);
    changed |= crate::dock_badge::tick_approval_focus(s, tx);
    changed |= crate::chat_copy_export::tick(s, tx);
    // NOTE R-voice: global dictation / composer voice (recorder, transcription jobs, pill, timers).
    changed |= crate::dictation::poll(s, tx);
    changed |= crate::bots::chat_sync::sync_voice(s);
    changed |= crate::hosts::voice::poll_model_downloads(s);
    changed |= crate::tts::poll(s, tx);
    // NOTE Fix-H1-live: Live window port commands, composer Live slot, ribbon and deferred opens.
    changed |= crate::live::poll(s, tx);
    // NOTE Review-H1-devices-2: finished simulator work and device state changes.
    changed |= crate::devices::poll(s, tx);
    changed |= s.services.bot_computers.poll();
    // NOTE G-browser2: pump live CEF BGRA frames into per-tab Rune NativeSurfaces.
    // NOTE O-browser3: plus engine tab_update events and a ~30 fps wake while the sidecar runs.
    changed |= s.browser_live_tick(tx);
    // NOTE O-browser7b: inline HTML visual guest pages (sizes, paints, bridge messages).
    changed |= crate::html_guests::tick(s, tx);
    // NOTE Gate-rest: notice deliveries waiting for a chat to go idle.
    changed |= crate::notice_delivery::tick(s);
    // NOTE Gate-rest2: the open chat's follow-through (jobs, followed PRs, check-backs) for its chips.
    changed |= crate::follow_through_chips::tick(s, tx);
    changed |= crate::browser_pip::tick(s);
    changed |= crate::bots::bubbles::poll(s, tx);
    // NOTE O-subui5: helpers' saved conversations re-read when what this window holds is incomplete.
    changed |= crate::subagent_transcript_reads::tick(s);
    // NOTE O-subui7: the Subagents panel's saved-detail read (`subagentsApi.get` on selection).
    changed |= crate::subagent_detail_reads::tick(s);
    // NOTE Gate-sub-f: the panel owner's pending helper questions (`subagentsApi.escalations`).
    changed |= crate::subagents_ui::escalations_tick(s);
    // NOTE O-subui7: `SubagentLiveAnnouncer` (one polite region; debounced on the host clock).
    changed |= crate::subagents_ui::announcer_frame(s, tx);
    if crate::subagent_transcript_reads::has_timers(s) {
        s.periodic_wakes.ask(tx, "subagent-transcript-reads", std::time::Duration::from_millis(250));
    }
    crate::quick_chat::sync_live_turn(s);
    if s.environment_ui.open_file.is_some() {
        let dirty = s.environment_ui.file_editor.text != s.environment_ui.file_saved_content;
        if dirty != s.environment_ui.file_dirty {
            s.environment_ui.file_dirty = dirty;
            if dirty {
                s.environment_ui.file_saved_notice = false;
            }
            s.update_file_nav_blocker(dirty);
            changed = true;
        }
    }
    let inspect_seq = s.composer.picker.inspect_seq;
    aiden_feature_composer::sync_picker_queries(s);
    // A typed path answered after the keystroke's frame: draw its row now.
    changed |= inspect_seq != s.composer.picker.inspect_seq;
    if let Some(size) = s.viewport_seen.get().filter(|size| *size != s.viewport) {
        s.set_viewport(size, tx);
        s.sync();
        changed = true;
    }
    if let Some(dark) = s.system_dark_seen.get().filter(|dark| *dark != s.env.dark) {
        // The system switched light/dark: "System" appearance follows it.
        s.env.dark = dark;
        s.apply_appearance();
        let config = s.appearance.clone();
        s.broadcast_notification(crate::shell_wiring::APPEARANCE_CHANGED_CHANNEL, &config.to_value());
        s.sync();
        changed = true;
    }
    if let Some(reduced) = s.system_reduced_motion_seen.get().filter(|r| *r != s.system_reduced_motion) {
        // The system's Reduce Motion changed: a "System" preference follows it.
        s.system_reduced_motion = reduced;
        s.apply_appearance();
        s.sync();
        changed = true;
    }
    if tx.window_maximized() != s.shell_cores.native_maximized_seen {
        s.shell_cores.native_maximized_seen = tx.window_maximized();
        let ev = if tx.window_maximized() { "maximize" } else { "unmaximize" };
        s.sync_window_controls(ev, tx);
    }
    let _ = s.shell_cores.app_navigation.tick(&*s.env.clock);
    let now = s.now();
    // `mainWindowState.save`: a size or maximized change is written after its debounce, and a
    // close writes at once (`window_state::close`).
    crate::window_state::tick(s, tx, now);
    // The Appearance page saves its edits after the TS 220 ms debounce (settings.md 5.1).
    if s.settings.is_some() {
        aiden_feature_settings::appearance::tick(s);
    }
    let before = s.toasts.clone();
    s.toasts.tick(now as f64);
    changed |= s.toasts != before;
    if !s.toasts.ids().is_empty() {
        // Sonner's timers are coarse; a quarter second keeps exits on time without busy frames.
        s.periodic_wakes.ask(tx, "toasts", std::time::Duration::from_millis(250));
    }
    if s.turns.live.values().any(|l| l.retry.is_some()) {
        // The retry countdown ticks in whole seconds.
        s.sync();
        changed = true;
        s.periodic_wakes.ask(tx, "retry-countdown", std::time::Duration::from_millis(250));
    }
    // The transcript's layout effects: the live reply's reveal gates and handed-over rows.
    let reveal_before: Vec<(String, usize, usize)> =
        s.transcript_ui.reveal.iter().map(|(k, r)| (k.clone(), r.gate.text.len(), r.gate.flushed)).collect();
    let reasoning_before = s.transcript_ui.reasoning.clone();
    let copied_before = s.transcript_ui.copied.clone();
    let handed_off_before = s.transcript_ui.handed_off.clone();
    // Find in chat rescans in `sync` as the transcript changes; a new count or clamped current
    // match redraws the bar's status and highlights.
    let find_before = (s.transcript_ui.find.total, s.transcript_ui.find.current, s.transcript_ui.find.rows.clone());
    let cards_on_screen_before = s.transcript_ui.subagent_groups_on_screen.version();
    let next = aiden_feature_transcript::sync_with_tx(s, Some(tx));
    // A subagent card that left the tree stops counting as on screen; the composer pill redraws.
    if s.transcript_ui.subagent_groups_on_screen.version() != cards_on_screen_before {
        changed = true;
    }
    // A deadline that came due redraws: the view reads the clock (the jump button's show delay)
    // without any state changing. Only a due deadline does, so an idle window stays idle.
    if s.transcript_due.take().is_some_and(|due| s.now() as f64 >= due) {
        changed = true;
    }
    if !s
        .transcript_ui
        .reveal
        .iter()
        .map(|(k, r)| (k, r.gate.text.len(), r.gate.flushed))
        .eq(reveal_before.iter().map(|(k, l, f)| (k, *l, *f)))
        || s.transcript_ui.reasoning != reasoning_before
        || s.transcript_ui.copied != copied_before
        || s.transcript_ui.handed_off != handed_off_before
        || (s.transcript_ui.find.total, s.transcript_ui.find.current, &s.transcript_ui.find.rows)
            != (find_before.0, find_before.1, &find_before.2)
    {
        changed = true;
    }
    if let Some(next) = next {
        let wait = (next - s.now() as f64).clamp(1.0, 1_000.0);
        tx.wake_after(std::time::Duration::from_millis(wait as u64));
        s.transcript_due = Some(next);
    }
    changed |= crate::remote_access::tick(s, tx, now);
    let approvals_answered_before = s.approvals.answered;
    if let Some(left) = s.approvals.tick(now) {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(left.max(1)).unwrap_or(1)));
    }
    if s.approvals.answered != approvals_answered_before {
        changed = true;
    }
    let mod_now_ms = tx.clock() * 1000.0;
    let revealed_before = s.shell.shortcuts_revealed;
    aiden_shell::sidebar::tick_shortcut_reveal(s, mod_now_ms);
    if s.shell.shortcuts_revealed != revealed_before {
        changed = true;
    }
    if let Some(due) = s.shell.shortcut_reveal_due_ms {
        let wait_ms = (due - mod_now_ms).clamp(1.0, 1_000.0);
        tx.wake_after(std::time::Duration::from_millis(wait_ms as u64));
    }
    if let Some(until) = s.title_reveal_until_ms {
        let now_ms = s.now() as f64;
        if now_ms >= until {
            s.title_reveal = None;
            s.title_reveal_until_ms = None;
            changed = true;
        } else {
            let wait = (until - now_ms).clamp(1.0, 1_000.0);
            tx.wake_after(std::time::Duration::from_millis(wait as u64));
        }
    }
    // NOTE R-misc3: `AskUserQuestionCountdown` owns a one-second tick (`setInterval(…, 1000)`);
    // the docked countdown re-reads its deadline each second and disappears at zero.
    if let Some(deadline) = s
        .composer_snap
        .question
        .as_ref()
        .and_then(|q| q.expires_at.as_deref())
        .and_then(crate::turns::interrupted::parse_rfc3339_utc_ms)
    {
        let now_ms = s.now();
        let left = (deadline - now_ms).max(0);
        let next = (left > 0).then_some(left);
        if next.map(|ms| (ms + 999) / 1000) != s.composer_snap.question_ms_left.map(|ms| (ms + 999) / 1000) {
            changed = true;
        }
        s.composer_snap.question_ms_left = next;
        if left > 0 {
            let to_next_second = match left % 1000 {
                0 => 1000,
                rem => rem,
            };
            tx.wake_after(std::time::Duration::from_millis(to_next_second as u64));
        }
    }
    // NOTE R-misc3: the sidebar banner's "Restarting…" latch ends 10 s after an accepted restart
    // (`window.setTimeout(() => setRestarting(false), 10_000)` in `chat-sidebar.tsx`).
    if let Some(started) = s.settings_ui.update_banner.restarting_since_ms {
        let due = started + aiden_feature_settings::update_banner::RESTART_TIMEOUT_MS;
        let now_ms = s.now();
        if now_ms >= due {
            aiden_feature_settings::update_banner::sync_update_banner(s);
            changed = true;
        } else {
            tx.wake_after(std::time::Duration::from_millis((due - now_ms).clamp(1, 1_000) as u64));
        }
    }
    changed |= crate::quick_view::poll(s, tx);
    changed |= crate::foundation_models::tick(s, tx);
    // The palette's polite result count settles 500 ms after it last changed.
    changed |= crate::command_palette::tick(s, tx);
    let was_closing = s.terminal.is_closing();
    // The cursor blinks only while the terminal input has focus (`shouldBlinkTerminalCursor`).
    s.terminal.input_focused = tx.focus_within(crate::terminal::TERMINAL_INPUT_KEY);
    if crate::terminal::poll(s) {
        changed = true;
    }
    changed |= crate::browser_servers::poll(s);
    changed |= crate::design::layout::poll(s, tx);
    {
        // The canvas counts as on screen only while the open chat is in design mode and its pane shows.
        let canvas = s.is_open_chat_design_mode_on().then(|| s.open_chat_id().map(str::to_owned)).flatten();
        let canvas_hidden = canvas.as_deref().map(|id| {
            s.design_pane.stacked_seen.get()
                && s.design_pane.stacked_pane(id) == aiden_feature_design_mode::panels::layout::DesignPane::Chat
        });
        let folder = canvas
            .as_deref()
            .and_then(|_| s.design_pane.runtime().workspace_record(&s.design_pane.shell.workspace_id))
            .and_then(|w| w.folder_path);
        s.design_pane.set_app_dark(s.applied.dark());
        changed |= s.design_pane.sync_canvas_host(canvas_hidden, folder.as_deref(), now, tx);
        for (key, value) in s.design_pane.take_storage_changes() {
            crate::ui_state::persist(s, &key, &value);
        }
        let (design_changed, design_effects) = s.design_pane.poll_events(Some(tx));
        if design_changed {
            changed = true;
        }
        let engine = s.services.browser.engine();
        changed |= s.design_pane.tick_pages(&engine, tx);
        for effect in design_effects {
            changed = true;
            match effect {
                crate::design::DesignPaneHostEffect::SetDesignModeRequested { chat_id, enabled } => {
                    s.set_chat_design_mode(
                        &chat_id,
                        enabled,
                        aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Card,
                    );
                }
                crate::design::DesignPaneHostEffect::ChatFindRequested { .. } => {
                    s.transcript_ui.find.open(tx);
                }
                crate::design::DesignPaneHostEffect::DownloadBackupRequested { json } => {
                    let options = rune::FileDialogOptions {
                        title: "Save design canvas backup".to_owned(),
                        directory: None,
                        file_name: Some("design-canvas-backup.json".to_owned()),
                        filters: vec![("JSON".to_owned(), vec!["json".to_owned()])],
                    };
                    tx.save_file(options, move |app: &mut App, result, _tx: &mut rune::Tx| {
                        if let Ok(Some(path)) = result
                            && let Err(err) = aiden_fs::write_file_atomic(
                                &path,
                                json.as_bytes(),
                                aiden_fs::WriteAtomic {
                                    mode: Some(0o600),
                                    mkdir_mode: Some(0o700),
                                    ..Default::default()
                                },
                            )
                        {
                            app.toast_error_now("Could not save canvas backup.", Some(&err.to_string()));
                        }
                    });
                }
                crate::design::DesignPaneHostEffect::CommentSaveSettled { save_id, token } => {
                    crate::design::DesktopDesignPane::settle_composer_comment_save(s, save_id, token, tx);
                }
                crate::design::DesignPaneHostEffect::CopyClipboardRequested { text } => {
                    tx.copy(text);
                }
                crate::design::DesignPaneHostEffect::OpenUrlRequested { url } => {
                    // `openInBrowser` (design-canvas.tsx): Aiden's own browser panel, never the system's.
                    let workspace_id = s.design_pane.shell.workspace_id.clone();
                    if s.open_link_in_browser(&workspace_id, &url, None, tx).is_err() {
                        s.toast_error_now("The Aiden browser couldn't open this link.", None);
                    }
                }
                crate::design::DesignPaneHostEffect::AppsSnapshotUpdated { workspace_id, apps } => {
                    let servers: Vec<aiden_browser::types::BrowserServer> = apps
                        .iter()
                        .filter(|app| {
                            app.phase == aiden_design_core::design_app::DesignAppPhase::Running
                                && app.origin.as_deref().is_some_and(|o| !o.is_empty())
                        })
                        .filter_map(|app| {
                            let origin = app.origin.as_deref()?;
                            let url = if origin.ends_with('/') { origin.to_owned() } else { format!("{origin}/") };
                            let label = format!("{} · {} · design mode", app.framework_label, app.app_root);
                            Some(aiden_browser::types::BrowserServer { url, label })
                        })
                        .collect();
                    if let Some(merged) = s.browser.servers.set_design_servers(&workspace_id, &servers) {
                        let state = s.services.browser.set_servers(&workspace_id, merged);
                        if workspace_id == s.active_browser_workspace_id() {
                            s.accept_browser_snapshot(state);
                        }
                    }
                }
                crate::design::DesignPaneHostEffect::Toast { kind, title, description } => {
                    s.toast_now(kind, &title, description.as_deref());
                }
                crate::design::DesignPaneHostEffect::ConnectSettled { attempt, result } => {
                    let sheet = &mut s.design_pane.app_chip.connect_sheet;
                    let _ = sheet.finish_connect(&attempt, *result, &mut s.shell.layers);
                }
                crate::design::DesignPaneHostEffect::HostRequest(request) => match request {
                    crate::design::DesignHostRequest::PickFile { options, reply } => {
                        let dialog_opts = rune::FileDialogOptions {
                            title: "Choose file".to_owned(),
                            directory: (!options.default_path.as_os_str().is_empty()).then_some(options.default_path),
                            file_name: None,
                            filters: options.filters,
                        };
                        tx.open_file(dialog_opts, move |_app: &mut App, result: rune::FileDialogResult, _| {
                            if let Ok(mut guard) = reply.lock()
                                && let Some(sender) = guard.take()
                            {
                                drop(sender.send(result.ok().flatten()));
                            }
                        });
                    }
                    crate::design::DesignHostRequest::SaveFile { options, reply } => {
                        let default_path = std::path::Path::new(&options.default_path);
                        let dialog_opts = rune::FileDialogOptions {
                            title: "Save file".to_owned(),
                            directory: default_path
                                .parent()
                                .filter(|p| !p.as_os_str().is_empty())
                                .map(std::path::Path::to_path_buf),
                            file_name: default_path.file_name().and_then(|n| n.to_str()).map(str::to_owned),
                            filters: options.filters,
                        };
                        tx.save_file(dialog_opts, move |_app: &mut App, result: rune::FileDialogResult, _| {
                            if let Ok(mut guard) = reply.lock()
                                && let Some(sender) = guard.take()
                            {
                                drop(sender.send(result.ok().flatten()));
                            }
                        });
                    }
                    crate::design::DesignHostRequest::CaptureCanvas { rect, reply } => {
                        let look = crate::hosts::kit(s);
                        let dark = s.env.dark;
                        // At the window's own scale, as `capturePage` takes it.
                        let picture = crate::design::export_render::capture_canvas(
                            &mut s.design_pane.shell,
                            rect,
                            look,
                            dark,
                            tx.scale(),
                        );
                        if let Ok(mut guard) = reply.lock()
                            && let Some(sender) = guard.take()
                        {
                            drop(sender.send(picture));
                        }
                    }
                    crate::design::DesignHostRequest::WriteClipboardImage { png_bytes } => {
                        match rune::ClipboardImage::from_png(png_bytes) {
                            Some(png) => tx.copy_rich(rune::ClipboardContent::new("").with_image(png)),
                            None => s.toast_error_now("Could not copy image to clipboard.", None),
                        }
                    }
                },
            }
        }
    }
    if was_closing && !s.terminal.is_closing() {
        changed = true;
    } else if s.terminal.is_closing() {
        tx.wake_after(std::time::Duration::from_millis(20));
    } else if let Some(delay) = crate::terminal::next_wake_delay(s) {
        tx.wake_after(delay);
    }
    changed
}

/// One stored message for the transcript, normalized on read (moved to `turns`).
pub use crate::turns::{LiveTurn, stored_message};

impl Drop for App {
    fn drop(&mut self) {
        // Before anything below withdraws a question a reply is waiting on.
        self.services.extensions.begin_quit();
        // NOTE O-subcore6: no background subagent child outlives the app (TS quit shutdown).
        self.services.subagents.abort_background_children_for_shutdown();
        // Electron's guest pages die with the app; the CEF engine is a separate process, so the
        // app ends it on every exit (a crash included) instead of leaving it running.
        self.services.browser.engine().shutdown();
        self.services.bots.bubbles.close_all_overlays();
        // A simulated hard crash (`relaunch_after_crash`) skips every graceful step, including the
        // analytics run marker, so the next launch reports the unclean exit.
        if self.suppress_graceful_shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // A clean quit flushes what analytics queued, then clears the run marker so the next
        // launch is not reported as a crash (`markCleanExit` is the last synchronous step).
        aiden_agent_runtime::cache_warming::stop_all_pi_cache_warmers();
        self.keep_awake.stop();
        self.dictation.pill.stop_following();
        // While the background runtime can still end them: goal checks, then background jobs.
        self.goals.shutdown_checks();
        // NOTE Review-H1-live-2: Live lets go of the microphone, its capture file and its session.
        self.live.shutdown();
        // NOTE H2H-desktop-bots-mount: stop & settle Telegram and tear down Bot live projection disposer.
        self.services.bots.shutdown();
        // `browserService.shutdown()` on quit: its file previews stop too.
        self.services.browser_files.shutdown();
        self.services.github.shutdown();
        // Before the studio asset store closes: the last Images edit, then the runs and their ledger.
        crate::create_images::shutdown(self);
        self.services.design.shutdown();
        if tokio::runtime::Handle::try_current().is_ok() {
            let artifacts = Arc::clone(&self.services.artifacts);
            let browser = Arc::clone(&self.services.browser);
            let mcp = Arc::clone(&self.services.mcp);
            let design_rt = self.services.design_runtime_owner.take();
            drop(std::thread::spawn(move || {
                for _ in 0..500 {
                    if Arc::strong_count(&artifacts) <= 1
                        && Arc::strong_count(&browser) <= 1
                        && Arc::strong_count(&mcp) <= 1
                    {
                        break;
                    }
                    std::thread::park_timeout(std::time::Duration::from_millis(2));
                }
                drop((artifacts, browser, mcp, design_rt));
            }));
        }
        self.services.updater.dispose();
        self.services.analytics.shutdown(None);
        self.services.analytics.mark_clean_exit();
        // On an ordinary quit (not an explicit "Update and restart"), arm quiet post-exit install
        // for macOS / AppImage (NEVER Linux DEB/RPM) so `main.rs` swaps only after `ProfileLease`
        // is dropped and without relaunching.
        if !self.post_exit_update.is_armed()
            && !self.services.updater.is_linux_package_install()
            && self.services.updater.can_install_downloaded_update()
            && let Some(service) = self.services.updater.app_service().cloned()
        {
            self.post_exit_update.arm_install_only(service);
        }
    }
}

impl aiden_feature_design_mode::canvas_shell::design_canvas_view::HasDesignCanvasShell for App {
    fn shell(&self) -> &aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell {
        &self.design_pane.shell
    }

    fn shell_mut(&mut self) -> &mut aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell {
        &mut self.design_pane.shell
    }

    fn canvas_expanded(&self) -> Option<bool> {
        crate::design::layout::expanded(self)
    }

    fn toggle_canvas_expanded(&mut self, tx: &mut rune::Tx) {
        crate::design::layout::toggle_expanded(self, tx);
    }
}

/// `design_mode_entered` with how the person did it, or `design_mode_exited`. Aiden's own card
/// reports its entry itself, where the person's answer is known.
fn report_design_mode_change(
    enabled: bool,
    source: aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource,
) {
    use aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource;
    if !enabled {
        aiden_analytics::report::report_analytics_event("design_mode_exited", None);
        return;
    }
    let source = match source {
        DesignModeSource::Card => return,
        DesignModeSource::Shortcut => "shortcut",
        DesignModeSource::Slash => "slash",
        DesignModeSource::Toggle => "toggle",
    };
    let props = aiden_json::json!({ "source": source });
    aiden_analytics::report::report_analytics_event("design_mode_entered", props.as_object());
}

/// Consent-card callback that enters Design Mode through [`ChatApplicationService::set_design_mode`].
pub(crate) type DesignModeConsentEnterFn = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Runtime extension injecting the Design Mode system prompt section so prompt prefix-cache
/// and `system_sections` accounting stay consistent (`m2`).
struct DesignModePromptExtension {
    prompt: String,
}

#[async_trait::async_trait]
impl aiden_agent_runtime::RuntimeExtension for DesignModePromptExtension {
    fn id(&self) -> &str {
        "design-mode"
    }

    fn system_prompt(&self) -> Option<String> {
        Some(self.prompt.clone())
    }
}

/// Prompt wrapper that contributes the Design Mode system prompt section as a [`RuntimeExtension`]
/// when design mode is active for the chat (`design_mode_prompt_section_for_turn`).
struct DesignPromptSource {
    inner: Prompt,
    design: Arc<crate::design::DesktopDesignRuntime>,
    chats: Arc<ChatStore>,
    workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
}

impl DesignPromptSource {
    fn design_section(&self, chat_id: &str) -> Option<String> {
        if !self.design.design_mode_enabled() {
            return None;
        }
        let design_on = self.design.is_chat_design_mode_on(chat_id)
            || self
                .chats
                .get_meta(chat_id)
                .ok()
                .flatten()
                .is_some_and(|m| m.get("designMode") == Some(&Value::Bool(true)));
        if !design_on {
            return None;
        }
        let section = crate::design::design_mode_prompt_section_for_turn(self.design.design_live_enabled());
        (!section.is_empty()).then_some(section)
    }

    fn with_design_extension(
        &self,
        chat_id: &str,
        mut extensions: Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>>,
    ) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        if let Some(section) = self.design_section(chat_id)
            && !extensions.iter().any(|e| e.id() == "design-mode")
        {
            extensions.push(Arc::new(DesignModePromptExtension { prompt: section }));
        }
        // NOTE W3-opus-live-frames-routes: route files Aiden writes land on the chat's canvas page.
        let workspace = self.workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        if self.design.design_mode_enabled()
            && let Some((workspace_id, root)) = workspace
            && let Some(routes) =
                crate::design::WrittenRoutesExtension::for_turn(&self.design, chat_id, &workspace_id, root)
        {
            extensions.push(routes);
        }
        extensions
    }
}

impl aiden_chat_orchestration::PromptSource for DesignPromptSource {
    fn assistant_mode_prompt(
        &self,
        chat_id: &str,
        turn: &aiden_chat_orchestration::service::AssistantModeTurn<'_>,
    ) -> Option<(String, Option<Object>)> {
        self.inner.assistant_mode_prompt(chat_id, turn)
    }

    fn system_prompt(&self, chat_id: &str, model: &aiden_pi_ai::Model) -> String {
        self.inner.system_prompt(chat_id, model)
    }

    fn system_sections(&self, chat_id: &str, model: &aiden_pi_ai::Model) -> Option<Object> {
        self.inner.system_sections(chat_id, model)
    }

    fn side_call_workspace_revision(&self, chat_id: &str) -> Option<String> {
        self.inner.side_call_workspace_revision(chat_id)
    }

    fn approved_memory_facts(
        &self,
        chat_id: &str,
    ) -> Option<aiden_agent_runtime::side_call_prefix::ApprovedMemoryFacts> {
        self.inner.approved_memory_facts(chat_id)
    }

    fn context_prompt_sections(&self, chat_id: &str, model: &aiden_pi_ai::Model) -> Option<Object> {
        self.inner.context_prompt_sections(chat_id, model)
    }

    fn assemble_prompt_with_memory(
        &self,
        chat_id: &str,
        model: &aiden_pi_ai::Model,
        memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        self.inner.assemble_prompt_with_memory(chat_id, model, memory)
    }

    fn plan_chat_turn_head(
        &self,
        chat_id: &str,
        model: &aiden_pi_ai::Model,
        memory: Option<&dyn MemoryFactsPort>,
        branch: &[aiden_agent_runtime::SessionEntry],
        prompt: bool,
    ) -> Option<aiden_chat_orchestration::prompt::PromptHeadPlan> {
        self.inner.plan_chat_turn_head(chat_id, model, memory, branch, prompt)
    }

    fn agents_instruction_refresher(
        &self,
        chat_id: &str,
    ) -> Option<aiden_chat_orchestration::prompt::AgentsInstructionRefresher> {
        self.inner.agents_instruction_refresher(chat_id)
    }

    fn turn_extensions(&self, chat_id: &str) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        self.with_design_extension(chat_id, self.inner.turn_extensions(chat_id))
    }

    fn turn_extensions_for(
        &self,
        chat_id: &str,
        turn: &aiden_chat_orchestration::service::TurnExtensionContext<'_>,
    ) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        self.with_design_extension(chat_id, self.inner.turn_extensions_for(chat_id, turn))
    }

    fn turn_tool_refusal(&self, chat_id: &str) -> Option<aiden_chat_orchestration::service::TurnToolRefusalFn> {
        self.inner.turn_tool_refusal(chat_id)
    }

    fn on_tool_call_stream(&self, chat_id: &str, event: aiden_chat_orchestration::service::ToolCallStreamEvent) {
        self.inner.on_tool_call_stream(chat_id, event);
    }
}

#[cfg(test)]
mod approval_chat_switch_tests {
    use std::sync::Arc;

    use aiden_core::{EnvSnapshot, FakeClock, Platform, RecordingOpener, SequentialIds};
    use aiden_feature_approvals::{APPROVAL_STATUS_LINE_MS, ApprovalStatus, Decision, PendingApproval};
    use aiden_shell_core::route::Route;

    use super::{App, LaunchEnv};

    fn test_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = crate::launch::test_profile(tmp.path());
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: EnvSnapshot::empty(),
            clock: Arc::new(FakeClock::new(10_000)),
            ids: Arc::new(SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.72.0-test".to_owned(),
            opener: Arc::new(RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        (tmp, App::new(paths, env))
    }

    #[test]
    fn switching_chats_clears_answered_approval_status_line_within_window() {
        let (_tmp, mut app) = test_app();
        app.navigate(Route::Chat { chat_id: "chat-a".to_owned() });
        app.approvals.present(PendingApproval::new("a1", "write_file", "Write file"), 1);
        assert!(app.approvals.reply.decide("a1", Decision::Allow, None).is_some());
        app.approvals.settle("a1", Ok(()));
        assert_eq!(app.approvals.tick(10_000), Some(APPROVAL_STATUS_LINE_MS));
        assert_eq!(app.approvals.answered, Some(ApprovalStatus::Allow { scope: None, workspace_always: false }));

        // Switching away and returning within the 4s window must clear the transient line
        // (`renderer/lib/use-approval-status-line.ts`).
        app.navigate(Route::Chat { chat_id: "chat-b".to_owned() });
        assert_eq!(app.approvals.answered, None);
        assert!(!app.approvals_by_chat.contains_key("chat-a"));

        app.navigate(Route::Chat { chat_id: "chat-a".to_owned() });
        assert_eq!(app.approvals.answered, None);
        assert_eq!(app.approvals.tick(11_000), None);
    }

    #[test]
    fn switching_chats_preserves_pending_approval_while_clearing_answered_line() {
        use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind};

        let (_tmp, mut app) = test_app();
        app.navigate(Route::Chat { chat_id: "chat-a".to_owned() });
        app.turns.approval_owners.insert(
            "a-pending".to_owned(),
            GenerationOwner { kind: GenerationOwnerKind::Remote, id: "phone-1".to_owned() },
        );
        app.approvals.present(PendingApproval::new("a-pending", "run_command", "Run tests"), 1);
        app.approvals.answered = Some(ApprovalStatus::Stale);

        app.navigate(Route::Chat { chat_id: "chat-b".to_owned() });
        assert!(app.approvals.pending.is_none());
        assert_eq!(app.approvals.answered, None);

        app.navigate(Route::Chat { chat_id: "chat-a".to_owned() });
        assert_eq!(
            app.approvals.pending.as_ref().map(|p| p.approval_id.as_str()),
            Some("a-pending"),
            "non-detached pending approval survives chat switch"
        );
        assert_eq!(app.approvals.answered, None, "answered status does not survive chat switch");
    }
}
