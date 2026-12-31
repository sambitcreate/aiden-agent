//! Host traits and shared view models for `aiden-feature-scheduled`.

use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::types::{
    ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission, ScheduledTaskQuietHours, ScheduledTaskSettings,
};
use aiden_ui::{Motion, Pal, Type};

/// Shared look tokens passed from the desktop host (same `Pal` + `Type` as `aiden-feature-settings`).
#[derive(Clone)]
pub struct ScheduledLook {
    pub p: Pal,
    pub t: Type,
    /// Menus and dialogs animate with the app's motion tokens.
    pub m: Motion,
    /// The window size dialogs centre in.
    pub viewport: (f32, f32),
    /// The page header's left and right padding: it is the window's top bar, so a collapsed
    /// sidebar and the window's own buttons move its ends (`ScrollArea title`).
    pub header_pads: (f32, f32),
}

impl ScheduledLook {
    pub fn new(p: Pal, t: Type) -> Self {
        Self { p, t, m: Motion::new(false), viewport: (1280.0, 860.0), header_pads: (28.0, 16.0) }
    }

    /// The same look with the window's header padding.
    pub fn with_header_pads(mut self, left: f32, right: f32) -> Self {
        self.header_pads = (left, right);
        self
    }

    /// The same look with the app's motion tokens.
    #[must_use]
    pub fn with_motion(mut self, m: Motion) -> Self {
        self.m = m;
        self
    }

    /// The same look laid out in a window of `viewport`.
    #[must_use]
    pub fn with_viewport(mut self, viewport: (f32, f32)) -> Self {
        self.viewport = viewport;
        self
    }
}

/// Live Keep-awake status snapshot shown in Settings → Scheduled tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepAwakeStatusView {
    pub supported: bool,
    pub enabled: bool,
    pub holding: bool,
    pub paused_while_idle: bool,
    /// Legacy count of chats holding the computer awake (added to `counts["chat"]`).
    pub active_chats: usize,
    /// Legacy count of background jobs holding the computer awake (added to `counts["job"]`).
    pub active_tasks: usize,
    /// TS `KeepAwakeStatus.counts`: how many distinct things of each reason kind hold it now
    /// (`chat`, `job`, `check`, `goal`, `usage-limit`, `check-back`, `wake-up`).
    pub counts: std::collections::BTreeMap<String, usize>,
}

impl Default for KeepAwakeStatusView {
    fn default() -> Self {
        Self {
            supported: true,
            enabled: true,
            holding: false,
            paused_while_idle: false,
            active_chats: 0,
            active_tasks: 0,
            counts: std::collections::BTreeMap::new(),
        }
    }
}

impl KeepAwakeStatusView {
    /// The Settings row's view of one controller status (TS `KeepAwakeStatus`).
    pub fn from_status(status: &aiden_keep_awake::KeepAwakeStatus) -> Self {
        Self {
            supported: status.supported,
            enabled: status.enabled,
            holding: status.holding,
            paused_while_idle: status.paused_while_idle,
            active_chats: 0,
            active_tasks: 0,
            counts: status.counts.clone(),
        }
    }
}

/// One change of Settings → Scheduled tasks (`Partial<ScheduledTaskSettings>`): what the banner's
/// Retry saves again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledSettingChange {
    Enabled(bool),
    Mode(ScheduledTaskMode),
    Permission(ScheduledTaskPermission),
    DefaultMcp(bool),
    DefaultNotify(bool),
    Timezone(String),
    KeepAwake(bool),
    KeepAwakeForBotRoutines(bool),
    CheckBacks(bool),
}

