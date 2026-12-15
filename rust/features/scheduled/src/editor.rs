//! The scheduled task editor (`renderer/components/scheduled-task-editor.tsx`): a large dialog
//! with the task, its timing (schedule or trigger), run context and access, then a review step.
//!
//! Text fields live in [`rune::TextEdit`]s that Rune edits in place; [`ScheduledEditorState::effective`]
//! folds them into the draft whenever the editor reads it, the way React's `onChange` handlers
//! keep `draft` current.

use std::rc::Rc;

use aiden_schedule::trigger::{
    ConnectorWatchCondition, SCHEDULED_TASK_CONNECTOR_INTERVALS, SCHEDULED_TASK_WATCH_INTERVALS,
    ScheduledTaskConnectorSourceLabels, ScheduledTaskTrigger, ScheduledTaskWatchSource,
    format_scheduled_task_trigger_label, format_watch_interval, parse_watch_url,
};
use aiden_schedule::types::{ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Density, Focus, SelectSize, input_submitting, select_trigger, textarea};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog,
    dialog_footer, menu,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::host::{ScheduledLook, ScheduledViewHost, ScheduledViewState};
use crate::task_view::{
    ACP_HARNESS_PROVIDER_IDS, CONNECTOR_FILTER_CHARS, CONNECTOR_TIMEZONE_CHARS, EditorProvider, ScheduleCadenceKind,
    ScheduleDraft, connector_trigger_ready, cron_from_schedule_draft, format_schedule, new_connector_trigger,
    parse_link_filter_lines, schedule_draft_from_cron, scheduled_task_mcp_server_choices,
    scheduled_task_provider_guardrail, scheduled_task_provider_model_options, scheduled_task_provider_pin, time_fields,
    uses_legacy_inherited_mcp,
};

/// The editor dialog's key.
pub const EDITOR_KEY: &str = "scheduled-task-editor";
/// `APP_DEFAULT_PROVIDER_CHOICE`.
pub const APP_DEFAULT_PROVIDER: &str = "__app_default__";
/// The workspace select's "No workspace" value.
pub const NO_WORKSPACE: &str = "__none__";
/// The most connectors one task may call.
pub const MAX_MCP_SERVERS: usize = 16;

/// `CADENCE_OPTIONS`.
pub const CADENCE_OPTIONS: [(ScheduleCadenceKind, &str); 7] = [
    (ScheduleCadenceKind::Minutes, "Every few minutes"),
    (ScheduleCadenceKind::Hourly, "Every hour"),
    (ScheduleCadenceKind::Daily, "Every day"),
    (ScheduleCadenceKind::Weekdays, "Weekdays"),
    (ScheduleCadenceKind::Weekly, "Every week"),
    (ScheduleCadenceKind::Monthly, "Every month"),
    (ScheduleCadenceKind::Custom, "Custom schedule"),
];

/// `WEEKDAYS`.
pub const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// A connected-app source Find sources offers (`BotConnectorWatchSourceChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorSourceChoice {
    pub id: String,
    /// `mail_messages` or `calendar_upcoming`.
    pub template_id: String,
    pub provider_label: String,
    pub account_label: String,
    pub resource_label: String,
    pub available: bool,
}

/// `BotConnectorWatchSourceList`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorSourceList {
    pub choices: Vec<ConnectorSourceChoice>,
    pub unavailable_reasons: Vec<String>,
}

/// `scheduleApi.prepareScript`'s result: the reviewed file's selection token and label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedScript {
    pub selection: String,
    pub label: String,
}

/// Every `Select` the editor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorSelect {
    When,
    Repeat,
    Minute,
    Weekday,
    MonthDay,
    Timezone,
    Provider,
    Model,
    Workspace,
    Permission,
    WatchSource,
    WatchScript,
    WatchEvery,
    ConnectorKind,
    ConnectorSource,
    ConnectorEvery,
    LinkGap,
}

impl EditorSelect {
    /// The trigger's key.
    pub fn key(self) -> &'static str {
        match self {
            Self::When => "sched-editor-when",
            Self::Repeat => "sched-editor-repeat",
            Self::Minute => "sched-editor-minute",
            Self::Weekday => "sched-editor-weekday",
            Self::MonthDay => "sched-editor-month-day",
            Self::Timezone => "sched-editor-timezone",
            Self::Provider => "sched-editor-provider",
            Self::Model => "sched-editor-model",
            Self::Workspace => "sched-editor-workspace",
            Self::Permission => "sched-editor-permission",
            Self::WatchSource => "sched-editor-watch-source",
            Self::WatchScript => "sched-editor-watch-script",
            Self::WatchEvery => "sched-editor-watch-every",
            Self::ConnectorKind => "sched-editor-connector-kind",
            Self::ConnectorSource => "sched-editor-connector-source",
            Self::ConnectorEvery => "sched-editor-connector-every",
            Self::LinkGap => "sched-editor-link-gap",
        }
    }

    /// The trigger's accessible name (`SelectTrigger aria-label`).
    pub fn aria_label(self) -> &'static str {
        match self {
            Self::When => "When the task runs",
            Self::Repeat => "Scheduled task frequency",
            Self::Minute => "Minute past each hour",
            Self::Weekday => "Day of week",
            Self::MonthDay => "Day of month",
            Self::Timezone => "Scheduled task time zone",
            Self::Provider => "Scheduled task provider",
            Self::Model => "Scheduled task model",
            Self::Workspace => "Scheduled task workspace",
            Self::Permission => "Scheduled task permission",
            Self::WatchSource => "What the task checks",
            Self::WatchScript => "Script to run for each check",
            Self::WatchEvery => "How often to check",
            Self::ConnectorKind => "What the task watches",
            Self::ConnectorSource => "Connected source",
            Self::ConnectorEvery => "How often to check the connected app",
            Self::LinkGap => "Shortest gap between runs",
        }
    }
}

/// One editor choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorAction {
    SetMode(ScheduledTaskMode),
    /// A select's value.
    Choose(EditorSelect, String),
    ToggleSelect(EditorSelect),
    CloseSelect,
    Highlight(Option<usize>),
    ToggleMcp(String, bool),
    SetWebSearch(bool),
    SetNotify(bool),
    SetUnreadOnly(bool),
    ToggleAdvanced,
    /// Find sources finished.
    SourcesFound(Result<ConnectorSourceList, String>),
}

/// The open editor (`ScheduledTaskEditor`'s state).
#[derive(Clone, Default)]
pub struct ScheduledEditorState {
    /// The task as it was opened.
    pub initial: ScheduledTaskInput,
    /// TS `expectedUpdatedAt`: the revision the editor opened, sent with the save.
    pub opened_updated_at: Option<i64>,
    /// The non-text choices; text fields are folded in by [`Self::effective`].
    pub draft: ScheduledTaskInput,
    pub schedule: ScheduleDraft,
    pub reviewing: bool,
    pub script_label: Option<String>,
    pub preparing_script: bool,
    pub save_error: Option<String>,
    pub saving: bool,
    /// The task was approved with Aiden Assistant (`executionProfile === "assistant"`).
    pub assistant_owned: bool,
    /// `postsIn.chatTitle`: the chat the task was made in and posts into.
    pub posts_in_chat_title: Option<String>,
    pub posts_in_error: Option<String>,
    pub open_select: Option<EditorSelect>,
    pub highlight: Option<usize>,
    pub advanced_open: bool,
    pub connector_sources: Option<ConnectorSourceList>,
    pub connector_error: Option<String>,
    pub scripts: Vec<String>,
    pub name: TextEdit,
    pub prompt: TextEdit,
    pub script: TextEdit,
    pub custom_cron: TextEdit,
    pub minutes: TextEdit,
    pub time: TextEdit,
    pub watch_url: TextEdit,
    pub sender: TextEdit,
    pub subject: TextEdit,
    pub look_ahead: TextEdit,
    pub calendar_timezone: TextEdit,
    pub link_filters: TextEdit,
    pub link_fields: TextEdit,
    pub link_dedupe: TextEdit,
    pub link_signature: TextEdit,
    pub focused: Option<&'static str>,
    pub dialog: DialogState,
}

impl std::fmt::Debug for ScheduledEditorState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduledEditorState")
            .field("draft", &self.draft)
            .field("schedule", &self.schedule)
            .field("reviewing", &self.reviewing)
            .field("save_error", &self.save_error)
            .finish_non_exhaustive()
    }
}

impl Default for ScheduleDraft {
    fn default() -> Self {
        schedule_draft_from_cron("0 9 * * 1-5")
    }
}

impl ScheduledEditorState {
    /// Open on `initial`: the script selection is dropped, a script is Full, and only an Ask Aiden
    /// task keeps connectors.
    pub fn new(initial: ScheduledTaskInput) -> Self {
        let mut draft = initial.clone();
        draft.script_selection = None;
        let is_script = initial.mode == Some(ScheduledTaskMode::Script);
        if is_script {
            draft.permission = Some(ScheduledTaskPermission::Full);
        }
        draft.mcp_server_ids =
            Some(if is_script { Vec::new() } else { initial.mcp_server_ids.clone().unwrap_or_default() });
        let mut state = Self { schedule: schedule_draft_from_cron(&initial.cron), initial, draft, ..Self::default() };
        state.dialog.open = true;
        state.name = TextEdit::new(&state.draft.name);
        state.prompt = TextEdit::new(state.draft.prompt.as_deref().unwrap_or(""));
        state.script = TextEdit::new(state.draft.script.as_deref().unwrap_or(""));
        state.load_schedule_texts();
        state.load_trigger_texts();
        state
    }

    fn load_schedule_texts(&mut self) {
        self.custom_cron = TextEdit::new(&self.schedule.custom_cron);
        self.minutes = TextEdit::new(self.schedule.minute_interval.to_string());
        self.time = TextEdit::new(&self.schedule.time);
    }

