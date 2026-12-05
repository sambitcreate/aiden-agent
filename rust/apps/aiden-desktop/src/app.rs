//! The desktop app's state: the headless services it runs on and the UI state every feature
//! keeps in it. [`App::new`] reads the profile once; [`App::start`] starts the tokio runtime and
//! the generation service (`AppSpec::setup`); [`poll`] drains background events each frame.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_chat_orchestration::{CommandSender, GenerationService, ServiceDeps, open_rule_book};
use aiden_chats::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_compaction::ProviderRetry;
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_composer_core::submission::BusySendMode;
use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{Clock, IdSource, Platform};
use aiden_feature_approvals::{ApprovalReply, ApprovalsState, Decision, PendingApproval};
use aiden_feature_composer::{ComposerSnapshot, ComposerState, WorkspaceEntry};
use aiden_feature_models::{ModelSelection, ModelsUi};
use aiden_feature_onboarding::OnboardingUi;
use aiden_feature_providers::ProvidersUi;
use aiden_feature_settings::SettingsUi;
use aiden_feature_transcript::{TranscriptSnapshot, TranscriptUi};
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
    LimitNotice, StartTurnParams, StatusPhase,
};
use aiden_json::{JsString, Object, Value};
use aiden_kernel::Kernel;
use aiden_profile::WriteAllowlist;
use aiden_protocol::ChatMessage;
use aiden_provider_prefs::types::Provider;
use aiden_providers::discovery::ModelDiscovery;
use aiden_settings_core::{AppSettings, SettingsSection};
use aiden_settings_service::{NoEffects, OnboardingService, ProfileService, SettingsService};
use aiden_shell::host::{ChipData, LoadState, ShellUi, SidebarChat, SidebarData, TopBarData};
use aiden_shell_core::route::Route;
use aiden_shell_core::sidebar::SidebarWorkspace;
use aiden_theme::{AppearanceConfig, AppliedAppearance, SystemAppearance};
use aiden_ui::platform::Host;

use crate::generation::{
    AskPolicy, PiRuntime, Prompt, ProviderBook, Sessions, UiEvent, UiSender, WakeSlot, WorkspaceTools,
};
use crate::limits::Limits;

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
}

pub use aiden_ui::toast::ToastKind;

/// A toast's measured height for the stack's placements: Sonner's 16 pt padding, a 13 pt title
/// at line height 1.5, and a description at 1.4 after the 6 pt gap (`toast_view`).
fn toast_height(description: bool) -> f32 {
    let font = aiden_ui::components::toast_view::TOAST_FONT_SIZE;
    let title = 16.0 * 2.0 + font * 1.5;
    if description { title + 6.0 + font * 1.4 } else { title }
}

/// The reply that is streaming now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveTurn {
    pub chat_id: String,
    pub stream_id: Option<String>,
    pub text: String,
    pub reasoning: String,
    pub provider_id: String,
    pub model: String,
    /// The run sent something back (before that it is starting).
    pub received: bool,
    /// A local model is loading (`chat:status` `model_loading`).
    pub model_loading: bool,
    /// The failed request about to be sent again (`chat:status` `retrying`).
    pub retry: Option<aiden_transcript_core::model_call_retry::ModelCallRetryView>,
    /// Stop was pressed and is settling.
    pub stopping: bool,
}

/// The background half: services that run off the UI thread.
pub struct Background {
    pub runtime: tokio::runtime::Runtime,
    pub commands: CommandSender,
}

/// The headless services the window runs on.
pub struct Services {
    pub stores: Arc<PortableConfigStores>,
    pub settings: SettingsService,
    pub onboarding: OnboardingService,
    pub profile: ProfileService,
    pub chats: Arc<ChatStore>,
    pub rules: Arc<ToolApprovalRuleBook>,
    pub providers: ProviderBook,
    pub discovery: Arc<ModelDiscovery>,
    pub sessions: Arc<Sessions>,
    pub tool_folders: Arc<Mutex<HashMap<String, PathBuf>>>,
    pub chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub wake: WakeSlot,
    pub ui: UiSender,
    pub events: Receiver<UiEvent>,
    pub background: Option<Background>,
    pub limits: Limits,
}