impl ScheduledSettingChange {
    /// `scheduledSaveFailure`.
    #[must_use]
    pub const fn failure(&self) -> &'static str {
        match self {
            Self::Enabled(_) => "Couldn’t change whether scheduled tasks are enabled.",
            Self::Mode(_) => "Couldn’t change the default task mode.",
            Self::Permission(_) | Self::DefaultMcp(true) => "Couldn’t change the default permission.",
            Self::DefaultMcp(false) => "Couldn’t change default connector access.",
            Self::DefaultNotify(_) => "Couldn’t change scheduled task notifications.",
            Self::Timezone(_) => "Couldn’t save the default timezone.",
            Self::KeepAwake(_) => "Couldn’t change whether Aiden keeps this computer awake.",
            Self::CheckBacks(_) => "Couldn’t change whether chats can check back.",
            Self::KeepAwakeForBotRoutines(_) => "Couldn’t update scheduled task settings.",
        }
    }

    /// Saves the change through `host`, replacing whatever failed before.
    pub fn save<H: ScheduledSettingsHost>(self, host: &mut H) {
        host.scheduled_settings_state_mut().save_error = None;
        match self {
            Self::Enabled(on) => host.scheduled_settings_set_enabled(on),
            Self::Mode(mode) => host.scheduled_settings_set_mode(mode),
            Self::Permission(permission) => host.scheduled_settings_set_permission(permission),
            Self::DefaultMcp(on) => host.scheduled_settings_set_default_mcp(on),
            Self::DefaultNotify(on) => host.scheduled_settings_set_default_notify(on),
            Self::Timezone(zone) => host.scheduled_settings_set_timezone(zone),
            Self::KeepAwake(on) => host.scheduled_settings_set_keep_awake(on),
            Self::KeepAwakeForBotRoutines(on) => host.scheduled_settings_set_keep_awake_for_bot_routines(on),
            Self::CheckBacks(on) => host.scheduled_settings_set_check_backs(on),
        }
    }
}

/// A change that did not save, and what the banner says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledSaveError {
    pub message: String,
    pub change: ScheduledSettingChange,
}

impl ScheduledSaveError {
    /// The authored failure followed by the host's own reason.
    #[must_use]
    pub fn new(change: ScheduledSettingChange, cause: &str) -> Self {
        let (failure, cause) = (change.failure(), cause.trim());
        let message =
            if cause.is_empty() || cause == failure { failure.to_owned() } else { format!("{failure} {cause}") };
        Self { message, change }
    }
}

/// Interactive UI state for Settings → Scheduled tasks.
#[derive(Clone)]
pub struct ScheduledSettingsPageState {
    /// `saveError`: the change that did not save, shown in the page's banner.
    pub save_error: Option<ScheduledSaveError>,
    /// `timezoneError`: the Default timezone was left empty.
    pub timezone_empty: bool,
    pub settings: ScheduledTaskSettings,
    pub tasks: Vec<ScheduledTask>,
    pub enabled_mcp_count: usize,
    /// `mcpServers.isError`: the connector inventory failed to load.
    pub mcp_unavailable: bool,
    pub keep_awake: KeepAwakeStatusView,
    /// The Default timezone input; committed on blur or Enter.
    pub timezone_edit: rune::TextEdit,
    pub timezone_focused: bool,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<String>,
    /// The task the Current tasks delete confirmation is asking about.
    pub removing_task_id: Option<String>,
    pub remove_dialog: aiden_ui::components::overlay::DialogState,
    /// `tasks.isError`: the Current tasks list failed to load.
    pub tasks_error: bool,
    /// The open select (`Default task mode` / `Default permission`).
    pub open_select: Option<&'static str>,
    pub menu_highlight: Option<usize>,
    /// The open "About …" hint.
    pub open_hint: aiden_ui::info_hint::OpenHint,
    /// The New task defaults card.
    pub defaults_fold: aiden_ui::components::settings::DisclosureOpenState,
}

impl ScheduledSettingsPageState {
    /// The page closes: its banner, its empty-timezone line, its Remove question and its fold end.
    pub fn leave(&mut self) {
        self.save_error = None;
        self.timezone_empty = false;
        self.removing_task_id = None;
        self.defaults_fold.reset();
    }

    /// Shows the saved settings. A saved default timezone that changed replaces what the field holds.
    pub fn show_settings(&mut self, saved: ScheduledTaskSettings) {
        if saved.default_timezone != self.settings.default_timezone {
            let focused = self.timezone_edit.focused;
            self.timezone_edit = rune::TextEdit::new(saved.default_timezone.clone());
            self.timezone_edit.focused = focused;
            self.timezone_empty = false;
        }
        self.settings = saved;
    }
}