    fn load_trigger_texts(&mut self) {
        let trigger = self.draft.trigger.clone().flatten();
        let (mut url, mut sender, mut subject, mut look, mut tz) =
            (String::new(), String::new(), String::new(), String::new(), String::new());
        match &trigger {
            Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Url { url: u }, .. }) => {
                url.clone_from(u)
            }
            Some(ScheduledTaskTrigger::Connector { condition, .. }) => match condition {
                ConnectorWatchCondition::Email { sender: s, subject: j, .. } => {
                    sender = s.clone().unwrap_or_default();
                    subject = j.clone().unwrap_or_default();
                }
                ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
                    look = look_ahead_minutes.to_string();
                    tz.clone_from(timezone);
                }
            },
            _ => {}
        }
        self.watch_url = TextEdit::new(&url);
        self.sender = TextEdit::new(&sender);
        self.subject = TextEdit::new(&subject);
        self.look_ahead = TextEdit::new(&look);
        self.calendar_timezone = TextEdit::new(&tz);
        let (mut filters, mut fields, mut dedupe, mut signature) =
            (String::new(), String::new(), String::new(), String::new());
        if let Some(ScheduledTaskTrigger::Webhook {
            filters: link_filters,
            include_fields,
            dedupe_path,
            signature_header,
            ..
        }) = &trigger
        {
            filters = link_filters
                .as_ref()
                .map(|list| list.iter().map(|f| format!("{} = {}", f.path, f.equals)).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            fields = include_fields.as_ref().map(|list| list.join(", ")).unwrap_or_default();
            dedupe = dedupe_path.clone().unwrap_or_default();
            signature = signature_header.clone().unwrap_or_default();
        }
        self.link_filters = TextEdit::new(&filters);
        self.link_fields = TextEdit::new(&fields);
        self.link_dedupe = TextEdit::new(&dedupe);
        self.link_signature = TextEdit::new(&signature);
    }

    /// The schedule with the text fields applied (`updateSchedule` on every keystroke), and
    /// whether it changed since it was last folded.
    pub fn effective_schedule(&self) -> (ScheduleDraft, bool) {
        let mut s = self.schedule.clone();
        let mut changed = false;
        if self.custom_cron.text != s.custom_cron {
            s.cadence = ScheduleCadenceKind::Custom;
            s.custom_cron.clone_from(&self.custom_cron.text);
            return (s, true);
        }
        if s.cadence == ScheduleCadenceKind::Minutes
            && self.minutes.text != s.minute_interval.to_string()
            && let Ok(n) = self.minutes.text.trim().parse::<f64>()
            && n.is_finite()
        {
            #[allow(clippy::cast_possible_truncation, reason = "the cron clamps it to 2–59")]
            let n = n.round() as i64;
            s.minute_interval = n;
            changed = true;
        }
        let timed = matches!(
            s.cadence,
            ScheduleCadenceKind::Daily
                | ScheduleCadenceKind::Weekdays
                | ScheduleCadenceKind::Weekly
                | ScheduleCadenceKind::Monthly
        );
        if timed && self.time.text != s.time && !self.time.text.is_empty() && time_fields(&self.time.text).is_some() {
            s.time.clone_from(&self.time.text);
            changed = true;
        }
        if changed && s.cadence != ScheduleCadenceKind::Custom {
            s.custom_cron = cron_from_schedule_draft(&s);
        }
        (s, changed)
    }

    /// The draft with every text field applied: what Review checks and Save stores.
    pub fn effective(&self) -> ScheduledTaskInput {
        let mut d = self.draft.clone();
        d.name.clone_from(&self.name.text);
        d.prompt = Some(self.prompt.text.clone());
        d.script = Some(self.script.text.clone());
        let (schedule, changed) = self.effective_schedule();
        if changed {
            d.cron = cron_from_schedule_draft(&schedule);
        }
        if let Some(Some(trigger)) = d.trigger.as_mut() {
            match trigger {
                ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Url { url }, .. } => {
                    url.clone_from(&self.watch_url.text);
                }
                ScheduledTaskTrigger::Connector { condition, .. } => match condition {
                    ConnectorWatchCondition::Email { sender, subject, .. } => {
                        *sender = Some(self.sender.text.clone()).filter(|s| !s.is_empty());
                        *subject = Some(self.subject.text.clone()).filter(|s| !s.is_empty());
                    }
                    ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
                        *look_ahead_minutes = self.look_ahead.text.trim().parse().unwrap_or(0);
                        timezone.clone_from(&self.calendar_timezone.text);
                    }
                },
                ScheduledTaskTrigger::Webhook { filters, include_fields, dedupe_path, signature_header, .. } => {
                    let parsed = parse_link_filter_lines(&self.link_filters.text);
                    *filters = (!parsed.is_empty()).then_some(parsed);
                    let fields: Vec<String> = self
                        .link_fields
                        .text
                        .split(',')
                        .map(|field| field.trim().to_owned())
                        .filter(|field| !field.is_empty())
                        .collect();
                    *include_fields = (!fields.is_empty()).then_some(fields);
                    let dedupe = self.link_dedupe.text.trim();
                    *dedupe_path = (!dedupe.is_empty()).then(|| dedupe.to_owned());
                    let signature = self.link_signature.text.trim();
                    *signature_header = (!signature.is_empty()).then(|| signature.to_owned());
                }
                _ => {}
            }
        }
        d
    }

    /// Fold the text fields into the draft (before a choice that reads or replaces them).
    pub fn fold(&mut self) {
        let (schedule, _) = self.effective_schedule();
        self.draft = self.effective();
        self.schedule = schedule;
        self.load_schedule_texts();
    }

    /// The input Save stores.
    pub fn save_input(&self) -> ScheduledTaskInput {
        self.effective()
    }

    /// `trigger ?? undefined`.
    pub fn trigger(&self) -> Option<ScheduledTaskTrigger> {
        self.effective().trigger.flatten()
    }

    /// `scriptToPrepare`: the script Review binds, if the task runs one.
    pub fn script_to_prepare(&self) -> Option<String> {
        let d = self.effective();
        if d.mode == Some(ScheduledTaskMode::Script) {
            return Some(d.script.unwrap_or_default());
        }
        match d.trigger.flatten() {
            Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. }) => {
                Some(script)
            }
            _ => None,
        }
    }

    fn update_schedule(&mut self, update: impl FnOnce(&mut ScheduleDraft)) {
        update(&mut self.schedule);
        let cron = cron_from_schedule_draft(&self.schedule);
        if self.schedule.cadence != ScheduleCadenceKind::Custom {
            self.schedule.custom_cron.clone_from(&cron);
        }
        self.draft.cron = cron;
        self.load_schedule_texts();
    }

    fn set_trigger(&mut self, trigger: Option<ScheduledTaskTrigger>) {
        self.draft.trigger = Some(trigger);
        self.load_trigger_texts();
    }

    /// Leaving a trigger: `null` when the saved task had one (so main removes it), else unset.
    fn clear_trigger(&mut self) {
        self.draft.trigger = if self.initial.trigger.clone().flatten().is_some() { Some(None) } else { None };
        self.load_trigger_texts();
    }
}

/// The editor's validity (`valid`).
pub fn editor_valid(ed: &ScheduledEditorState, st: &ScheduledViewState, preview_error: Option<&str>) -> bool {
    let d = ed.effective();
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let llm = d.mode != Some(ScheduledTaskMode::Script);
    let trigger = d.trigger.clone().flatten();
    let saved_trigger = ed.initial.trigger.clone().flatten();
    let trigger_valid = match &trigger {
        None => true,
        Some(t) => {
            llm && match t {
                ScheduledTaskTrigger::Webhook { .. } => true,
                ScheduledTaskTrigger::Connector { .. } => connector_trigger_ready(t, saved_trigger.as_ref()),
                ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Url { url }, .. } => {
                    parse_watch_url(url).is_some()
                }
                ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { script }, .. } => {
                    !script.is_empty() && d.permission == Some(ScheduledTaskPermission::Full)
                }
            }
        }
    };
    let when_ok = if trigger.is_some() {
        trigger_valid
    } else {
        !d.cron.trim().is_empty()
            && d.timezone.as_deref().is_some_and(|tz| !tz.trim().is_empty())
            && preview_error.is_none()
    };
    let what_ok = if llm {
        d.prompt.as_deref().is_some_and(|p| !p.trim().is_empty())
    } else {
        d.script.as_deref().is_some_and(|s| !s.trim().is_empty())
    };
    let assistant_ok = !ed.assistant_owned
        || (llm
            && d.workspace_id == ed.initial.workspace_id
            && d.permission == ed.initial.permission
            && d.web_search_enabled == ed.initial.web_search_enabled
            && selected == ed.initial.mcp_server_ids.clone().unwrap_or_default());
    !d.name.trim().is_empty()
        && when_ok
        && what_ok
        && selected.len() <= MAX_MCP_SERVERS
        && !(d.workspace_id.is_some() && !selected.is_empty())
        && (selected.is_empty() || (!st.mcp_unavailable && choices.unavailable_mcp_ids.is_empty()))
        && assistant_ok
}

/// `newTask`: the defaults from Scheduled tasks settings, the active workspace, the pinned
/// provider, and the default connectors.
pub fn new_task_input(st: &ScheduledViewState) -> ScheduledTaskInput {
    let settings = st.settings.as_ref();
    let mode = settings.map_or(ScheduledTaskMode::Llm, |s| s.default_mode);
    let permission = if mode == ScheduledTaskMode::Script {
        ScheduledTaskPermission::Full
    } else {
        settings.map_or(ScheduledTaskPermission::ReadOnly, |s| s.default_permission)
    };
    let pinned = if mode == ScheduledTaskMode::Llm {
        scheduled_task_provider_pin(Some(&st.providers), st.live_selection.as_ref(), st.hidden_models.as_ref())
    } else {
        None
    };
    let workspace_id = st.active_workspace_id.clone();
    let preselect = workspace_id.is_none()
        && mode == ScheduledTaskMode::Llm
        && permission == ScheduledTaskPermission::Full
        && settings.is_some_and(|s| s.default_mcp_enabled);
    ScheduledTaskInput {
        name: String::new(),
        enabled: Some(true),
        mode: Some(mode),
        cron: "0 9 * * 1-5".to_owned(),
        timezone: Some(settings.map_or_else(aiden_schedule::tz::system_timezone, |s| s.default_timezone.clone())),
        workspace_id,
        provider_id: pinned.as_ref().map(|p| p.provider_id.clone()),
        model: pinned.map(|p| p.model),
        prompt: Some(String::new()),
        script: Some(String::new()),
        permission: Some(permission),
        mcp_server_ids: Some(if preselect {
            st.mcp_servers.iter().filter(|s| s.enabled).map(|s| s.id.clone()).collect()
        } else {
            Vec::new()
        }),
        web_search_enabled: Some(false),
        notify: Some(settings.is_none_or(|s| s.default_notify)),
        ..ScheduledTaskInput::default()
    }
}