/// The desktop app's state.
pub struct App {
    pub paths: AppPaths,
    pub env: LaunchEnv,
    pub services: Services,
    pub kernel: Rc<Kernel<App>>,
    // Navigation.
    pub history: Vec<Route>,
    pub history_index: usize,
    /// The draft chat's id (`/`), used when its first message creates it.
    pub draft_id: String,
    // Data.
    pub settings: Option<AppSettings>,
    pub appearance: AppearanceConfig,
    pub applied: AppliedAppearance,
    pub providers: Vec<Provider>,
    pub providers_loaded: bool,
    pub workspaces: Vec<WorkspaceEntry>,
    pub selection: ModelSelection,
    /// The replies streaming now, by chat: each chat generates on its own, as in Electron.
    pub live: BTreeMap<String, LiveTurn>,
    /// Messages queued behind each chat's running reply (`chat-message-queue`).
    pub queued: HashMap<String, Vec<QueuedChatMessage>>,
    /// "Send behavior while busy" chosen in the busy send button's menu (this session).
    pub busy_mode: BusySendMode,
    /// Each chat's last turn error, shown under its transcript until it sends again.
    turn_errors: HashMap<String, String>,
    /// The open chat could not be read from disk (`chat.isError` in chat-pane.tsx): the page
    /// shows "This chat couldn’t be loaded" with Try again instead of an empty transcript.
    pub chat_load_failed: bool,
    /// Sonner's toaster.
    pub toasts: aiden_ui::toast::ToastStack,
    next_request: u64,
    // Feature UI state.
    pub shell: ShellUi,
    pub sidebar: SidebarData,
    pub top: TopBarData,
    pub transcript_ui: TranscriptUi,
    pub transcript: TranscriptSnapshot,
    pub composer: ComposerState,
    pub composer_snap: ComposerSnapshot,
    /// The open chat's approvals (the card above the composer).
    pub approvals: ApprovalsState,
    /// Every other chat's approvals: a pending card belongs to its chat and comes back with it.
    approvals_by_chat: HashMap<String, ApprovalsState>,
    /// The chat [`Self::approvals`] belongs to.
    approvals_owner: String,
    pub settings_ui: SettingsUi,
    pub onboarding_ui: OnboardingUi,
    pub models_ui: ModelsUi,
    pub providers_ui: ProvidersUi,
    pub models_info: Option<aiden_provider_prefs::model_picker_data::InfoByProvider>,
    pub provider_requests: HashMap<u64, aiden_feature_providers::ProvidersRequest>,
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
    /// Drafts the person left with unsent text, by id → workspace (session only, never on disk).
    draft_workspaces: HashMap<String, String>,
    /// The system appearance the last frame saw (`nativeTheme.shouldUseDarkColors`); the view
    /// records it and `poll` applies a change.
    pub system_dark_seen: std::cell::Cell<Option<bool>>,
    /// The window's size now (starts at the launch size).
    viewport: (f32, f32),
    /// The keyboard shortcuts in force: the profile's `keybindings` (with the legacy global
    /// keys migrated, as `setupApplicationMenu` does) over the catalog defaults.
    bindings: aiden_keymap::overrides::EffectiveBindings,
    /// The profile's canonical keybinding overrides.
    keybinding_overrides: aiden_keymap::overrides::KeybindingOverrides,
    /// The root's size the last frame laid out at; `poll` applies a change.
    viewport_seen: std::cell::Cell<Option<(f32, f32)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn str_of<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn num_of(o: &Object, key: &str) -> f64 {
    o.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// The workspace half of `ensureSeeded` (config-store-core.ts): never start without a
/// workspace, and mark the local root seeded once. Writes only on a real change.
fn ensure_seeded(stores: &PortableConfigStores) {
    // A failed seed leaves the profile as it was; the next launch tries again.
    stores.ensure_default_workspace().ok();
    let seeded = stores.local.load().ok().and_then(|v| v.get("seeded").and_then(Value::as_bool)) == Some(true);
    if !seeded {
        stores
            .local
            .mutate(|config| {
                if let Some(o) = config.as_object_mut() {
                    o.insert("seeded", Value::Bool(true));
                }
                Ok(())
            })
            .ok();
    }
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
        if stores.ensure_migrated() == aiden_config::stores::Migration::Complete {
            ensure_seeded(&stores);
        }
        let settings = SettingsService::new(stores.clone(), env.platform, Arc::new(NoEffects));
        let limits = Limits::open(&paths.user_data, stores.clone(), env.clock.clone(), env.ids.clone());
        let onboarding = OnboardingService::new(stores.clone());
        let profile = ProfileService::new(stores.clone());
        let chats = Arc::new(ChatStore::new(
            paths.user_data.join("chats"),
            ChatStoreOptions {
                clock: Some(env.clock.clone()),
                ids: Some(env.ids.clone()),
                ..ChatStoreOptions::default()
            },
        ));
        let rules = Arc::new(open_rule_book(paths.user_data.clone(), env.clock.clone(), env.ids.clone()));
        let wake = WakeSlot::default();
        let (ui, events) = UiSender::channel(wake.clone());
        let discovery = Arc::new(ModelDiscovery::new(
            Arc::new(crate::generation::RedirectFetch {
                inner: aiden_providers::http::UreqFetch,
                redirect: env.redirect.clone(),
            }),
            env.clock.clone(),
        ));
        Self {
            stores,
            settings,
            onboarding,
            profile,
            chats,
            rules,
            providers: ProviderBook::default(),
            discovery,
            sessions: Arc::new(Sessions::new(env.clock.clone(), env.ids.clone())),
            tool_folders: Arc::default(),
            chat_workspaces: Arc::default(),
            wake,
            ui,
            events,
            background: None,
            limits,
        }
    }
}

impl App {
    /// Opens the profile at `paths` with the launch environment `env`. Nothing runs in the
    /// background until [`App::start`].
    pub fn new(paths: AppPaths, env: LaunchEnv) -> Self {
        let services = Services::new(&paths, &env);
        let host = match env.platform {
            Platform::MacOs => Host::MacOs,
            _ => Host::Linux,
        };
        let appearance = AppearanceConfig::default();
        let applied =
            aiden_theme::apply(&appearance, SystemAppearance { dark: env.dark, ..SystemAppearance::default() });
        let mut shell = ShellUi::new(host, env.viewport, false, 272.0);
        shell.dark = env.dark;
        crate::ui_state::restore_sidebar(&mut shell, &crate::ui_state::load_from(&paths.user_data));
        let draft_id = env.ids.uuid();
        let mut app = Self {
            kernel: Rc::new(crate::commands::kernel()),
            history: vec![Route::Home],
            history_index: 0,
            draft_id,
            settings: None,
            appearance,
            applied,
            providers: Vec::new(),
            providers_loaded: false,
            workspaces: Vec::new(),
            selection: ModelSelection::default(),
            live: BTreeMap::new(),
            queued: HashMap::new(),
            busy_mode: BusySendMode::default(),
            turn_errors: HashMap::new(),
            chat_load_failed: false,
            toasts: aiden_ui::toast::ToastStack::new(),
            next_request: 0,
            shell,
            sidebar: SidebarData::default(),
            top: TopBarData::default(),
            transcript_ui: TranscriptUi::default(),
            transcript: TranscriptSnapshot::default(),
            // The slash palette sizes to the window (`App::set_viewport` keeps it current).
            composer: ComposerState { viewport: [env.viewport.0, env.viewport.1], ..ComposerState::default() },
            composer_snap: ComposerSnapshot::default(),
            approvals: ApprovalsState::default(),
            approvals_by_chat: HashMap::new(),
            approvals_owner: String::new(),
            settings_ui: SettingsUi::new(SettingsSection::Providers, env.viewport.0),
            onboarding_ui: OnboardingUi { open: false, ..OnboardingUi::default() },
            models_ui: ModelsUi::default(),
            providers_ui: ProvidersUi::default(),
            models_info: None,
            provider_requests: HashMap::new(),
            ready: false,
            writes: Vec::new(),
            expanded_for_draft: None,
            expansion_initialized: false,
            composer_owner: String::new(),
            composer_drafts: HashMap::new(),
            draft_workspaces: HashMap::new(),
            system_dark_seen: std::cell::Cell::new(None),
            viewport: env.viewport,
            bindings: aiden_keymap::overrides::effective_bindings(aiden_keymap::overrides::Undefined, None),
            keybinding_overrides: aiden_keymap::overrides::normalize_keybinding_overrides(
                aiden_keymap::overrides::Undefined,
            ),
            viewport_seen: std::cell::Cell::new(None),
            paths,
            env,
            services,
        };
        app.reload_settings();
        app.reload_providers();
        app.reload_workspaces();
        app.reload_chats();
        app.open_latest_chat_on_launch();
        app.open_onboarding_if_needed();
        app.sync();
        app.ready = true;
        app
    }