impl std::fmt::Debug for ScheduledSettingsPageState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduledSettingsPageState")
            .field("settings", &self.settings)
            .field("tasks", &self.tasks.len())
            .field("timezone_edit", &self.timezone_edit.text)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl Default for ScheduledSettingsPageState {
    fn default() -> Self {
        let settings = ScheduledTaskSettings::default();
        let timezone_edit = rune::TextEdit::new(settings.default_timezone.clone());
        Self {
            save_error: None,
            timezone_empty: false,
            settings,
            tasks: Vec::new(),
            enabled_mcp_count: 0,
            mcp_unavailable: false,
            keep_awake: KeepAwakeStatusView::default(),
            timezone_edit,
            timezone_focused: false,
            loading: false,
            saving: false,
            error: None,
            removing_task_id: None,
            remove_dialog: aiden_ui::components::overlay::DialogState::default(),
            tasks_error: false,
            open_select: None,
            menu_highlight: None,
            open_hint: aiden_ui::info_hint::OpenHint::default(),
            defaults_fold: aiden_ui::components::settings::DisclosureOpenState::default(),
        }
    }
}

/// Host trait for Settings → Scheduled tasks.
pub trait ScheduledSettingsHost: 'static {
    fn scheduled_settings_state(&self) -> &ScheduledSettingsPageState;
    /// The same state, for text input and the delete confirmation.
    fn scheduled_settings_state_mut(&mut self) -> &mut ScheduledSettingsPageState;
    fn scheduled_settings_set_enabled(&mut self, enabled: bool);
    fn scheduled_settings_set_mode(&mut self, mode: ScheduledTaskMode);
    fn scheduled_settings_set_permission(&mut self, permission: ScheduledTaskPermission);
    fn scheduled_settings_set_default_mcp(&mut self, enabled: bool);
    fn scheduled_settings_set_default_notify(&mut self, enabled: bool);
    fn scheduled_settings_set_timezone(&mut self, tz: String);
    fn scheduled_settings_set_check_backs(&mut self, enabled: bool);
    fn scheduled_settings_set_keep_awake(&mut self, enabled: bool);
    /// "Keep awake for upcoming Bot routines" (`keepAwakeForBotRoutines`, AC-only).
    fn scheduled_settings_set_keep_awake_for_bot_routines(&mut self, enabled: bool);
    /// "Manage <task>": opens the Scheduled view (`navigate({ to: "/scheduled" })`).
    fn scheduled_settings_open_tasks_view(&mut self);
    fn scheduled_settings_retry(&mut self);
    /// The Current tasks delete confirmation's Delete (`scheduleApi.remove`); a failure stays in
    /// the confirmation.
    fn scheduled_settings_delete_task(&mut self, task_id: String) -> Result<(), String> {
        let st = self.scheduled_settings_state_mut();
        st.tasks.retain(|task| task.id != task_id);
        Ok(())
    }
}

/// One routine of a Bot, listed under the scheduled tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledBotRoutineItem {
    pub bot_id: String,
    pub bot_name: String,
    pub routine_id: String,
    pub name: String,
    /// When it runs ("Weekdays at 9:00 AM").
    pub label: String,
    pub enabled: bool,
    /// The revision Run now and Pause act on.
    pub updated_at: i64,
}

/// The Notification settings popover: quiet hours and the daily alert limit.
#[derive(Clone)]
pub struct NotificationSettingsDraft {
    pub open: bool,
    pub quiet_enabled: bool,
    pub quiet_start: rune::TextEdit,
    pub quiet_end: rune::TextEdit,
    pub daily_limit: rune::TextEdit,
    pub focused: Option<&'static str>,
}

impl Default for NotificationSettingsDraft {
    fn default() -> Self {
        Self {
            open: false,
            quiet_enabled: false,
            quiet_start: rune::TextEdit::new("22:00"),
            quiet_end: rune::TextEdit::new("07:00"),
            daily_limit: rune::TextEdit::new("20"),
            focused: None,
        }
    }
}