/// `taskInput`: a stored task as editor input; an older Full Ask Aiden task with no connector
/// list inherits every enabled connector.
pub fn task_input(task: &ScheduledTask, st: &ScheduledViewState) -> ScheduledTaskInput {
    let mcp = task.mcp_server_ids.clone().unwrap_or_else(|| {
        if uses_legacy_inherited_mcp(task) {
            st.mcp_servers.iter().filter(|s| s.enabled).map(|s| s.id.clone()).collect()
        } else {
            Vec::new()
        }
    });
    ScheduledTaskInput {
        id: Some(task.id.clone()),
        name: task.name.clone(),
        enabled: Some(task.enabled),
        mode: Some(task.mode),
        cron: task.cron.clone(),
        trigger: task.trigger.clone().map(Some),
        timezone: Some(task.timezone.clone()),
        workspace_id: task.workspace_id.clone(),
        provider_id: task.provider_id.clone(),
        model: task.model.clone(),
        prompt: task.prompt.clone(),
        script: task.script.clone(),
        permission: Some(task.permission),
        mcp_server_ids: Some(mcp),
        web_search_enabled: Some(task.web_search_enabled),
        notify: Some(task.notify),
        ..ScheduledTaskInput::default()
    }
}

/// Set up with controls: open the editor on a new task.
pub fn open_new(st: &mut ScheduledViewState) {
    let input = new_task_input(st);
    st.editor = Some(ScheduledEditorState::new(input));
}

/// Edit: open the editor on a stored task.
pub fn open_edit(st: &mut ScheduledViewState, task_id: &str) {
    let Some(task) = st.tasks.iter().find(|t| t.id == task_id).cloned() else {
        return;
    };
    let mut ed = ScheduledEditorState::new(task_input(&task, st));
    ed.opened_updated_at = Some(task.updated_at);
    ed.assistant_owned = task.execution_profile.as_deref() == Some("assistant");
    st.editor = Some(ed);
}

fn usable_providers(st: &ScheduledViewState) -> Vec<&EditorProvider> {
    st.providers.iter().filter(|p| p.is_usable() && !ACP_HARNESS_PROVIDER_IDS.contains(&p.id.as_str())).collect()
}

/// Apply one editor choice.
pub fn apply(st: &mut ScheduledViewState, action: EditorAction) {
    let providers: Vec<EditorProvider> = usable_providers(st).into_iter().cloned().collect();
    let hidden = st.hidden_models.clone();
    let live = st.live_selection.as_ref().map(|s| s.model.clone());
    let Some(ed) = st.editor.as_mut() else {
        return;
    };
    match action {
        EditorAction::ToggleSelect(sel) => {
            ed.open_select = if ed.open_select == Some(sel) { None } else { Some(sel) };
            ed.highlight = None;
            return;
        }
        EditorAction::CloseSelect => {
            ed.open_select = None;
            return;
        }
        EditorAction::Highlight(row) => {
            ed.highlight = row;
            return;
        }
        EditorAction::ToggleAdvanced => {
            ed.advanced_open = !ed.advanced_open;
            return;
        }
        EditorAction::SourcesFound(result) => {
            match result {
                Ok(list) => {
                    ed.connector_sources = Some(list);
                    ed.connector_error = None;
                }
                Err(e) => ed.connector_error = Some(e),
            }
            return;
        }
        _ => {}
    }
    ed.fold();
    match action {
        EditorAction::SetMode(mode) => {
            ed.draft.mode = Some(mode);
            if mode == ScheduledTaskMode::Script {
                ed.draft.permission = Some(ScheduledTaskPermission::Full);
                ed.draft.mcp_server_ids = Some(Vec::new());
                // Only "Ask Aiden" tasks run when something changes.
                if ed.draft.trigger.clone().flatten().is_some() {
                    ed.clear_trigger();
                }
            }
        }
        EditorAction::ToggleMcp(id, on) => {
            let mut ids = ed.draft.mcp_server_ids.clone().unwrap_or_default();
            if on {
                if !ids.contains(&id) {
                    ids.push(id);
                }
                ed.draft.permission = Some(ScheduledTaskPermission::Full);
                ed.draft.workspace_id = None;
            } else {
                ids.retain(|x| x != &id);
            }
            ed.draft.mcp_server_ids = Some(ids);
        }
        EditorAction::SetWebSearch(on) => ed.draft.web_search_enabled = Some(on),
        EditorAction::SetNotify(on) => ed.draft.notify = Some(on),
        EditorAction::SetUnreadOnly(on) => {
            if let Some(Some(ScheduledTaskTrigger::Connector {
                condition: ConnectorWatchCondition::Email { unread_only, .. },
                ..
            })) = ed.draft.trigger.as_mut()
            {
                *unread_only = on;
            }
        }
        EditorAction::Choose(sel, value) => {
            ed.open_select = None;
            choose(ed, sel, &value, &providers, hidden.as_ref(), live.as_deref());
        }
        _ => {}
    }
}

fn choose(
    ed: &mut ScheduledEditorState,
    sel: EditorSelect,
    value: &str,
    providers: &[EditorProvider],
    hidden: Option<&aiden_json::Value>,
    live: Option<&str>,
) {
    let trigger = ed.draft.trigger.clone().flatten();
    let saved = ed.initial.trigger.clone().flatten();
    match sel {
        EditorSelect::When => {
            let next = match value {
                "watch" => Some(match (&trigger, &saved) {
                    (Some(t @ ScheduledTaskTrigger::Watch { .. }), _)
                    | (_, Some(t @ ScheduledTaskTrigger::Watch { .. })) => t.clone(),
                    _ => ScheduledTaskTrigger::Watch {
                        source: ScheduledTaskWatchSource::Url { url: String::new() },
                        every_minutes: 15,
                        agent_proposed: None,
                    },
                }),
                "connector" => Some(match (&trigger, &saved) {
                    (Some(t @ ScheduledTaskTrigger::Connector { .. }), _)
                    | (_, Some(t @ ScheduledTaskTrigger::Connector { .. })) => t.clone(),
                    _ => new_connector_trigger("email"),
                }),
                "webhook" => Some(match (&trigger, &saved) {
                    (Some(t @ ScheduledTaskTrigger::Webhook { .. }), _)
                    | (_, Some(t @ ScheduledTaskTrigger::Webhook { .. })) => t.clone(),
                    _ => ScheduledTaskTrigger::Webhook {
                        gap_minutes: 5,
                        signature_header: None,
                        filters: None,
                        dedupe_path: None,
                        include_fields: None,
                    },
                }),
                _ => None,
            };
            match next {
                Some(t) => ed.set_trigger(Some(t)),
                None => ed.clear_trigger(),
            }
        }
        EditorSelect::Repeat => {
            if let Some(cadence) = ScheduleCadenceKind::parse(value) {
                ed.update_schedule(|s| s.cadence = cadence);
            }
        }
        EditorSelect::Minute => {
            let minute = value.to_owned();
            ed.update_schedule(|s| s.time = format!("00:{minute}"));
        }
        EditorSelect::Weekday => {
            if let Ok(n) = value.parse() {
                ed.update_schedule(|s| s.weekday = n);
            }
        }
        EditorSelect::MonthDay => {
            if let Ok(n) = value.parse() {
                ed.update_schedule(|s| s.month_day = n);
            }
        }
        EditorSelect::Timezone => ed.draft.timezone = Some(value.to_owned()),
        EditorSelect::Provider => {
            if value == APP_DEFAULT_PROVIDER {
                ed.draft.provider_id = None;
                ed.draft.model = None;
                return;
            }
            let Some(provider) = providers.iter().find(|p| p.id == value) else {
                return;
            };
            // A pinned model stays pinned only when the provider is unchanged.
            let pinned = if ed.draft.provider_id.as_deref() == Some(provider.id.as_str()) {
                ed.draft.model.clone()
            } else {
                None
            };
            let options = scheduled_task_provider_model_options(provider, hidden, pinned.as_deref(), live);
            ed.draft.provider_id = Some(provider.id.clone());
            ed.draft.model = options.model;
        }
        EditorSelect::Model => ed.draft.model = Some(value.to_owned()),
        EditorSelect::Workspace => {
            if value == NO_WORKSPACE {
                ed.draft.workspace_id = None;
            } else {
                ed.draft.workspace_id = Some(value.to_owned());
                ed.draft.mcp_server_ids = Some(Vec::new());
            }
        }
        EditorSelect::Permission => {
            if value == "full" {
                ed.draft.permission = Some(ScheduledTaskPermission::Full);
            } else {
                ed.draft.permission = Some(ScheduledTaskPermission::ReadOnly);
                ed.draft.mcp_server_ids = Some(Vec::new());
            }
        }
        EditorSelect::WatchSource => {
            if let Some(ScheduledTaskTrigger::Watch { every_minutes, agent_proposed, .. }) = trigger {
                let source = if value == "script" {
                    ScheduledTaskWatchSource::Script { script: ed.scripts.first().cloned().unwrap_or_default() }
                } else {
                    ScheduledTaskWatchSource::Url { url: String::new() }
                };
                ed.set_trigger(Some(ScheduledTaskTrigger::Watch { source, every_minutes, agent_proposed }));
            }
        }
        EditorSelect::WatchScript => {
            if let Some(Some(ScheduledTaskTrigger::Watch { source, .. })) = ed.draft.trigger.as_mut() {
                *source = ScheduledTaskWatchSource::Script { script: value.to_owned() };
            }
        }
        EditorSelect::WatchEvery | EditorSelect::ConnectorEvery => {
            if let Ok(n) = value.parse::<u32>()
                && let Some(Some(
                    ScheduledTaskTrigger::Watch { every_minutes, .. }
                    | ScheduledTaskTrigger::Connector { every_minutes, .. },
                )) = ed.draft.trigger.as_mut()
            {
                *every_minutes = n;
            }
        }
        EditorSelect::ConnectorKind => {
            if let Some(ScheduledTaskTrigger::Connector { condition, every_minutes, .. }) = trigger {
                let kind =
                    if matches!(condition, ConnectorWatchCondition::Email { .. }) { "email" } else { "calendar" };
                if kind != value {
                    let mut next = new_connector_trigger(value);
                    if let ScheduledTaskTrigger::Connector { every_minutes: e, .. } = &mut next {
                        *e = every_minutes;
                    }
                    ed.set_trigger(Some(next));
                }
            }
        }
        EditorSelect::LinkGap => {
            if let Ok(minutes) = value.parse::<u32>()
                && let Some(Some(ScheduledTaskTrigger::Webhook { gap_minutes, .. })) = ed.draft.trigger.as_mut()
            {
                *gap_minutes = minutes;
            }
        }
        EditorSelect::ConnectorSource => {
            let choice =
                ed.connector_sources.as_ref().and_then(|list| list.choices.iter().find(|c| c.id == value)).cloned();
            if let (Some(choice), Some(Some(ScheduledTaskTrigger::Connector { source, source_choice_id, .. }))) =
                (choice, ed.draft.trigger.as_mut())
            {
                *source_choice_id = Some(choice.id.clone());
                *source = ScheduledTaskConnectorSourceLabels {
                    provider_label: choice.provider_label,
                    account_label: choice.account_label,
                    resource_label: choice.resource_label,
                };
            }
        }
    }
}