    /// `AppSpec::setup`: the tokio runtime and the generation service, woken through `waker`.
    pub fn start(&mut self, waker: rune::Waker) {
        self.services.wake.set(waker);
        if self.services.background.is_some() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else {
            self.toast_error_now("Aiden could not start its background work.", None);
            return;
        };
        let s = &self.services;
        let tools = WorkspaceTools {
            folders: s.tool_folders.clone(),
            env: self.env.child_env.clone(),
            clock: self.env.clock.clone(),
        };
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(PiRuntime::new(
                self.env.clock.clone(),
                s.providers.clone(),
                Arc::new(|_| None),
                self.env.redirect.clone(),
            )),
            models: Arc::new(s.providers.clone()),
            tools: Arc::new(tools),
            prompts: Arc::new(Prompt),
            approvals: Arc::new(AskPolicy { workspaces: s.chat_workspaces.clone() }),
            rules: Some(s.rules.clone()),
            limits: Arc::new(s.limits.clone()),
            usage: Some(s.limits.usage.clone()),
            spending: Some(s.limits.spending.clone()),
            sessions: s.sessions.clone(),
            sink: Arc::new(s.ui.clone()),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: self.env.clock.clone(),
            ids: self.env.ids.clone(),
        });
        let commands = {
            let _entered = runtime.enter();
            service.start()
        };
        self.services.background = Some(Background { runtime, commands });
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
        match self.services.settings.get() {
            Ok(settings) => {
                if let Some(appearance) = &settings.appearance {
                    self.appearance = appearance.clone();
                }
                self.selection = ModelSelection {
                    provider_id: settings.last_provider_id.clone().unwrap_or_default(),
                    model: settings.last_model.clone().unwrap_or_default(),
                    thinking_level: settings.last_thinking_level.clone(),
                };
                self.settings = Some(settings);
            }
            Err(e) => self.toast_error_now("Settings could not be read.", Some(&e.to_string())),
        }
        self.reload_keybindings();
        self.apply_appearance();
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
        self.keybinding_overrides = overrides;
    }

    /// The keyboard shortcuts in force.
    pub fn bindings(&self) -> &aiden_keymap::overrides::EffectiveBindings {
        &self.bindings
    }

    /// The person changed `id`'s shortcut (`id in overrides.commands`).
    pub fn binding_overridden(&self, id: aiden_keymap::CommandId) -> bool {
        self.keybinding_overrides.command_entry(id.as_str()).is_some()
    }

    pub fn apply_appearance(&mut self) {
        self.applied = aiden_theme::apply(
            &self.appearance,
            SystemAppearance { dark: self.env.dark, ..SystemAppearance::default() },
        );
        self.shell.appearance = Some(self.applied.clone());
        self.shell.dark = self.applied.scheme == aiden_theme::Scheme::Dark;
    }

    pub fn reload_providers(&mut self) {
        match crate::providers::load_providers(&self.services.stores) {
            Ok(list) => {
                self.services.providers.set(list.clone());
                self.models_info = Some(crate::providers::model_info(&list));
                self.providers = list;
                self.providers_loaded = true;
            }
            Err(e) => self.toast_error_now("Providers could not be read.", Some(&e)),
        }
        self.ensure_selection();
    }

    /// A usable chat model: keep the saved one while its provider lists it, else the first
    /// provider's default or first model.
    fn ensure_selection(&mut self) {
        let valid = self
            .providers
            .iter()
            .any(|p| p.id == self.selection.provider_id && p.models.contains(&self.selection.model));
        if valid {
            return;
        }
        if let Some((provider, model)) = self.providers.iter().find_map(|p| {
            p.default_model
                .clone()
                .filter(|m| p.models.contains(m))
                .or_else(|| p.models.first().cloned())
                .map(|m| (p.id.clone(), m))
        }) {
            self.selection = ModelSelection { provider_id: provider, model, thinking_level: None };
        }
    }

    pub fn reload_workspaces(&mut self) {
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
        match self.services.chats.list(None) {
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
                        if self.live.contains_key(id) {
                            chat.state = aiden_shared::chat_row_state::ChatRowState::Working;
                        }
                        Some(chat)
                    })
                    .collect();
                self.sidebar.load = LoadState::Ready;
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
    /// onboarding, or a provider dialog (API key, local server, built-in sign-in, editor,
    /// remove confirmation). Commands other than the palette toggle are suppressed while one is.
    pub fn modal_open(&self) -> bool {
        let providers = &self.providers_ui;
        self.shell.dialog.is_some()
            || self.onboarding_ui.open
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
            self.history[self.history_index] = Route::Chat { chat_id: chat_id.to_owned() };
        }
    }

    fn open_onboarding_if_needed(&mut self) {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let providers = crate::onboarding::onboarding_providers(&self.providers);
        if let Ok(snapshot) = self.services.onboarding.snapshot(profile_ready, &providers) {
            self.onboarding_ui.open = aiden_settings_core::onboarding::should_open_onboarding(snapshot.state.outcome);
            self.onboarding_ui.state_ready = true;
        }
    }

    /// Rebuilds every snapshot the views read from the state above.
    pub fn sync(&mut self) {
        let now = self.now();
        let path = self.route().path();
        let open = self.open_chat_id().map(str::to_owned);
        // Sidebar.
        self.sidebar.workspaces = self
            .workspaces
            .iter()
            .filter(|w| !w.managed_worktree)
            .map(|w| SidebarWorkspace {
                id: w.id.clone(),
                name: w.name.clone(),
                folder_path: w.folder_path.clone(),
                no_workspace: w.no_workspace,
                created_at: w.created_at as f64,
                updated_at: w.created_at as f64,
            })
            .collect();
        self.key_composer_to_chat();
        self.key_approvals_to_chat();
        self.sync_draft_rows();
        self.expand_active_workspaces(open.as_deref());
        self.sidebar.open_chat =
            open.clone().or_else(|| matches!(self.route(), Route::Home).then(|| self.draft_id.clone()));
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
            None => TopBarData::default(),
        };
        // Transcript.
        let chat_id = self.composer_chat_id();
        // The transcript is read from disk when the open chat changes; everything else that
        // changes it (a send, a settled turn, Try again) reloads explicitly. A resize, an
        // appearance change or a retry tick never re-reads and re-parses the chat file.
        if self.transcript.chat_id != chat_id {
            self.transcript.chat_id.clone_from(&chat_id);
            self.reload_transcript();
        }
        self.transcript.error = self.turn_errors.get(&chat_id).cloned();
        let live = self.live.get(&chat_id);
        self.transcript.streaming_text = live.map(|l| l.text.clone());
        self.transcript.streaming_reasoning = live.filter(|l| !l.reasoning.is_empty()).map(|l| l.reasoning.clone());
        self.transcript.stream_complete = false;
        // `resolveAgentActivity`: the live edge's one line (Preparing, Thinking, Trying again…).
        self.transcript.agent_activity = live.and_then(|l| {
            aiden_transcript_core::activity::resolve_agent_activity(
                &aiden_transcript_core::activity::AgentActivityInput {
                    is_starting: !l.received,
                    is_stopping: l.stopping,
                    is_model_loading: l.model_loading,
                    streaming_text: Some(l.text.clone()),
                    text_streaming: !l.text.is_empty() && l.retry.is_none(),
                    pending_approval: self.approvals.pending.is_some(),
                    tool_activity: None,
                    usage_limit_wait: None,
                    model_call_retry: l.retry,
                    now: now as f64,
                },
            )
        });
        // Composer.
        let busy = live.is_some();
        self.composer_snap.stopping = live.is_some_and(|l| l.stopping);
        self.composer_snap.queued = self.queued.get(&chat_id).cloned().unwrap_or_default();
        self.composer_snap.chat_id = chat_id;
        self.composer_snap.has_messages = !self.transcript.messages.is_empty() || busy;
        self.composer_snap.is_generating = busy;
        self.composer_snap.workspaces = self.workspaces.clone();
        self.composer_snap.busy_mode = self.busy_mode;
        self.composer_snap.ready = !self.selection.model.is_empty();
        // `modelReadinessMessage` (chat-pane.tsx).
        self.composer_snap.readiness_message = (!self.composer_snap.ready)
            .then(|| if self.providers_loaded { CHOOSE_MODEL } else { "Loading chat models…" }.to_owned());
        let mut activity: Vec<(String, i64)> = Vec::new();
        for c in &self.sidebar.chats {
            let at = c.last_activity_at as i64;
            match activity.iter_mut().find(|(w, _)| *w == c.workspace_id) {
                Some(entry) => entry.1 = entry.1.max(at),
                None => activity.push((c.workspace_id.clone(), at)),
            }
        }
        self.composer_snap.activity = activity;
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
        aiden_shell::split::set_viewport(self, size, tx);
    }

    /// Re-reads the open chat into the transcript. A chat that is not stored yet (a draft) is
    /// empty; a chat that cannot be read sets [`App::chat_load_failed`].
    pub fn reload_transcript(&mut self) {
        let chat_id = self.transcript.chat_id.clone();
        match self.read_chat_messages(&chat_id) {
            Ok(raw) => {
                self.chat_load_failed = false;
                self.transcript.messages = raw.iter().filter_map(stored_message).collect();
            }
            Err(_) => {
                self.chat_load_failed = true;
                self.transcript.messages = Vec::new();
            }
        }
        // `ProviderFailureCallout` offers its action on the latest failed reply only.
        self.transcript.failure_actions =
            self.transcript.messages.last().filter(|m| m.provider_failure.is_some()).map(|m| {
                aiden_feature_transcript::host::FailureActions {
                    message_id: m.id.clone(),
                    busy: false,
                    switch_model: true,
                }
            });
    }

    /// "Try again" on the load-error state: read the chat again.
    pub fn retry_chat_load(&mut self) {
        self.reload_transcript();
        self.sync();
    }

    /// The stored messages of `chat_id` as raw JSON (empty when the chat is not stored yet).
    fn read_chat_messages(&self, chat_id: &str) -> Result<Vec<Value>, String> {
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
        // A retired surface and the studios (none ship in v0.1) land on the chat home with a
        // replacing redirect (TS `redirectRetiredRoute`, `StudioCapabilityRoute`): the history
        // gets home, never the redirected location.
        let route = if matches!(route, Route::Retired | Route::Studio { .. }) { Route::Home } else { route };
        if *self.route() == route {
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(route);
        self.history_index = self.history.len() - 1;
        self.after_navigation();
    }

    /// Back (`-1`) or forward (`1`).
    pub fn traverse_history(&mut self, direction: i32) {
        let next = self.history_index as i64 + i64::from(direction);
        if next < 0 || next as usize >= self.history.len() {
            return;
        }
        self.history_index = next as usize;
        self.after_navigation();
    }

    fn after_navigation(&mut self) {
        if matches!(self.route(), Route::Home) && self.services.chats.get(&self.draft_id).ok().flatten().is_some() {
            self.draft_id = self.env.ids.uuid();
        }
        self.sync();
    }

    /// The approvals of `chat_id`, wherever they are kept.
    fn approvals_of(&mut self, chat_id: &str) -> &mut ApprovalsState {
        if chat_id == self.approvals_owner {
            &mut self.approvals
        } else {
            self.approvals_by_chat.entry(chat_id.to_owned()).or_default()
        }
    }

    /// The approval card is keyed by chat like the composer: leaving a chat keeps its pending
    /// card, and coming back shows it again, still answerable.
    fn key_approvals_to_chat(&mut self) {
        let owner = self.composer_chat_id();
        if owner == self.approvals_owner {
            return;
        }
        let previous = std::mem::replace(&mut self.approvals_owner, owner.clone());
        let state = std::mem::take(&mut self.approvals);
        if !previous.is_empty() && (state.pending.is_some() || state.answered.is_some()) {
            self.approvals_by_chat.insert(previous, state);
        }
        self.approvals = self.approvals_by_chat.remove(&owner).unwrap_or_default();
    }

    /// `<Composer key={chatId}>`: each chat keeps its own unsent text and attachments, so a
    /// draft never follows the person into another chat and comes back when they return.
    fn key_composer_to_chat(&mut self) {
        let owner = self.composer_chat_id();
        if owner == self.composer_owner {
            return;
        }
        let focused = self.composer.edit.focused;
        let edit = std::mem::take(&mut self.composer.edit);
        let attachments = std::mem::take(&mut self.composer.attachments);
        let previous = std::mem::replace(&mut self.composer_owner, owner.clone());
        if !previous.is_empty() && (!edit.text.is_empty() || !attachments.is_empty()) {
            self.composer_drafts.insert(previous, (edit, attachments));
        }
        if let Some((edit, attachments)) = self.composer_drafts.remove(&owner) {
            self.composer.edit = edit;
            self.composer.attachments = attachments;
        }
        self.composer.edit.focused = focused;
        self.composer.send_error = None;
    }

    /// `chat-sidebar.tsx`: a draft opened from anywhere shows its workspace expanded, and the
    /// first active chat's workspace starts expanded. Both only add, so a person can still
    /// collapse either afterwards.
    fn expand_active_workspaces(&mut self, open: Option<&str>) {
        let draft = if open.is_none() && matches!(self.route(), Route::Home) {
            self.composer_snap.active_workspace_id.clone()
        } else {
            None
        };
        if draft != self.expanded_for_draft {
            if let Some(id) = &draft {
                self.shell.expanded.insert(id.clone());
            }
            self.expanded_for_draft = draft;
        }
        if !self.expansion_initialized {
            let active = match open {
                Some(id) => self.sidebar.chats.iter().find(|c| c.id == id).map(|c| c.workspace_id.clone()),
                None => self.composer_snap.active_workspace_id.clone(),
            };
            if let Some(id) = active.filter(|id| !id.is_empty()) {
                self.shell.expanded.insert(id);
                self.expansion_initialized = true;
            }
        }
    }

    /// New chat (`chat.new`): the draft on `/`, in `workspace_id` when given.
    pub fn new_chat(&mut self, workspace_id: Option<&str>) {
        // A draft with unsent text stays in the sidebar; an empty one is reused.
        let on_draft = matches!(self.route(), Route::Home);
        let typed = !self.composer.edit.text.trim().is_empty() || !self.composer.attachments.is_empty();
        if on_draft && typed {
            let workspace = self.composer_snap.active_workspace_id.clone().unwrap_or_default();
            self.draft_workspaces.insert(self.draft_id.clone(), workspace);
            self.draft_id = self.env.ids.uuid();
        }
        if let Some(id) = workspace_id {
            self.composer_snap.active_workspace_id = Some(id.to_owned());
        }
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
            let mut chat = SidebarChat::new(&id, &workspace, "New chat", now);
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
    // Sending.

    fn workspace_of(&self, id: Option<&str>) -> Option<&WorkspaceEntry> {
        id.and_then(|id| self.workspaces.iter().find(|w| w.id == id))
    }

    /// Sends `text` in the composer's chat: creates the draft chat on its first message,
    /// saves the message, and starts a turn.
    pub fn send_message(&mut self, text: &str) -> Result<(), String> {
        let chat_id = self.composer_chat_id();
        self.start_turn(&chat_id, text)?;
        if self.open_chat_id() != Some(chat_id.as_str()) {
            self.history.truncate(self.history_index + 1);
            self.history.push(Route::Chat { chat_id });
            self.history_index = self.history.len() - 1;
            self.draft_id = self.env.ids.uuid();
        }
        self.transcript.chat_id = self.composer_chat_id();
        self.reload_transcript();
        self.sync();
        Ok(())
    }

    /// Queues `text` behind `chat_id`'s running reply; it is sent when that reply finishes.
    pub fn queue_message(&mut self, chat_id: &str, text: &str) {
        let id = self.env.ids.uuid();
        self.queued.entry(chat_id.to_owned()).or_default().push(QueuedChatMessage::text(id, text));
        self.sync();
    }

    /// Removes a queued message of the composer's chat.
    pub fn remove_queued(&mut self, id: &str) {
        let chat_id = self.composer_chat_id();
        if let Some(queue) = self.queued.get_mut(&chat_id) {
            queue.retain(|m| m.id != id);
            if queue.is_empty() {
                self.queued.remove(&chat_id);
            }
        }
        self.sync();
    }

    /// Saves `text` in `chat_id` (creating the chat on its first message) and starts a turn.
    /// Each chat runs its own reply; only a chat that is already replying refuses.
    fn start_turn(&mut self, chat_id: &str, text: &str) -> Result<(), String> {
        let Some(background) = &self.services.background else {
            return Err("Aiden is still starting. Try again in a moment.".to_owned());
        };
        if self.selection.model.is_empty() {
            return Err(CHOOSE_MODEL.to_owned());
        }
        if self.live.contains_key(chat_id) {
            return Err("A reply is already running in this chat.".to_owned());
        }
        let commands = background.commands.clone();
        let chat_id = chat_id.to_owned();
        self.turn_errors.remove(&chat_id);
        let workspace_id = match self.services.chats.get_meta(&chat_id) {
            Ok(Some(meta)) => str_of(&meta, "workspaceId").map(str::to_owned),
            _ => self.composer_snap.active_workspace_id.clone(),
        };
        let provider_id = self.selection.provider_id.clone();
        let model = self.selection.model.clone();
        let history = self.read_chat_messages(&chat_id)?;
        if self.services.chats.get_meta(&chat_id).ok().flatten().is_none() {
            // The first chat of a profile creates `chats/` (0700), as the TS store's first write does.
            crate::write_guard::check(&self.paths.user_data.join("chats").join("index.json"), &self.paths);
            let chats_dir = self.paths.user_data.join("chats");
            aiden_fs::ensure_private_directory(
                &chats_dir,
                aiden_fs::Existing::Harden,
                &self.paths.home,
                &self.paths.user_data,
            )
            .map_err(|e| e.to_string())?;
            self.services
                .chats
                .create(NewChat {
                    id: Some(chat_id.clone()),
                    workspace_id: workspace_id.clone(),
                    provider_id: Some(provider_id.clone()),
                    model: Some(model.clone()),
                    ..NewChat::default()
                })
                .map_err(|e| e.to_string())?;
        }
        let message_id = self.env.ids.uuid();
        let message = aiden_json::json!({
            "id": message_id,
            "role": "user",
            "content": text,
            "createdAt": self.now() as f64,
        });
        self.services
            .chats
            .append_message(
                &chat_id,
                &message,
                AppendMeta {
                    provider_id: Some(provider_id.clone()),
                    model: Some(model.clone()),
                    auto_title: true,
                    ..AppendMeta::default()
                },
            )
            .map_err(|e| e.to_string())?;
        // The journal starts from the saved history (D11).
        // Hook-blocked prompts never reach the model; the projection is shared with `aiden serve`.
        let seed = aiden_chat_orchestration::history::history_seed(&history);
        lock(&self.services.sessions.seeds).insert(chat_id.clone(), seed);
        if let Some(workspace) = self.workspace_of(workspace_id.as_deref()).cloned()
            && let Some(folder) = workspace.folder_path.as_deref().filter(|_| !workspace.no_workspace)
        {
            lock(&self.services.tool_folders).insert(chat_id.clone(), PathBuf::from(folder));
            lock(&self.services.chat_workspaces).insert(chat_id.clone(), (workspace.id.clone(), PathBuf::from(folder)));
        }
        let stream_id = self.env.ids.uuid();
        self.live.insert(
            chat_id.clone(),
            LiveTurn {
                chat_id: chat_id.clone(),
                stream_id: Some(stream_id.clone()),
                provider_id: provider_id.clone(),
                model: model.clone(),
                ..LiveTurn::default()
            },
        );
        let ui = self.services.ui.clone();
        let reply_chat = chat_id.clone();
        let params = StartTurnParams {
            chat_id: chat_id.clone(),
            provider_id,
            model,
            thinking_level: self.selection.thinking_level.clone(),
            content: JsString::from(text),
            attachments: Vec::new(),
            turn_id: Some(message_id),
            extra: Object::new(),
        };
        commands.send(AgentCommand::StartTurn {
            stream_id,
            owner: owner(),
            params: Box::new(params),
            reply: Box::new(move |result| ui.send(UiEvent::Started { chat_id: reply_chat, result })),
        });
        self.reload_chats();
        Ok(())
    }

    /// Stop (`chat.stop`): stops the open chat's reply, never another chat's.
    pub fn stop(&mut self) {
        let chat_id = self.composer_chat_id();
        let Some(background) = &self.services.background else { return };
        let Some(live) = self.live.get_mut(&chat_id) else { return };
        if let Some(stream_id) = &live.stream_id {
            background.commands.send(AgentCommand::Cancel {
                stream_id: stream_id.clone(),
                owner: owner(),
                origin: aiden_generation_core::contracts::CancelOrigin::UserStop,
            });
        }
        live.stopping = true;
        self.composer_snap.stopping = true;
    }

    /// The open chat is replying.
    pub fn open_chat_busy(&self) -> bool {
        self.live.contains_key(&self.composer_chat_id())
    }

    /// Sends the approval card's decision to the gate.
    pub fn decide(&mut self, reply: &ApprovalReply) {
        let Some(background) = &self.services.background else { return };
        let decision = match reply.decision {
            Decision::Allow => ApprovalDecision::Allow {
                scope: reply.scope.unwrap_or(aiden_shared::tool_approval_scope::ToolApprovalScope::Once),
            },
            Decision::Deny => ApprovalDecision::Deny,
        };
        let ui = self.services.ui.clone();
        let approval_id = reply.approval_id.clone();
        background.commands.send(AgentCommand::Approve {
            approval_id: reply.approval_id.clone(),
            owner: owner(),
            decision,
            reply: Box::new(move |settled| ui.send(UiEvent::Approved { approval_id, settled })),
        });
    }

    // ---------------------------------------------------------------------------------------
    // Events.

    /// Applies one background event.
    pub fn apply_event(&mut self, event: UiEvent, tx: &mut rune::Tx) {
        match event {
            UiEvent::Started { chat_id, result } => {
                if let Err(error) = result {
                    self.live.remove(&chat_id);
                    let message = match error {
                        AgentCommandError::Busy => "A reply is already running in this chat.".to_owned(),
                        AgentCommandError::Limited(LimitNotice::Spending(_)) => {
                            "This chat reached its spending limit.".to_owned()
                        }
                        AgentCommandError::Limited(LimitNotice::UsageLimit(_)) => {
                            "This model reached its usage limit. Try again later.".to_owned()
                        }
                        AgentCommandError::NotOwner => "This reply belongs to another window.".to_owned(),
                        AgentCommandError::Failed(m) => m,
                    };
                    self.turn_errors.insert(chat_id, message);
                }
            }
            UiEvent::Approved { approval_id, settled } => {
                let result = if settled { Ok(()) } else { Err("This approval is no longer waiting.".to_owned()) };
                let holds =
                    |state: &ApprovalsState| state.pending.as_ref().is_some_and(|p| p.approval_id == approval_id);
                if holds(&self.approvals) || self.approvals_by_chat.values().all(|state| !holds(state)) {
                    self.approvals.settle(&approval_id, result);
                } else if let Some(state) = self.approvals_by_chat.values_mut().find(|state| holds(state)) {
                    state.settle(&approval_id, result);
                }
            }
            UiEvent::Providers { id, reply } => {
                let request = self.provider_requests.remove(&id);
                if matches!(
                    request,
                    Some(
                        aiden_feature_providers::ProvidersRequest::Save { .. }
                            | aiden_feature_providers::ProvidersRequest::Remove { .. }
                    )
                ) {
                    self.reload_providers();
                    self.save_selection();
                }
                let saved = match (&request, reply.as_ref()) {
                    (
                        Some(aiden_feature_providers::ProvidersRequest::Save { .. }),
                        aiden_feature_providers::ProvidersReply::Provider(Ok(provider)),
                    ) => Some(provider.id.clone()),
                    _ => None,
                };
                aiden_feature_providers::deliver(self, id, *reply, tx);
                // The onboarding chooser's `onChoose` (`chooseConnection`): a connection made
                // during setup is the one setup continues with.
                if let Some(saved) = saved
                    && self.onboarding_ui.open
                    && aiden_feature_onboarding::machine::step(self) == aiden_feature_onboarding::Step::Provider
                    && let Some(provider) = self.providers.iter().find(|p| p.id == saved).cloned()
                {
                    aiden_feature_onboarding::machine::use_connection(self, &provider);
                }
            }
            UiEvent::Generation(event) => self.apply_generation(*event),
        }
        self.sync();
    }

    fn apply_generation(&mut self, event: aiden_generation_core::contracts::GenerationEvent) {
        let Some(live) = self.live.values_mut().find(|l| l.stream_id.as_deref() == Some(event.stream_id.as_str()))
        else {
            return;
        };
        live.received = true;
        let chat_id = live.chat_id.clone();
        match event.body {
            GenerationEventBody::Delta { delta, reset } => {
                if reset {
                    live.text.clear();
                }
                live.text.push_str(delta.as_ref());
                live.retry = None;
            }
            GenerationEventBody::Status { phase, fields } => match phase {
                StatusPhase::Retrying => {
                    live.retry =
                        aiden_transcript_core::model_call_retry::parse_model_call_retry_view(fields.get("retry"));
                }
                StatusPhase::ModelLoading => live.model_loading = true,
                StatusPhase::ModelReady => live.model_loading = false,
                _ => {}
            },
            GenerationEventBody::ReasoningDelta { delta } => live.reasoning.push_str(delta.as_ref()),
            GenerationEventBody::Approval(prompt) => {
                let mut pending = PendingApproval::new(&prompt.approval_id, &prompt.tool_name, prompt.summary.as_ref());
                pending.scopes = prompt.scopes.clone().unwrap_or_default();
                pending.preview = prompt
                    .preview
                    .as_ref()
                    .or(prompt.details.as_ref())
                    .and_then(aiden_shared::tool_approval_preview::parse_tool_approval_preview);
                self.approvals_of(&chat_id).present(pending, 1);
            }
            GenerationEventBody::ApprovalWithdrawn { approval_id, .. } => {
                self.approvals_of(&chat_id).withdraw(&approval_id);
            }
            GenerationEventBody::Done(mut end) => {
                if end.content.is_none() {
                    end.content = Some(JsString::from(live.text.as_str()));
                }
                self.finish_turn(&chat_id, &end, None);
                if !end.cancelled {
                    self.send_next_queued(&chat_id);
                }
            }
            GenerationEventBody::Error { message, end } => {
                self.finish_turn(&chat_id, &end, Some(message));
            }
            _ => {}
        }
    }

    /// Sends the first message queued behind `chat_id`'s finished reply.
    fn send_next_queued(&mut self, chat_id: &str) {
        let Some(queue) = self.queued.get_mut(chat_id) else { return };
        if queue.is_empty() {
            self.queued.remove(chat_id);
            return;
        }
        let next = queue.remove(0);
        if queue.is_empty() {
            self.queued.remove(chat_id);
        }
        if let Err(error) = self.start_turn(chat_id, &next.text) {
            // Put it back at the head so nothing typed is lost.
            self.queued.entry(chat_id.to_owned()).or_default().insert(0, next);
            self.toast_error_now(&error, None);
        }
    }

    /// Saves the settled reply (`persistAssistant`: model, timeline, `providerFailure`,
    /// `turnStats`; nothing when the run left nothing to show) and shows its error, if any.
    fn finish_turn(
        &mut self,
        chat_id: &str,
        end: &aiden_generation_core::contracts::GenerationEnd,
        error: Option<String>,
    ) {
        let Some(live) = self.live.remove(chat_id) else { return };
        let failure = aiden_shared::provider_failure::parse_provider_failure_v1(end.provider_failure.as_ref());
        if aiden_chat_orchestration::reply::should_save_reply(end) {
            let message = aiden_chat_orchestration::reply::assistant_reply(
                &self.env.ids.uuid(),
                end,
                Some(live.model.as_str()),
                self.now() as f64,
            );
            if let Err(e) = self.services.chats.append_message(&live.chat_id, &message, AppendMeta::default()) {
                self.toast_error_now("The reply could not be saved.", Some(&e.to_string()));
            }
        }
        // A persisted provider failure replaces the transient stream error.
        match error.filter(|_| failure.is_none()) {
            Some(error) => {
                self.turn_errors.insert(chat_id.to_owned(), error);
            }
            None => {
                self.turn_errors.remove(chat_id);
            }
        }
        let approvals = self.approvals_of(chat_id);
        if approvals.pending.is_some() {
            *approvals = ApprovalsState::default();
        }
        self.reload_chats();
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
    }

    /// Saves the model selection to settings (`lastProviderId`, `lastModel`).
    pub fn save_selection(&mut self) {
        if self.selection.model.is_empty() {
            return;
        }
        let patch = aiden_json::json!({
            "lastProviderId": self.selection.provider_id,
            "lastModel": self.selection.model,
        });
        if let Err(e) = self.services.settings.set(&patch) {
            self.toast_error_now("The model choice could not be saved.", Some(&e.to_string()));
        }
        if let Ok(settings) = self.services.settings.get() {
            self.settings = Some(settings);
        }
    }

    /// A new Providers request id.
    pub fn next_request_id(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }

    /// The write allowlist this app runs under.
    pub const fn allowlist() -> WriteAllowlist {
        WriteAllowlist::desktop()
    }
}

/// The generation owner of this window.
pub fn owner() -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Renderer, id: DOCUMENT_ID.to_owned() }
}