/// Interactive UI state for the main Scheduled tasks view & editor.
#[derive(Clone, Default)]
pub struct ScheduledViewState {
    pub tasks: Vec<ScheduledTask>,
    /// Every Bot's routines (`useAllBotRoutines`).
    pub bot_routines: Vec<ScheduledBotRoutineItem>,
    /// The routine whose Run now or Pause is in flight (`busyRoutineId`).
    pub busy_routine_id: Option<String>,
    pub notification_popover: NotificationSettingsDraft,
    /// `tasks.isLoading`.
    pub loading: bool,
    /// `tasks.isError`: the authoritative task list failed to load.
    pub tasks_error: Option<String>,
    /// The scheduler settings (`useScheduledTaskSettings`); `None` while loading.
    pub settings: Option<ScheduledTaskSettings>,
    /// `settings.isError`.
    pub settings_error: Option<String>,
    pub filter_tab: ScheduledFilterTab,
    /// The list search field.
    pub search: rune::TextEdit,
    pub search_focused: bool,
    pub selected_task_id: Option<String>,
    /// The task whose pause/resume/run is in flight (`busyTaskId`).
    pub busy_task_id: Option<String>,
    /// `enablingAll`: Turn on is saving.
    pub enabling_all: bool,
    /// The task the delete confirmation is asking about.
    pub removing_task_id: Option<String>,
    pub remove_dialog: aiden_ui::components::overlay::DialogState,
    /// The header's "More ways to create a scheduled task" menu.
    pub create_menu_open: bool,
    /// The row whose Actions menu is open.
    pub row_menu_task_id: Option<String>,
    pub menu_highlight: Option<usize>,
    pub workspaces: Vec<crate::task_view::EditorWorkspace>,
    /// The workspace a new task starts in (`useActiveWorkspace().activeId`).
    pub active_workspace_id: Option<String>,
    pub mcp_servers: Vec<crate::task_view::EditorMcpServer>,
    /// `mcpServers.isLoading`.
    pub mcp_loading: bool,
    /// `mcpServers.isError`.
    pub mcp_unavailable: bool,
    pub providers: Vec<crate::task_view::EditorProvider>,
    /// `settings.hiddenModelsByProvider` (array or rule shapes, as stored).
    pub hidden_models: Option<aiden_json::Value>,
    /// Device-local model names by provider then model id (`models:info`).
    pub model_names: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    /// `settings.lastProviderId`: the app default provider.
    pub last_provider_id: Option<String>,
    /// `readModelSelection()`: the chat model picker's live selection.
    pub live_selection: Option<crate::task_view::ProviderModelSelection>,
    /// The open editor (`editing`), if any.
    pub editor: Option<crate::editor::ScheduledEditorState>,
    /// The selected link task's link state, shown in the task details' link panel.
    pub link_state: Option<TaskLinkStateView>,
    /// The link (and optional signing secret) shown once after Create or Rotate.
    pub link_revealed: Option<TaskLinkRevealView>,
    pub link_error: Option<String>,
    pub link_working: bool,
    pub busy: bool,
}

impl std::fmt::Debug for ScheduledViewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduledViewState")
            .field("tasks", &self.tasks.len())
            .field("filter_tab", &self.filter_tab)
            .field("search", &self.search.text)
            .field("selected_task_id", &self.selected_task_id)
            .field("editor_open", &self.editor.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScheduledFilterTab {
    #[default]
    All,
    Active,
    Paused,
}

impl ScheduledFilterTab {
    /// The `Segmented` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Active => "active",
            Self::Paused => "paused",
        }
    }
}

/// One recent call in a link task's delivery log (`TaskLinkLogEntry`, newest first in the panel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLinkLogView {
    pub at: i64,
    pub outcome: String,
    pub preview: String,
    pub repeats: Option<u32>,
}

/// A link task's link state (`schedule:trigger-link:state`): never the link itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskLinkStateView {
    pub has_link: bool,
    pub needs_new_link: bool,
    pub listener_on: bool,
    pub log: Vec<TaskLinkLogView>,
}

/// A link shown once after Create or Rotate (`rotateTaskTriggerLink`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskLinkRevealView {
    pub url: String,
    pub secret: Option<String>,
}