/// Review task: bind the script (its errors stay on the form), else clear any old selection,
/// then show the review.
pub fn review<H: ScheduledViewHost + ?Sized>(h: &mut H) {
    let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() else {
        return;
    };
    ed.fold();
    ed.save_error = None;
    let to_prepare = ed.script_to_prepare();
    let workspace = ed.draft.workspace_id.clone();
    match to_prepare {
        Some(script) => {
            let result = h.scheduled_prepare_script(&script, workspace.as_deref());
            let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() else {
                return;
            };
            match result {
                Ok(prepared) => {
                    ed.draft.script_selection = Some(prepared.selection);
                    ed.script_label = Some(prepared.label);
                }
                Err(e) => {
                    ed.save_error = Some(e);
                    return;
                }
            }
            ed.reviewing = true;
        }
        None => {
            ed.script_label = None;
            ed.draft.script_selection = None;
            ed.reviewing = true;
        }
    }
}

/// `upcomingLabel`: "Mon, Dec 8, 9:00 AM" in this computer's time.
pub fn upcoming_label(timestamp_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let Some(at) = aiden_schedule::tz::to_local_datetime(&zone, timestamp_ms.div_euclid(1000)) else {
        return String::new();
    };
    let hour = at.hour();
    let weekday = at.weekday().to_string();
    let month = at.month().to_string();
    format!(
        "{}, {} {}, {}:{:02} {}",
        &weekday[..3],
        &month[..3],
        at.day(),
        if hour % 12 == 0 { 12 } else { hour % 12 },
        at.minute(),
        if hour < 12 { "AM" } else { "PM" }
    )
}

// ---------------------------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------------------------

fn editor_mut<H: ScheduledViewHost>(h: &mut H) -> &mut ScheduledEditorState {
    h.scheduled_view_state_mut().editor.get_or_insert_with(ScheduledEditorState::default)
}

macro_rules! text_field {
    ($access:ident, $focus:ident, $field:ident, $tag:literal) => {
        fn $access<H: ScheduledViewHost>(h: &mut H) -> &mut TextEdit {
            &mut editor_mut(h).$field
        }
        fn $focus<H: ScheduledViewHost>(h: &mut H, on: bool) {
            let ed = editor_mut(h);
            if on {
                ed.focused = Some($tag);
            } else if ed.focused == Some($tag) {
                ed.focused = None;
            }
        }
    };
}

text_field!(name_access, name_focus, name, "name");
text_field!(prompt_access, prompt_focus, prompt, "prompt");
text_field!(script_access, script_focus, script, "script");
text_field!(cron_access, cron_focus, custom_cron, "cron");
text_field!(minutes_access, minutes_focus, minutes, "minutes");
text_field!(time_access, time_focus, time, "time");
text_field!(url_access, url_focus, watch_url, "url");
text_field!(sender_access, sender_focus, sender, "sender");
text_field!(subject_access, subject_focus, subject, "subject");
text_field!(look_access, look_focus, look_ahead, "look");
text_field!(tz_access, tz_focus, calendar_timezone, "tz");
text_field!(link_filters_access, link_filters_focus, link_filters, "link_filters");
text_field!(link_fields_access, link_fields_focus, link_fields, "link_fields");
text_field!(link_dedupe_access, link_dedupe_focus, link_dedupe, "link_dedupe");
text_field!(link_signature_access, link_signature_focus, link_signature, "link_signature");

/// One select option: value, label, and an optional leading icon.
struct Opt {
    value: String,
    label: String,
    icon: Option<&'static rune::Icon>,
}

fn opt(value: impl Into<String>, label: impl Into<String>) -> Opt {
    Opt { value: value.into(), label: label.into(), icon: None }
}