/// `AppSpec::poll`: drains background events, expires toasts, ticks the approval tint.
pub fn poll(s: &mut App, _now: f64, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    while let Ok(event) = s.services.events.try_recv() {
        s.apply_event(event, tx);
        changed = true;
    }
    if let Some(size) = s.viewport_seen.get().filter(|size| *size != s.viewport) {
        s.set_viewport(size, tx);
        s.sync();
        changed = true;
    }
    if let Some(dark) = s.system_dark_seen.get().filter(|dark| *dark != s.env.dark) {
        // The system switched light/dark: "System" appearance follows it.
        s.env.dark = dark;
        s.apply_appearance();
        s.sync();
        changed = true;
    }
    let now = s.now();
    let before = s.toasts.clone();
    s.toasts.tick(now as f64);
    changed |= s.toasts != before;
    if !s.toasts.ids().is_empty() {
        // Sonner's timers are coarse; a quarter second keeps exits on time without busy frames.
        tx.wake_after(std::time::Duration::from_millis(250));
    }
    if s.live.values().any(|l| l.retry.is_some()) {
        // The retry countdown ticks in whole seconds.
        s.sync();
        changed = true;
        tx.wake_after(std::time::Duration::from_millis(250));
    }
    // The transcript's layout effects: the live reply's reveal gates and handed-over rows.
    if let Some(next) = aiden_feature_transcript::sync(s) {
        let wait = (next - s.now() as f64).clamp(1.0, 1_000.0);
        tx.wake_after(std::time::Duration::from_millis(wait as u64));
        changed = true;
    }
    if let Some(left) = s.approvals.tick(now) {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(left.max(1)).unwrap_or(1)));
    }
    changed
}