/// Host trait for the main Scheduled tasks view & editor. The view and editor logic live in
/// this crate; the host supplies state and the side effects (storage, scripts, navigation).
pub trait ScheduledViewHost: 'static {
    fn scheduled_view_state(&self) -> &ScheduledViewState;
    /// The same state, for text input and editor choices.
    fn scheduled_view_state_mut(&mut self) -> &mut ScheduledViewState;

    fn scheduled_set_tab(&mut self, tab: ScheduledFilterTab) {
        self.scheduled_view_state_mut().filter_tab = tab;
    }
    fn scheduled_set_search(&mut self, query: String) {
        self.scheduled_view_state_mut().search = rune::TextEdit::new(query);
    }
    fn scheduled_select_task(&mut self, task_id: Option<String>) {
        {
            let st = self.scheduled_view_state_mut();
            st.selected_task_id = task_id.clone();
            st.link_state = None;
            st.link_revealed = None;
            st.link_error = None;
        }
        if let Some(id) = task_id.as_deref()
            && self.scheduled_view_state().tasks.iter().any(|task| {
                task.id == id
                    && matches!(task.trigger, Some(aiden_schedule::trigger::ScheduledTaskTrigger::Webhook { .. }))
            })
        {
            self.scheduled_refresh_trigger_link_state(id);
        }
    }
    /// Read a link task's link state (`schedule:trigger-link:state`), never the link itself.
    fn scheduled_trigger_link_state(&mut self, _task_id: &str) -> Result<TaskLinkStateView, String> {
        Err("Aiden couldn't read the task's link.".to_owned())
    }
    /// Make or rotate a link task's link (`schedule:trigger-link:rotate`): shown once.
    fn scheduled_rotate_trigger_link(&mut self, _task_id: &str) -> Result<TaskLinkRevealView, String> {
        Err("Couldn't make a link.".to_owned())
    }
    /// Reads and stores the selected link task's link state. A failed read keeps what is shown.
    fn scheduled_refresh_trigger_link_state(&mut self, task_id: &str) {
        if let Ok(state) = self.scheduled_trigger_link_state(task_id) {
            self.scheduled_view_state_mut().link_state = Some(state);
        }
    }
    /// The link panel's Create or Rotate: the new link is shown once, then its state is read again.
    /// A link shown earlier stays when a new one can't be made.
    fn scheduled_press_rotate_link(&mut self, task_id: &str) {
        self.scheduled_view_state_mut().link_error = None;
        let state = match self.scheduled_rotate_trigger_link(task_id) {
            Ok(reveal) => {
                self.scheduled_view_state_mut().link_revealed = Some(reveal);
                self.scheduled_trigger_link_state(task_id)
            }
            Err(error) => Err(error),
        };
        let st = self.scheduled_view_state_mut();
        match state {
            Ok(state) => st.link_state = Some(state),
            Err(error) => st.link_error = Some(error),
        }
    }
    /// "Set up with controls": a new task prefilled from the scheduler defaults.
    fn scheduled_open_new(&mut self) {
        crate::editor::open_new(self.scheduled_view_state_mut());
    }
    /// Edit: the stored task as editor input (legacy tasks inherit every enabled connector).
    fn scheduled_open_edit(&mut self, task_id: String) {
        crate::editor::open_edit(self.scheduled_view_state_mut(), &task_id);
    }
    /// "Create with Aiden" / "Ask Aiden" / a suggestion: the assistant composer, optionally
    /// prefilled (`requestAssistantAutomationComposer`).
    fn scheduled_create_with_aiden(&mut self, suggestion: Option<String>);
    fn scheduled_pause_task(&mut self, task_id: String);
    fn scheduled_resume_task(&mut self, task_id: String);
    fn scheduled_run_now(&mut self, task_id: String);
    fn scheduled_delete_task(&mut self, task_id: String);
    /// Open chat: the task's origin chat, else its dedicated chat.
    fn scheduled_open_chat(&mut self, _task_id: String) {}
    /// "Turn on" in the paused callout (`scheduleApi.settings({ enabled: true })`).
    fn scheduled_enable_all(&mut self) {
        if let Some(settings) = self.scheduled_view_state_mut().settings.as_mut() {
            settings.enabled = true;
        }
    }
    /// Retry after the task list or settings failed to load.
    fn scheduled_retry(&mut self) {}

    fn scheduled_editor_set_name(&mut self, name: String) {
        if let Some(ed) = self.scheduled_view_state_mut().editor.as_mut() {
            ed.name = rune::TextEdit::new(name);
        }
    }
    fn scheduled_editor_set_prompt(&mut self, prompt: String) {
        if let Some(ed) = self.scheduled_view_state_mut().editor.as_mut() {
            ed.prompt = rune::TextEdit::new(prompt);
        }
    }
    fn scheduled_editor_set_cron(&mut self, cron: String) {
        if let Some(ed) = self.scheduled_view_state_mut().editor.as_mut() {
            ed.custom_cron = rune::TextEdit::new(cron);
        }
    }
    /// One editor choice (mode, permission, connector, select value…).
    fn scheduled_editor_action(&mut self, action: crate::editor::EditorAction) {
        let now_ms = self.scheduled_now_ms();
        crate::editor::apply(self.scheduled_view_state_mut(), now_ms, action);
    }
    /// The dialog's first confirm: prepares a script for review, then shows the review.
    fn scheduled_editor_review(&mut self) {
        crate::editor::review(self);
    }
    fn scheduled_editor_back_to_edit(&mut self) {
        if let Some(ed) = self.scheduled_view_state_mut().editor.as_mut() {
            ed.reviewing = false;
        }
    }
    /// The review's Create/Save task: persist [`crate::editor::ScheduledEditorState::save_input`];
    /// on failure set `save_error` and keep the editor open.
    fn scheduled_editor_save(&mut self);
    fn scheduled_editor_close(&mut self) {
        let st = self.scheduled_view_state_mut();
        if st.editor.as_ref().is_some_and(|ed| !ed.saving) {
            st.editor = None;
        }
    }
    /// The upcoming runs the editor previews (`schedule:preview`, three runs).
    fn scheduled_preview(&self, cron: &str, timezone: &str) -> Result<Vec<i64>, String> {
        aiden_schedule::cron::next_scheduled_runs(cron, timezone, 3, self.scheduled_now_ms())
    }
    /// Binds a script for review (`schedule:prepareScript`): the main-owned selection and its
    /// location label.
    fn scheduled_prepare_script(
        &mut self,
        _script: &str,
        _workspace_id: Option<&str>,
    ) -> Result<crate::editor::PreparedScript, String> {
        Err("Could not prepare this script for review.".to_owned())
    }
    /// Find sources for a connected-app trigger (`schedule:findTriggerConnectorSources`).
    fn scheduled_find_connector_sources(&mut self) -> Result<crate::editor::ConnectorSourceList, String> {
        Err("Aiden couldn't list sources.".to_owned())
    }
    /// Find sources away from the window, then answers with
    /// [`crate::editor::EditorAction::SourcesFound`]: each Mail connector can take seconds.
    fn scheduled_start_find_connector_sources(&mut self) {
        let found = self.scheduled_find_connector_sources();
        self.scheduled_editor_action(crate::editor::EditorAction::SourcesFound(found));
    }
    /// "Use its own chat" for a task made in a chat (`scheduleApi.useOwnChat`).
    fn scheduled_use_own_chat(&mut self) -> Result<(), String> {
        Err("Couldn’t change where this task posts.".to_owned())
    }
    /// Dry-runs a task's JavaScript (`schedule:testCodemode`) away from the window, then answers
    /// with [`crate::editor::EditorAction::CodemodeTested`] carrying the same `target` and `run`.
    fn scheduled_start_codemode_test(
        &mut self,
        target: crate::editor::CodemodeTarget,
        run: u64,
        input: AppTestCodemodeInput,
    );
    /// Lists what a connected MCP server can push (`schedule:mcpEvents`) away from the window,
    /// then answers with [`crate::editor::EditorAction::McpEventsLoaded`] carrying the same `run`.
    fn scheduled_start_mcp_events(&mut self, run: u64, server_id: String);
    /// Saves quiet hours and the daily alert limit; says what went wrong itself and returns
    /// whether they were saved.
    fn scheduled_save_notification_settings(&mut self, quiet_hours: ScheduledTaskQuietHours, daily_limit: u32) -> bool;
    /// Run now on a Bot's routine.
    fn scheduled_run_bot_routine(&mut self, routine: &ScheduledBotRoutineItem);
    /// Pauses or resumes a Bot's routine.
    fn scheduled_toggle_bot_routine(&mut self, routine: &ScheduledBotRoutineItem, enabled: bool);
    /// Opens the Bot's chat (`/bots/<id>/chat`).
    fn scheduled_open_bot(&mut self, bot_id: &str);
    /// The app clock's milliseconds (`aiden_core::Clock`), for relative next-run labels and previews.
    fn scheduled_now_ms(&self) -> i64;
}