/// A `Select`: the trigger and, while open, its options as radio items.
fn select_control<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    sel: EditorSelect,
    value: &str,
    placeholder: &str,
    options: &[Opt],
    disabled: bool,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = ed.open_select == Some(sel);
    let current = options.iter().find(|o| o.value == value).map_or(placeholder, |o| o.label.as_str());
    let trigger = select_trigger::<H>(
        sel.key(),
        sel.aria_label(),
        current,
        open,
        (SelectSize::Default, disabled),
        move |h| h.scheduled_editor_action(EditorAction::ToggleSelect(sel)),
        p,
        t,
    )
    .min_w(0.0)
    .grow(1.0);
    let mut control = row().key(format!("{}-control", sel.key())).w_full().min_w(0.0).child(trigger);
    if open {
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|o| {
                let mut item = MenuItem::new(&o.value, &o.label);
                if let Some(i) = o.icon {
                    item = item.icon(i);
                }
                MenuEntry::Radio { item, checked: o.value == value }
            })
            .collect();
        control = control.child(menu(
            &format!("{}-menu", sel.key()),
            sel.key(),
            &entries,
            ed.highlight,
            MenuHandlers {
                select: Rc::new(move |h: &mut H, id: &str, _tx: &mut Tx| {
                    h.scheduled_editor_action(EditorAction::Choose(sel, id.to_owned()));
                }),
                highlight: Rc::new(|h: &mut H, row| h.scheduled_editor_action(EditorAction::Highlight(row))),
                dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_editor_action(EditorAction::CloseSelect)),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

fn row_field(key: &str, label: &str, desc: Option<&str>, control: El, layout: FieldLayout, look: &ScheduledLook) -> El {
    field(key, label, desc, control, layout, Chrome::Default, &look.p, &look.t)
}

fn small(s: impl Into<String>, ink: rune::Color, look: &ScheduledLook) -> El {
    text(s.into()).font(look.t.small).color(ink).wrap()
}

/// `<Callout color="red">` around one line of small text.
fn red_callout(body: &str, look: &ScheduledLook) -> El {
    let ink = look.p.status(Tone::Red);
    col()
        .radius(RADII.card)
        .fill(ink.surface)
        .padding(12.0)
        .child(text(body.to_owned()).font(look.t.small).color(ink.ink).wrap())
}

fn watch_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    full: bool,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::Watch { source, every_minutes, .. } = trigger else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let kind = if matches!(source, ScheduledTaskWatchSource::Script { .. }) { "script" } else { "url" };
    rows.push(row_field(
        "sched-editor-check",
        "Check",
        Some("An address is fetched without your cookies or sign-ins. A script runs from the project's .aiden/scripts folder; it reports something by printing it."),
        select_control::<H>(ed, EditorSelect::WatchSource, kind, "", &[opt("url", "A web address"), opt("script", "A project script")], false, look),
        FieldLayout::Split,
        look,
    ));
    let mut url_invalid = false;
    match source {
        ScheduledTaskWatchSource::Url { url } => {
            url_invalid = !url.trim().is_empty() && parse_watch_url(url).is_none();
            rows.push(row_field(
                "sched-editor-address",
                "Address",
                Some("https, or http only on this computer."),
                input_submitting::<H>(
                    "sched-editor-url",
                    "Address to watch",
                    &ed.watch_url,
                    url_access::<H>,
                    "https://example.com/status",
                    (url_invalid, false),
                    Focus { focused: ed.focused == Some("url"), set: url_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
        }
        ScheduledTaskWatchSource::Script { script } => {
            let options: Vec<Opt> = ed.scripts.iter().map(|s| opt(s.clone(), s.clone())).collect();
            rows.push(row_field(
                "sched-editor-watch-script-field",
                "Script",
                Some(if full {
                    "It can keep notes between checks in the file named by AIDEN_CHECK_STATE (up to 8 KB)."
                } else {
                    "A script watch runs unattended, so the task needs Full permission below."
                }),
                select_control::<H>(
                    ed,
                    EditorSelect::WatchScript,
                    script,
                    if ed.scripts.is_empty() { "No scripts found" } else { "Choose a script" },
                    &options,
                    false,
                    look,
                ),
                FieldLayout::Split,
                look,
            ));
        }
    }
    let mut intervals: Vec<u32> = SCHEDULED_TASK_WATCH_INTERVALS.to_vec();
    if !intervals.contains(every_minutes) {
        intervals.push(*every_minutes);
    }
    intervals.sort_unstable();
    let options: Vec<Opt> = intervals.iter().map(|m| opt(m.to_string(), format_watch_interval(*m))).collect();
    rows.push(row_field(
        "sched-editor-check-every",
        "Check every",
        Some("Runs at most once every 5 minutes and 48 times a day."),
        select_control::<H>(ed, EditorSelect::WatchEvery, &every_minutes.to_string(), "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    if url_invalid {
        rows.push(
            small("Use an https address, or http only on this computer.", p.status(Tone::Red).ink, look)
                .role("alert")
                .px(16.0)
                .pb(12.0),
        );
    }
    rows
}

fn connector_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::Connector { condition, source, source_choice_id, every_minutes } = trigger else {
        return Vec::new();
    };
    let email = matches!(condition, ConnectorWatchCondition::Email { .. });
    let saved_kind = match ed.initial.trigger.clone().flatten() {
        Some(ScheduledTaskTrigger::Connector { condition: c, .. }) => {
            Some(matches!(c, ConnectorWatchCondition::Email { .. }))
        }
        _ => None,
    };
    let keeps_saved = source_choice_id.is_none() && saved_kind == Some(email);
    let chosen = source_choice_id.is_some() || keeps_saved;
    let mut rows = vec![row_field(
        "sched-editor-watch",
        "Watch",
        Some(
            "Mail reads a mailbox through iMCP on a Mac. Calendar reads a calendar through Composio. Checks use only connections you already opened in Settings → Connectors and never sign in.",
        ),
        select_control::<H>(
            ed,
            EditorSelect::ConnectorKind,
            if email { "email" } else { "calendar" },
            "",
            &[opt("email", "New mail"), opt("calendar", "Upcoming calendar events")],
            false,
            look,
        ),
        FieldLayout::Split,
        look,
    )];
    let source_text = if chosen {
        format!("{} · {} · {}", source.provider_label, source.account_label, source.resource_label)
    } else {
        "Not chosen yet.".to_owned()
    };
    rows.push(row_field(
        "sched-editor-source",
        "Source",
        Some(&source_text),
        Button::<H>::new("sched-editor-find-sources", if chosen { "Find a different source" } else { "Find sources" })
            .size(Size::Small)
            .variant(Variant::Filled)
            .on_press(|h, _| {
                let found = h.scheduled_find_connector_sources();
                h.scheduled_editor_action(EditorAction::SourcesFound(found));
            })
            .build(p, t),
        FieldLayout::Trailing,
        look,
    ));
    if let Some(list) = &ed.connector_sources {
        let template = if email { "mail_messages" } else { "calendar_upcoming" };
        let choices: Vec<Opt> = list
            .choices
            .iter()
            .filter(|c| c.template_id == template && c.available)
            .map(|c| opt(c.id.clone(), format!("{} · {} · {}", c.provider_label, c.account_label, c.resource_label)))
            .collect();
        let mut body = col().gap(4.0).w_full();
        if choices.is_empty() {
            body = body.child(small(
                format!(
                    "No {} found. Open the connector in Settings → Connectors, then try again.",
                    if email { "mailboxes" } else { "calendars" }
                ),
                p.text3,
                look,
            ));
        } else {
            body = body.child(select_control::<H>(
                ed,
                EditorSelect::ConnectorSource,
                source_choice_id.as_deref().unwrap_or(""),
                "Choose a source",
                &choices,
                false,
                look,
            ));
        }
        for reason in &list.unavailable_reasons {
            body = body.child(small(reason.clone(), p.text3, look));
        }
        rows.push(row_field(
            "sched-editor-connected-source",
            "Connected source",
            None,
            body,
            FieldLayout::Vertical,
            look,
        ));
    }
    if let Some(error) = &ed.connector_error {
        rows.push(small(error.clone(), p.status(Tone::Red).ink, look).role("alert").px(16.0).pb(12.0));
    }
    match condition {
        ConnectorWatchCondition::Email { unread_only, .. } => {
            let too_long = |e: &TextEdit| e.text.chars().count() > CONNECTOR_FILTER_CHARS;
            rows.push(row_field(
                "sched-editor-from",
                "From",
                Some("Optional. Only mail whose sender contains this."),
                input_submitting::<H>(
                    "sched-editor-sender",
                    "Sender contains",
                    &ed.sender,
                    sender_access::<H>,
                    "Anyone",
                    (too_long(&ed.sender), false),
                    Focus { focused: ed.focused == Some("sender"), set: sender_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
            rows.push(row_field(
                "sched-editor-subject-field",
                "Subject contains",
                Some("Optional."),
                input_submitting::<H>(
                    "sched-editor-subject",
                    "Subject contains",
                    &ed.subject,
                    subject_access::<H>,
                    "Any subject",
                    (too_long(&ed.subject), false),
                    Focus { focused: ed.focused == Some("subject"), set: subject_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
            let on = *unread_only;
            rows.push(row_field(
                "sched-editor-unread",
                "Unread mail only",
                None,
                switch::<H>(
                    "sched-editor-unread-switch",
                    "Unread mail only",
                    on,
                    move |h| {
                        h.scheduled_editor_action(EditorAction::SetUnreadOnly(!on));
                    },
                    p,
                ),
                FieldLayout::Trailing,
                look,
            ));
        }
        ConnectorWatchCondition::Calendar { .. } => {
            rows.push(row_field(
                "sched-editor-look-ahead",
                "Look ahead",
                Some(&format!(
                    "Minutes, from {} to {}.",
                    crate::task_view::CONNECTOR_LOOK_AHEAD_MIN,
                    crate::task_view::CONNECTOR_LOOK_AHEAD_MAX
                )),
                input_submitting::<H>(
                    "sched-editor-look",
                    "Minutes to look ahead",
                    &ed.look_ahead,
                    look_access::<H>,
                    "",
                    (false, false),
                    Focus { focused: ed.focused == Some("look"), set: look_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
            rows.push(row_field(
                "sched-editor-calendar-tz",
                "Time zone",
                None,
                input_submitting::<H>(
                    "sched-editor-calendar-timezone",
                    "Calendar time zone",
                    &ed.calendar_timezone,
                    tz_access::<H>,
                    "",
                    (ed.calendar_timezone.text.chars().count() > CONNECTOR_TIMEZONE_CHARS, false),
                    Focus { focused: ed.focused == Some("tz"), set: tz_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
        }
    }
    let options: Vec<Opt> =
        SCHEDULED_TASK_CONNECTOR_INTERVALS.iter().map(|m| opt(m.to_string(), format_watch_interval(*m))).collect();
    rows.push(row_field(
        "sched-editor-connector-check-every",
        "Check every",
        Some("The first check only records what's there. The task runs from the next change on."),
        select_control::<H>(ed, EditorSelect::ConnectorEvery, &every_minutes.to_string(), "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    rows
}

/// The link's gap choices (`LINK_GAPS`, 1–60 minutes).
const LINK_GAPS: [u32; 7] = [1, 2, 5, 10, 15, 30, 60];

/// `LinkTriggerFields`: how a "When its link is called" task treats calls. The link itself is
/// made after saving.
fn link_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::Webhook { gap_minutes, .. } = trigger else {
        return Vec::new();
    };
    let mut rows = vec![row_field(
        "sched-editor-link",
        "Link",
        Some(
            "After you save, the task's details give you a private link on Aiden On The Go's address to call with a POST. Calls work only while Aiden On The Go is on.",
        ),
        small("Made after saving", p.text2, look),
        FieldLayout::Split,
        look,
    )];
    let mut gaps: Vec<u32> = LINK_GAPS.to_vec();
    if !gaps.contains(gap_minutes) {
        gaps.push(*gap_minutes);
    }
    gaps.sort_unstable();
    let options: Vec<Opt> = gaps.iter().map(|m| opt(m.to_string(), format_watch_interval(*m))).collect();
    rows.push(row_field(
        "sched-editor-link-gap-field",
        "At most every",
        Some("Calls that arrive sooner wait and run together, up to 20."),
        select_control::<H>(ed, EditorSelect::LinkGap, &gap_minutes.to_string(), "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-filters-field",
        "Only when",
        Some("One field = value per line, from the JSON body (like action = opened). Calls that don't match are logged and ignored."),
        textarea::<H>(
            "sched-editor-link-filters",
            "Filters for calls",
            &ed.link_filters,
            link_filters_access::<H>,
            "action = opened",
            (false, false),
            Density::Default,
            Focus { focused: ed.focused == Some("link_filters"), set: link_filters_focus::<H> },
            p,
            t,
        )
        .min_h(64.0)
        .w_full(),
        FieldLayout::Vertical,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-fields-field",
        "Fields to pass",
        Some("Comma-separated. Only these reach Aiden; empty passes the body, cut to 4,000 characters. Credential-looking values are always withheld."),
        input_submitting::<H>(
            "sched-editor-link-fields",
            "Fields to pass to Aiden",
            &ed.link_fields,
            link_fields_access::<H>,
            "pull_request.title, sender.login",
            (false, false),
            Focus { focused: ed.focused == Some("link_fields"), set: link_fields_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-dedupe-field",
        "Same call when",
        Some("Calls with the same value in this field count once."),
        input_submitting::<H>(
            "sched-editor-link-dedupe",
            "Field that identifies a repeated call",
            &ed.link_dedupe,
            link_dedupe_access::<H>,
            "delivery.id",
            (false, false),
            Focus { focused: ed.focused == Some("link_dedupe"), set: link_dedupe_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-signature-field",
        "Signature header",
        Some("Optional. Calls must carry sha256=<HMAC of the body> in this header; you get the secret with the link."),
        input_submitting::<H>(
            "sched-editor-link-signature",
            "Header that carries the signature",
            &ed.link_signature,
            link_signature_access::<H>,
            "x-signature-256",
            (false, false),
            Focus { focused: ed.focused == Some("link_signature"), set: link_signature_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows
}

fn schedule_fields<H: ScheduledViewHost>(
    host: &H,
    ed: &ScheduledEditorState,
    d: &ScheduledTaskInput,
    schedule: &ScheduleDraft,
    preview: &Result<Vec<i64>, String>,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let _ = host;
    let mut rows = Vec::new();
    let cadence_options: Vec<Opt> = CADENCE_OPTIONS.iter().map(|(c, l)| opt(c.as_str(), *l)).collect();
    rows.push(row_field(
        "sched-editor-repeat-field",
        "Repeat",
        None,
        select_control::<H>(ed, EditorSelect::Repeat, schedule.cadence.as_str(), "", &cadence_options, false, look),
        FieldLayout::Split,
        look,
    ));
    match schedule.cadence {
        ScheduleCadenceKind::Minutes => rows.push(row_field(
            "sched-editor-interval",
            "Interval",
            Some("From 2 to 59 minutes."),
            row()
                .items_center()
                .gap(8.0)
                .child(
                    input_submitting::<H>(
                        "sched-editor-minutes",
                        "Minutes between runs",
                        &ed.minutes,
                        minutes_access::<H>,
                        "",
                        (false, false),
                        Focus { focused: ed.focused == Some("minutes"), set: minutes_focus::<H> },
                        Some(editor_submit::<H>),
                        p,
                        t,
                    )
                    .w(96.0),
                )
                .child(text("minutes").font(t.small).color(p.text2)),
            FieldLayout::Trailing,
            look,
        )),
        ScheduleCadenceKind::Hourly => {
            let current = schedule.time.get(3..).unwrap_or("00").to_owned();
            let mut minutes: Vec<String> = ["00", "15", "30", "45"].iter().map(|s| (*s).to_owned()).collect();
            if !minutes.contains(&current) {
                minutes.push(current.clone());
            }
            minutes.sort();
            let options: Vec<Opt> = minutes
                .iter()
                .map(|m| {
                    opt(
                        m.clone(),
                        if m == "00" { "At the start of the hour".to_owned() } else { format!("{m} minutes past") },
                    )
                })
                .collect();
            rows.push(row_field(
                "sched-editor-minute-field",
                "Minute",
                None,
                select_control::<H>(ed, EditorSelect::Minute, &current, "", &options, false, look),
                FieldLayout::Split,
                look,
            ));
        }
        ScheduleCadenceKind::Weekly => {
            let options: Vec<Opt> = WEEKDAYS.iter().enumerate().map(|(i, d)| opt(i.to_string(), *d)).collect();
            rows.push(row_field(
                "sched-editor-day-field",
                "Day",
                None,
                select_control::<H>(
                    ed,
                    EditorSelect::Weekday,
                    &schedule.weekday.to_string(),
                    "",
                    &options,
                    false,
                    look,
                ),
                FieldLayout::Split,
                look,
            ));
        }
        ScheduleCadenceKind::Monthly => {
            let options: Vec<Opt> = (1..=31).map(|d: i64| opt(d.to_string(), d.to_string())).collect();
            rows.push(row_field(
                "sched-editor-month-day-field",
                "Day of month",
                None,
                select_control::<H>(
                    ed,
                    EditorSelect::MonthDay,
                    &schedule.month_day.to_string(),
                    "",
                    &options,
                    false,
                    look,
                ),
                FieldLayout::Split,
                look,
            ));
        }
        _ => {}
    }
    if matches!(
        schedule.cadence,
        ScheduleCadenceKind::Daily
            | ScheduleCadenceKind::Weekdays
            | ScheduleCadenceKind::Weekly
            | ScheduleCadenceKind::Monthly
    ) {
        rows.push(row_field(
            "sched-editor-time-field",
            "Time",
            None,
            input_submitting::<H>(
                "sched-editor-time",
                "Scheduled task time",
                &ed.time,
                time_access::<H>,
                "09:00",
                (false, false),
                Focus { focused: ed.focused == Some("time"), set: time_focus::<H> },
                Some(editor_submit::<H>),
                p,
                t,
            ),
            FieldLayout::Split,
            look,
        ));
    }
    let local = aiden_schedule::tz::system_timezone();
    let tz = d.timezone.clone().unwrap_or_else(|| local.clone());
    let mut zones = vec![local.clone()];
    for z in [tz.clone(), "UTC".to_owned()] {
        if !zones.contains(&z) {
            zones.push(z);
        }
    }
    let options: Vec<Opt> = zones
        .iter()
        .map(|z| opt(z.clone(), if *z == local { format!("Local time · {z}") } else { z.clone() }))
        .collect();
    rows.push(row_field(
        "sched-editor-timezone-field",
        "Time zone",
        None,
        select_control::<H>(ed, EditorSelect::Timezone, &tz, "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    let preview_body = match preview {
        Err(e) => small(e.clone(), p.status(Tone::Red).ink, look).role("alert"),
        Ok(runs) if !runs.is_empty() => {
            let mut list = col().key("sched-editor-preview").role("list").gap(4.0);
            for (i, run) in runs.iter().enumerate() {
                list = list.child(
                    text(upcoming_label(*run))
                        .key(format!("sched-editor-preview-{i}"))
                        .role("listitem")
                        .font(t.small)
                        .color(p.text2),
                );
            }
            list
        }
        Ok(_) => small("Choose a schedule to preview its next runs.", p.text3, look),
    };
    rows.push(row_field(
        "sched-editor-schedule",
        "Schedule",
        Some(&format_schedule(&d.cron, &tz)),
        col().w_full().gap(8.0).child(preview_body),
        FieldLayout::Vertical,
        look,
    ));
    let open = ed.advanced_open;
    let mut advanced = col().key("sched-editor-advanced").px(16.0).py(12.0).child(
        row()
            .key("sched-editor-advanced-summary")
            .role("button")
            .label("Advanced schedule")
            .expanded(open)
            .focusable(true)
            .items_center()
            .gap(8.0)
            .radius(RADII.control)
            .child(
                icon(if open { &aiden_icons::lucide::CHEVRON_DOWN } else { &aiden_icons::lucide::CHEVRON_RIGHT }, 16.0)
                    .color(p.text2)
                    .a11y_hidden(),
            )
            .child(text("Advanced schedule").font(t.small_strong).color(p.text2))
            .on_press(|h: &mut H| h.scheduled_editor_action(EditorAction::ToggleAdvanced)),
    );
    if open {
        advanced = advanced.child(
            col()
                .mt(12.0)
                .gap(12.0)
                .pl(24.0)
                .child(small(
                    "Keep a custom cron expression only when the repeat controls do not describe the schedule you need. Existing custom schedules are preserved until you change them.",
                    p.text2,
                    look,
                ))
                .child(input_submitting::<H>(
                    "sched-editor-custom-cron",
                    "Custom cron schedule",
                    &ed.custom_cron,
                    cron_access::<H>,
                    "0 9 * * 1-5",
                    (schedule.cadence == ScheduleCadenceKind::Custom && preview.is_err(), false),
                    Focus { focused: ed.focused == Some("cron"), set: cron_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                )),
        );
    }
    rows.push(advanced);
    rows
}

fn model_names<'a>(
    st: &'a ScheduledViewState,
    provider: &str,
) -> Option<&'a std::collections::HashMap<String, String>> {
    st.model_names.get(provider)
}

/// The model's label as the chat model picker shows it (`resolveModelDisplay`).
pub fn model_label(st: &ScheduledViewState, provider: &str, model: &str) -> String {
    let info = model_names(st, provider)
        .and_then(|names| names.get(model))
        .map(|name| aiden_provider_prefs::types::ModelInfo { name: Some(name.clone()), ..Default::default() });
    let display = aiden_provider_prefs::model_display::resolve_model_display(model, info.as_ref());
    match display.format {
        Some(format) => format!("{} {format}", display.label),
        None => display.label,
    }
}

fn provider_logo_el(slug: &str, look: &ScheduledLook) -> Option<El> {
    aiden_ui::components::marks::provider_icon(slug, 16.0, &look.p)
        .map(|e| e.key(format!("provider-icon-{slug}")).a11y_hidden())
}

fn edit_form<H: ScheduledViewHost>(host: &H, ed: &ScheduledEditorState, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let d = ed.effective();
    let (schedule, _) = ed.effective_schedule();
    let llm = d.mode != Some(ScheduledTaskMode::Script);
    let trigger = d.trigger.clone().flatten();
    let full = d.permission == Some(ScheduledTaskPermission::Full);
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let owned = ed.assistant_owned;
    let preview = preview_for(host, &d);
    let mut body = col().key("sched-editor-form").w_full().gap(20.0);
    if let Some(err) = &ed.save_error {
        body = body.child(red_callout(err, look).role("alert").label(err.clone()));
    }

    // What should Aiden do?
    let mut what = vec![row_field(
        "sched-editor-name-field",
        "Name",
        Some("A short label for the task and its dedicated chat."),
        input_submitting::<H>(
            "sched-editor-name",
            "Name",
            &ed.name,
            name_access::<H>,
            "Daily repository brief",
            (false, false),
            Focus { focused: ed.focused == Some("name"), set: name_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    )];
    let mode_control = if owned {
        text("Ask Aiden · locked by the approved automation").font(t.small_strong).color(p.text)
    } else {
        let mode_button = |key: &str, label: &str, mode: ScheduledTaskMode| {
            let on = d.mode.unwrap_or(ScheduledTaskMode::Llm) == mode;
            Button::<H>::new(key, label)
                .size(Size::Small)
                .variant(if on { Variant::Filled } else { Variant::Transparent })
                .pressed(on)
                .on_press(move |h, _| h.scheduled_editor_action(EditorAction::SetMode(mode)))
                .build(p, t)
                .grow(1.0)
                .w(0.0)
        };
        row()
            .key("sched-editor-mode")
            .radius(RADII.control)
            .fill(p.control)
            .padding(2.0)
            .w(200.0)
            .child(mode_button("sched-editor-mode-llm", "Ask Aiden", ScheduledTaskMode::Llm))
            .child(mode_button("sched-editor-mode-script", "Run script", ScheduledTaskMode::Script))
    };
    what.push(row_field(
        "sched-editor-mode-field",
        "Mode",
        Some("Ask Aiden with a prompt or run a local script without a model."),
        mode_control,
        FieldLayout::Trailing,
        look,
    ));
    if llm {
        what.push(row_field(
            "sched-editor-prompt-field",
            "Prompt",
            Some("Each run is self-contained and is written to this task's dedicated chat."),
            textarea::<H>(
                "sched-editor-prompt",
                "Prompt",
                &ed.prompt,
                prompt_access::<H>,
                "Summarize unread Git changes and highlight anything risky.",
                (false, false),
                Density::Default,
                Focus { focused: ed.focused == Some("prompt"), set: prompt_focus::<H> },
                p,
                t,
            )
            .min_h(112.0)
            .w_full(),
            FieldLayout::Vertical,
            look,
        ));
    } else {
        let mut script_body = col().w_full().child(input_submitting::<H>(
            "sched-editor-script",
            "Script",
            &ed.script,
            script_access::<H>,
            "daily-report.sh",
            (false, false),
            Focus { focused: ed.focused == Some("script"), set: script_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ));
        if ed.scripts.is_empty() {
            script_body = script_body.child(
                small("No scripts found for this workspace. Add one under .aiden/scripts first.", p.text3, look)
                    .mt(8.0),
            );
        } else {
            script_body =
                script_body.child(small(format!("Available: {}", ed.scripts.join(", ")), p.text3, look).mt(8.0));
        }
        what.push(row_field(
            "sched-editor-script-field",
            "Script",
            Some("Choose a file from the workspace or global .aiden/scripts folder."),
            script_body,
            FieldLayout::Vertical,
            look,
        ));
    }
    body = body.child(field_set("sched-editor-what", "What should Aiden do?", None, what, Chrome::Default, p, t));

    // When should it run?
    let mut when = Vec::new();
    if llm {
        let kind = match &trigger {
            Some(ScheduledTaskTrigger::Watch { .. }) => "watch",
            Some(ScheduledTaskTrigger::Webhook { .. }) => "webhook",
            Some(ScheduledTaskTrigger::Connector { .. }) => "connector",
            None => "schedule",
        };
        let desc = match kind {
            "watch" => {
                "Aiden checks on its own and runs the task only when something changed. A check never uses a model."
            }
            "webhook" => {
                "Another app or service calls the task's private link, and what it sends reaches Aiden as data."
            }
            "connector" => {
                "Aiden checks a mailbox or calendar on its own and runs the task when something new arrives. A check never uses a model."
            }
            _ => "Runs at the times you choose.",
        };
        let options = vec![
            opt("schedule", "On a schedule"),
            opt("watch", "When something changes"),
            opt("webhook", "When its link is called"),
            opt("connector", "When a connected app has news"),
        ];
        when.push(row_field(
            "sched-editor-when-field",
            "When",
            Some(desc),
            select_control::<H>(ed, EditorSelect::When, kind, "", &options, owned, look),
            FieldLayout::Split,
            look,
        ));
    }
    match &trigger {
        Some(t @ ScheduledTaskTrigger::Watch { .. }) => when.extend(watch_fields::<H>(ed, t, full, look)),
        Some(t @ ScheduledTaskTrigger::Connector { .. }) => when.extend(connector_fields::<H>(ed, t, look)),
        Some(t @ ScheduledTaskTrigger::Webhook { .. }) => when.extend(link_fields::<H>(ed, t, look)),
        None => when.extend(schedule_fields(host, ed, &d, &schedule, &preview, look)),
    }
    body = body.child(field_set("sched-editor-when-set", "When should it run?", None, when, Chrome::Default, p, t));

    // Run context
    let usable = usable_providers(st);
    let pinned = usable.iter().find(|pr| Some(pr.id.as_str()) == d.provider_id.as_deref()).copied();
    let mut context = Vec::new();
    if llm {
        let mut options = vec![opt(APP_DEFAULT_PROVIDER, "App default (follows your selection)")];
        for provider in &usable {
            let mut o = opt(provider.id.clone(), provider.label.clone());
            o.icon = aiden_icons::provider_logo(&provider.id).map(|l| &l.icon);
            options.push(o);
        }
        let value = d.provider_id.clone().unwrap_or_else(|| APP_DEFAULT_PROVIDER.to_owned());
        let mut control = row().w_full().min_w(0.0).items_center().gap(8.0);
        if let Some(logo) = pinned.and_then(|pr| provider_logo_el(&pr.id, look)) {
            control = control.child(logo);
        }
        control =
            control.child(select_control::<H>(ed, EditorSelect::Provider, &value, "", &options, owned, look).grow(1.0));
        let mut column = col().w_full().min_w(0.0).child(control);
        let last = st.last_provider_id.as_deref();
        if let Some(warning) = scheduled_task_provider_guardrail(
            d.mode.unwrap_or(ScheduledTaskMode::Llm),
            d.provider_id.as_deref(),
            last,
            Some(&st.providers),
        ) {
            column = column.child(
                row()
                    .key("sched-editor-provider-warning")
                    .role("status")
                    .mt(8.0)
                    .radius(RADII.control)
                    .fill(p.status(Tone::Warning).surface)
                    .px(10.0)
                    .py(6.0)
                    .min_w(0.0)
                    .child(text(warning).font(t.small).color(p.status(Tone::Warning).ink).wrap().grow(1.0).min_w(0.0)),
            );
        }
        context.push(row_field("sched-editor-provider-field", "Provider", None, column, FieldLayout::Split, look));
    }
    if let Some(provider) = pinned {
        let options = scheduled_task_provider_model_options(
            provider,
            st.hidden_models.as_ref(),
            d.model.as_deref(),
            st.live_selection.as_ref().map(|s| s.model.as_str()),
        );
        let logo = aiden_icons::provider_logo(&provider.id).map(|l| &l.icon);
        let opts: Vec<Opt> = options
            .models
            .iter()
            .map(|m| Opt { value: m.clone(), label: model_label(st, &provider.id, m), icon: logo })
            .collect();
        let mut control = row().w_full().min_w(0.0).items_center().gap(8.0);
        if let Some(l) = provider_logo_el(&provider.id, look) {
            control = control.child(l);
        }
        control = control.child(
            select_control::<H>(
                ed,
                EditorSelect::Model,
                options.model.as_deref().unwrap_or(""),
                "",
                &opts,
                owned,
                look,
            )
            .grow(1.0),
        );
        context.push(row_field("sched-editor-model-field", "Model", None, control, FieldLayout::Split, look));
    }
    if !context.is_empty() {
        body = body.child(field_set("sched-editor-context", "Run context", None, context, Chrome::Default, p, t));
    }

    // Access and notifications
    let mut access = Vec::new();
    if let Some(title) = &ed.posts_in_chat_title {
        access.push(row_field(
            "sched-editor-posts-in",
            &format!("Posts in {title}"),
            Some(ed.posts_in_error.as_deref().unwrap_or(
                "Each run’s prompt and answer land in that chat. Use its own chat to keep runs in a chat of their own.",
            )),
            Button::<H>::new("sched-editor-own-chat", "Use its own chat")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|h, _| {
                    let result = h.scheduled_use_own_chat();
                    if let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() {
                        match result {
                            Ok(()) => ed.posts_in_chat_title = None,
                            Err(e) => ed.posts_in_error = Some(e),
                        }
                    }
                })
                .build(p, t),
            FieldLayout::Trailing,
            look,
        ));
    }
    let mut ws_options = vec![opt(NO_WORKSPACE, "No workspace")];
    for w in st.workspaces.iter().filter(|w| !w.no_workspace || Some(&w.id) == d.workspace_id.as_ref()) {
        ws_options.push(opt(w.id.clone(), w.name.clone()));
    }
    access.push(row_field(
        "sched-editor-workspace-field",
        "Workspace",
        Some("Paths are always re-resolved by Aiden when the task runs."),
        select_control::<H>(
            ed,
            EditorSelect::Workspace,
            d.workspace_id.as_deref().unwrap_or(NO_WORKSPACE),
            "",
            &ws_options,
            owned,
            look,
        ),
        FieldLayout::Split,
        look,
    ));
    if llm {
        access.push(row_field(
            "sched-editor-permission-field",
            "Permission",
            Some("Read-only can inspect context. Full can edit files and run commands without asking."),
            select_control::<H>(
                ed,
                EditorSelect::Permission,
                if full { "full" } else { "read-only" },
                "",
                &[opt("read-only", "Read-only"), opt("full", "Full")],
                owned,
                look,
            ),
            FieldLayout::Split,
            look,
        ));
        let web = d.web_search_enabled.unwrap_or(false);
        let mut web_switch = switch::<H>(
            "sched-editor-web-search",
            "Allow Web Search for this scheduled task",
            web,
            move |h| {
                h.scheduled_editor_action(EditorAction::SetWebSearch(!web));
            },
            p,
        );
        if owned {
            web_switch = web_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }
        access.push(row_field(
            "sched-editor-web-search-field",
            "Web Search",
            Some("Allow this task to search the public web unattended. Search queries may include task context."),
            web_switch,
            FieldLayout::Trailing,
            look,
        ));
        let mcp_body = if st.mcp_unavailable {
            red_callout("Connectors could not be loaded. Retry from Settings before granting connector access.", look)
        } else if choices.visible_mcp_servers.is_empty() {
            small("No connectors are enabled. Connect one in Settings → Connectors.", p.text3, look)
        } else {
            let mut list = col()
                .key("sched-editor-mcp-list")
                .role("list")
                .w_full()
                .max_h(192.0)
                .radius(RADII.control)
                .fill(p.background)
                .clip_rounded(RADII.control)
                .scroll(rune::ScrollSpec::default());
            for (i, server) in choices.visible_mcp_servers.iter().enumerate() {
                if i > 0 {
                    list = list.child(el().h(1.0).w_full().fill(p.separator));
                }
                let on = selected.contains(&server.id);
                let id = server.id.clone();
                let mut copy = col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(server.name.clone()).font(t.small_strong).color(p.text).truncate());
                if !server.enabled {
                    copy = copy.child(
                        small(
                            server.unavailable_reason.clone().unwrap_or_else(|| "Disabled or removed".to_owned()),
                            p.status(Tone::Red).ink,
                            look,
                        )
                        .mt(2.0),
                    );
                }
                let mut sw = switch::<H>(
                    &format!("sched-editor-mcp-{}", server.id),
                    &format!("{} {} for this scheduled task", if on { "Remove" } else { "Allow" }, server.name),
                    on,
                    move |h| h.scheduled_editor_action(EditorAction::ToggleMcp(id.clone(), !on)),
                    p,
                );
                if owned || (!server.enabled && !on) {
                    sw = sw.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
                }
                list = list.child(
                    row()
                        .key(format!("sched-editor-mcp-row-{}", server.id))
                        .role("listitem")
                        .min_h(44.0)
                        .items_center()
                        .gap(12.0)
                        .px(12.0)
                        .py(8.0)
                        .child(copy)
                        .child(sw),
                );
            }
            list
        };
        access.push(row_field(
            "sched-editor-connectors",
            "Connectors",
            Some("Choose the exact connectors this automation may call unattended. Connector access requires Full permission."),
            mcp_body,
            FieldLayout::Vertical,
            look,
        ));
    } else {
        access.push(row_field(
            "sched-editor-permission-field",
            "Permission",
            Some("Scripts can change files or the system, so scheduled scripts always require Full access."),
            text("Full").font(t.small_strong).color(p.text),
            FieldLayout::Trailing,
            look,
        ));
    }
    if owned {
        access.push(
            col()
                .key("sched-editor-assistant-owned")
                .mx(16.0)
                .mb(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .padding(12.0)
                .child(small(
                    "Project, permission, and connector scope were approved with Aiden Assistant. Edit those fields through Aiden so the complete final scope can be confirmed again.",
                    p.text2,
                    look,
                )),
        );
    }
    if !owned && d.workspace_id.is_some() && !selected.is_empty() {
        access.push(
            red_callout("Choose either a workspace or connectors. Split combined work into separate tasks.", look)
                .mx(16.0)
                .mb(12.0),
        );
    }
    if selected.len() > MAX_MCP_SERVERS {
        access.push(red_callout("Choose at most 16 connectors for one scheduled task.", look).mx(16.0).mb(12.0));
    }
    if full {
        let watches_script = matches!(
            &trigger,
            Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. })
        );
        let message = if !llm || watches_script {
            "Scripts run unattended with Full access. Review binds this file and location. Edits take effect automatically; replacing the file requires review again.".to_owned()
        } else if !selected.is_empty() {
            format!(
                "This task may call {} selected {} unattended. Connector tools may read or change external data.",
                selected.len(),
                if selected.len() == 1 { "connector" } else { "connectors" }
            )
        } else {
            "Full tasks run edits and commands unattended. Use it only for a prompt you trust.".to_owned()
        };
        access.push(
            el().key("sched-editor-full-warning").px(16.0).pb(16.0).child(
                row()
                    .radius(RADII.card)
                    .fill(p.status(Tone::Red).surface)
                    .padding(12.0)
                    .gap(8.0)
                    .child(
                        icon(&aiden_icons::lucide::SHIELD_ALERT, 16.0)
                            .color(p.status(Tone::Red).ink)
                            .mt(2.0)
                            .a11y_hidden(),
                    )
                    .child(text(message).font(t.small).color(p.status(Tone::Red).ink).wrap().grow(1.0).min_w(0.0)),
            ),
        );
    }
    let notify = d.notify.unwrap_or(true);
    access.push(row_field(
        "sched-editor-notify-field",
        "Notify after runs",
        Some("Silent scripts never create a notification."),
        switch::<H>(
            "sched-editor-notify",
            "Notify after scheduled task runs",
            notify,
            move |h| {
                h.scheduled_editor_action(EditorAction::SetNotify(!notify));
            },
            p,
        ),
        FieldLayout::Trailing,
        look,
    ));
    body.child(field_set("sched-editor-access", "Access and notifications", None, access, Chrome::Default, p, t))
}

fn preview_for<H: ScheduledViewHost>(host: &H, d: &ScheduledTaskInput) -> Result<Vec<i64>, String> {
    let tz = d.timezone.clone().unwrap_or_default();
    if d.trigger.clone().flatten().is_some() || d.cron.trim().is_empty() || tz.trim().is_empty() {
        return Ok(Vec::new());
    }
    host.scheduled_preview(&d.cron, &tz)
}

fn review_body<H: ScheduledViewHost>(host: &H, ed: &ScheduledEditorState, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let d = ed.effective();
    let trigger = d.trigger.clone().flatten();
    let selected = d.mcp_server_ids.clone().unwrap_or_default();
    let choices = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected);
    let local = aiden_schedule::tz::system_timezone();
    let when = match &trigger {
        Some(t @ ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Script { .. }, .. }) => {
            match &ed.script_label {
                Some(label) => format!("{} ({label})", format_scheduled_task_trigger_label(t)),
                None => format_scheduled_task_trigger_label(t),
            }
        }
        Some(t) => format_scheduled_task_trigger_label(t),
        None => format_schedule(&d.cron, d.timezone.as_deref().unwrap_or(&local)),
    };
    let what = if d.mode == Some(ScheduledTaskMode::Script) {
        ed.script_label.clone().or(d.script.clone()).unwrap_or_default()
    } else {
        d.prompt.clone().unwrap_or_default()
    };
    let workspace = d
        .workspace_id
        .as_ref()
        .and_then(|id| st.workspaces.iter().find(|w| &w.id == id))
        .map_or("No selected workspace".to_owned(), |w| w.name.clone());
    let connectors = if selected.is_empty() {
        "No connections".to_owned()
    } else {
        selected
            .iter()
            .map(|id| {
                choices
                    .visible_mcp_servers
                    .iter()
                    .find(|s| &s.id == id)
                    .map_or("Unavailable connection".to_owned(), |s| s.name.clone())
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let full = d.permission == Some(ScheduledTaskPermission::Full);
    let mut rows = vec![
        row_field(
            "sched-review-name",
            &d.name,
            Some(&when),
            Button::<H>::new("sched-review-edit", "Edit choices")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(|h, _| h.scheduled_editor_back_to_edit())
                .build(p, t),
            FieldLayout::Trailing,
            look,
        ),
        row_field(
            "sched-review-what",
            "What Aiden will do",
            None,
            text(what).font(t.regular).color(p.text).wrap(),
            FieldLayout::Vertical,
            look,
        ),
        row_field(
            "sched-review-access",
            "Access",
            None,
            col()
                .child(
                    text(if full {
                        "Full access · Runs without asking you each time."
                    } else {
                        "Read-only · Can inspect information without making changes."
                    })
                    .font(t.regular)
                    .color(p.text)
                    .wrap(),
                )
                .child(
                    text(format!(
                        "{workspace} · {connectors} · Web search {}",
                        if d.web_search_enabled.unwrap_or(false) { "on" } else { "off" }
                    ))
                    .font(t.regular)
                    .color(p.text2)
                    .wrap(),
                ),
            FieldLayout::Vertical,
            look,
        ),
    ];
    if ed.script_to_prepare().is_some() {
        rows.push(
            text("Edits to this file take effect on the next run. Replacing the file requires review again. Aiden credentials are withheld; tooling environment variables remain available.")
                .key("sched-review-script-note")
                .font(t.regular)
                .color(p.text2)
                .wrap()
                .px(16.0)
                .py(12.0),
        );
    }
    let results = match &ed.posts_in_chat_title {
        Some(title) => format!("Results appear in “{title}”."),
        None => "Results appear in the task’s chat.".to_owned(),
    };
    rows.push(row_field(
        "sched-review-awake",
        "Keep this device awake",
        None,
        text(format!("Aiden must be open on this device for the task to run. {results}"))
            .font(t.regular)
            .color(p.text2)
            .wrap(),
        FieldLayout::Vertical,
        look,
    ));
    if let Some(err) = &ed.save_error {
        rows.push(red_callout(err, look).role("alert").label(err.clone()).mx(16.0).mb(12.0));
    }
    field_set("sched-review", "Review your task", None, rows, Chrome::Default, p, t)
}

/// Enter in one of the editor's single-line fields: the footer's action, only while it is enabled.
fn editor_submit<H: ScheduledViewHost>(h: &mut H, _tx: &mut Tx) {
    let st = h.scheduled_view_state();
    let Some(ed) = st.editor.as_ref() else { return };
    let preview = preview_for(&*h, &ed.effective());
    let valid = editor_valid(ed, st, preview.as_ref().err().map(String::as_str));
    if valid && !ed.preparing_script && !ed.saving && !st.busy {
        editor_confirm(h);
    }
}

/// The editor footer's action: Review task, then Create/Save task.
fn editor_confirm<H: ScheduledViewHost>(h: &mut H) {
    let reviewing = h.scheduled_view_state().editor.as_ref().is_some_and(|ed| ed.reviewing);
    if reviewing {
        if let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() {
            ed.save_error = None;
        }
        h.scheduled_editor_save();
    } else {
        h.scheduled_editor_review();
    }
}

/// Render the editor dialog (`ScheduledTaskEditor`), or nothing while closed.
pub fn render_scheduled_task_editor<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let Some(ed) = st.editor.as_ref() else {
        return el();
    };
    let d = ed.effective();
    let preview = preview_for(host, &d);
    let valid = editor_valid(ed, st, preview.as_ref().err().map(String::as_str));
    let editing = d.id.is_some();
    let confirm = if ed.reviewing { if editing { "Save task" } else { "Create task" } } else { "Review task" };
    let body = if ed.reviewing { review_body(host, ed, look) } else { edit_form(host, ed, look) };
    // NOTE S-final2: `submitOnEnter` (`shouldSubmitDialogOnEnter`): Enter in a single-line field
    // (each field's `on_submit`, [`editor_submit`]), or Mod+Enter on a focused control in the
    // dialog, runs the footer's action while it is enabled. Plain Enter stays the focused button's
    // or select's; Shift/Alt+Enter never submit. Rune keeps every key typed into the prompt's
    // textarea, so Mod+Enter there is the field's (React submits it).
    let can_confirm = valid && !ed.preparing_script && !ed.saving && !st.busy;
    let body = body.on_key(move |h: &mut H, key: &rune::KeyEvent, _tx: &mut Tx| {
        if key.key != rune::Key::Enter || !key.mods.cmd || key.mods.shift || key.mods.alt || !can_confirm {
            return false;
        }
        editor_confirm(h);
        true
    });
    let mut state = ed.dialog.clone();
    state.busy = ed.saving || st.busy;
    let footer = dialog_footer(
        DialogActions {
            key: EDITOR_KEY,
            cancel_label: None,
            confirm_label: Some(confirm),
            confirm_hidden: false,
            confirm_disabled: !valid || ed.preparing_script,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.scheduled_editor_close()),
            on_confirm: Box::new(|h: &mut H, _tx: &mut Tx| editor_confirm(h)),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: EDITOR_KEY,
            title: if editing { "Edit scheduled task" } else { "Create scheduled task" },
            description: Some("Aiden runs this task on your device while the app is open."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: look.viewport,
        },
        &state,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| h.scheduled_editor_close(),
        &look.m,
        p,
        t,
    )
}