/// One stored message for the transcript, normalized on read as the TS store's `readChat` does
/// (`parseStoredMessageFields`, `parseStoredAssistantProtocol`): an invalid attachment list or
/// timeline is dropped on its own and the message stays. As a backstop, a message the typed model
/// still rejects keeps its id, role, text and time rather than disappearing.
pub fn stored_message(raw: &Value) -> Option<ChatMessage> {
    if let Ok(message) = aiden_json::from_value::<ChatMessage>(raw.clone()) {
        return Some(message);
    }
    let mut object = raw.as_object()?.clone();
    match aiden_chats::message_fields::safe_stored_attachments(object.get("attachments")) {
        Some(list) => {
            object.insert("attachments", Value::Array(list));
        }
        None => {
            object.remove("attachments");
        }
    }
    let content_len = object.get("content").and_then(Value::as_str).map(|c| c.encode_utf16().count() as f64);
    let reasoning_len = object.get("reasoning").and_then(Value::as_str).map(|c| c.encode_utf16().count() as f64);
    let timeline = object.get("timeline").and_then(|t| {
        aiden_generation_core::timeline::parse_generation_timeline_value(
            t,
            content_len,
            reasoning_len,
            &aiden_generation_core::recaps::NoRecaps,
        )
    });
    match timeline {
        Some(t) => {
            object.insert("timeline", t);
        }
        None => {
            object.remove("timeline");
        }
    }
    if let Ok(message) = aiden_json::from_value::<ChatMessage>(Value::Object(object.clone())) {
        return Some(message);
    }
    let mut minimal = aiden_json::Object::new();
    for key in ["id", "role", "content", "createdAt", "reasoning"] {
        if let Some(v) = object.get(key) {
            minimal.insert(key, v.clone());
        }
    }
    aiden_json::from_value::<ChatMessage>(Value::Object(minimal)).ok()
}
