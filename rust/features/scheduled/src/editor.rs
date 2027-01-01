//! The scheduled task editor (`renderer/components/scheduled-task-editor.tsx`): a large dialog
//! with the task, its timing (schedule or trigger), run context and access, then a review step.
//!
//! Text fields live in [`rune::TextEdit`]s that Rune edits in place; [`ScheduledEditorState::effective`]
//! folds them into the draft whenever the editor reads it, the way React's `onChange` handlers
//! keep `draft` current.

mod checks;
mod connected;
mod controls;
mod form;
mod mcp_event;
mod review;
mod schedule;
mod validation;
mod watch;

use std::sync::atomic::{AtomicU64, Ordering};

use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::mcp_push::McpPushEventDescriptor;
use aiden_schedule::trigger::{
    ConnectorWatchCondition, ScheduledTaskCodemodePrecheck, ScheduledTaskCodemodeTestResult,
    ScheduledTaskConnectorSourceLabels, ScheduledTaskTrigger, ScheduledTaskWatchSource,
};
use aiden_schedule::types::{ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_ui::components::date_time::{Clock, DateTimePicker, DateTimeValue, TimeValue};
use aiden_ui::components::overlay::DialogState;
use rune::TextEdit;

use crate::host::{ScheduledViewHost, ScheduledViewState};
use crate::task_view::{
    ACP_HARNESS_PROVIDER_IDS, EditorProvider, ScheduleCadenceKind, ScheduleDraft, cron_from_schedule_draft,
    new_connector_trigger, parse_link_filter_lines, schedule_draft_from_cron, scheduled_task_mcp_server_choices,
    scheduled_task_provider_model_options, scheduled_task_provider_pin, time_fields, uses_legacy_inherited_mcp,
};

pub use form::model_label;
pub use review::render_scheduled_task_editor;
pub use schedule::{format_datetime_input, parse_datetime_input, upcoming_label};
pub use validation::{editor_valid, trigger_is_valid};

/// The editor dialog's key.
pub const EDITOR_KEY: &str = "scheduled-task-editor";
/// `APP_DEFAULT_PROVIDER_CHOICE`.
pub const APP_DEFAULT_PROVIDER: &str = "__app_default__";
/// The workspace select's "No workspace" value.
pub const NO_WORKSPACE: &str = "__none__";
/// The most connectors one task may call.
pub const MAX_MCP_SERVERS: usize = 16;

/// `CADENCE_OPTIONS`.
pub const CADENCE_OPTIONS: [(ScheduleCadenceKind, &str); 8] = [
    (ScheduleCadenceKind::Once, "Once (one-shot)"),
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
    McpServer,
    McpEvent,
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
            Self::McpServer => "sched-editor-mcp-server",
            Self::McpEvent => "sched-editor-mcp-advertised",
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
            Self::McpServer => "MCP event server",
            Self::McpEvent => "Advertised MCP events",
        }
    }
}

/// The JavaScript a dry run checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodemodeTarget {
    /// The watch's own check.
    Watch,
    /// The filter on a pushed MCP event.
    McpFilter,
    /// The check before a scheduled run.
    Precheck,
}

/// One JavaScript dry run: running, or what the last one gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodemodeTest {
    /// The run whose answer is still wanted.
    pub running: Option<u64>,
    pub result: Option<ScheduledTaskCodemodeTestResult>,
    pub error: Option<String>,
}

/// A date and time field, which opens a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarField {
    RunAt,
    Expires,
}

/// One editor choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorAction {
    SetMode(ScheduledTaskMode),
    /// A select's value.
    Choose(EditorSelect, String),
    ToggleSelect(EditorSelect),
    CloseSelect,
    /// Opens or closes a date and time field's calendar.
    ToggleCalendar(CalendarField),
    CloseCalendar,
    /// The open calendar's date and time.
    PickDateTime(DateTimeValue),
    /// The Time field's segments make a whole time.
    PickTime(TimeValue),
    Highlight(Option<usize>),
    ToggleMcp(String, bool),
    SetWebSearch(bool),
    SetNotify(bool),
    SetUnreadOnly(bool),
    ToggleAdvanced,
    /// The "Zero-token JS pre-check" disclosure.
    TogglePrecheckSection,
    /// "Enable zero-token JS pre-check".
    SetPrecheck(bool),
    /// Clear on "Stop automatically".
    ClearExpiry,
    /// A dry run answered.
    CodemodeTested {
        target: CodemodeTarget,
        run: u64,
        result: Box<Result<ScheduledTaskCodemodeTestResult, String>>,
    },
    /// Load events answered.
    McpEventsLoaded {
        run: u64,
        result: Result<Vec<McpPushEventDescriptor>, String>,
    },
    /// Find sources finished; the answer to another run or another editor is dropped.
    SourcesFound {
        run: u64,
        result: Result<ConnectorSourceList, String>,
    },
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
    /// The Find sources under way.
    pub finding_sources: Option<u64>,
    pub scripts: Vec<String>,
    pub name: TextEdit,
    pub prompt: TextEdit,
    pub script: TextEdit,
    pub custom_cron: TextEdit,
    pub minutes: TextEdit,
    pub time: TextEdit,
    /// The Time field's segments; what they say is copied to `time`.
    pub clock: Clock,
    pub watch_url: TextEdit,
    pub sender: TextEdit,
    pub subject: TextEdit,
    pub look_ahead: TextEdit,
    pub calendar_timezone: TextEdit,
    pub link_filters: TextEdit,
    pub link_fields: TextEdit,
    pub link_dedupe: TextEdit,
    pub link_signature: TextEdit,
    /// "Run at" and "Stop automatically": a date and time in this computer's time.
    pub run_at: TextEdit,
    pub expires_at: TextEdit,
    /// The calendar of `open_calendar`'s field.
    pub calendar: DateTimePicker,
    pub open_calendar: Option<CalendarField>,
    pub check_code: TextEdit,
    pub check_args: TextEdit,
    pub mcp_event: TextEdit,
    pub mcp_uri: TextEdit,
    pub mcp_filter: TextEdit,
    pub precheck_code: TextEdit,
    pub precheck_args: TextEdit,
    pub precheck_open: bool,
    pub check_test: CodemodeTest,
    pub filter_test: CodemodeTest,
    pub precheck_test: CodemodeTest,
    /// What the chosen server says it can push; `None` until Load events.
    pub mcp_events: Option<Vec<McpPushEventDescriptor>>,
    pub mcp_events_running: Option<u64>,
    pub mcp_events_error: Option<String>,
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

/// `initialScheduleDraftFor`: a one-shot opens on Once, anything else on its cron.
fn initial_schedule_draft(initial: &ScheduledTaskInput) -> ScheduleDraft {
    if initial.trigger.clone().flatten().is_none() && initial.run_at.flatten().is_some() {
        return ScheduleDraft {
            cadence: ScheduleCadenceKind::Once,
            custom_cron: String::new(),
            ..ScheduleDraft::default()
        };
    }
    schedule_draft_from_cron(&initial.cron)
}

/// Taking a field away: `null` when the saved task had it (so the store removes it), else unset.
fn removed<T>(initial: &Option<Option<T>>) -> Option<Option<T>> {
    matches!(initial, Some(Some(_))).then_some(None)
}

/// `parseOptionalJsonArgs`: empty is no arguments.
pub fn parse_optional_json_args(raw: &str) -> Result<Option<serde_json::Value>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(trimmed).map(Some).map_err(|_| "Arguments must be valid JSON.".to_owned())
}

fn json_text(value: Option<&serde_json::Value>) -> String {
    value.and_then(|value| serde_json::to_string_pretty(value).ok()).unwrap_or_default()
}

/// A number no other dry run or event list of this app has, so a late answer never lands in
/// another editor.
fn next_run() -> u64 {
    static RUN: AtomicU64 = AtomicU64::new(1);
    RUN.fetch_add(1, Ordering::Relaxed)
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
        let mut state = Self { schedule: initial_schedule_draft(&initial), initial, draft, ..Self::default() };
        state.dialog.open = true;
        state.name = TextEdit::new(&state.draft.name);
        state.prompt = TextEdit::new(state.draft.prompt.as_deref().unwrap_or(""));
        state.script = TextEdit::new(state.draft.script.as_deref().unwrap_or(""));
        state.precheck_open = state.initial.precheck.as_ref().is_some_and(Option::is_some);
        state.load_schedule_texts();
        state.load_trigger_texts();
        state.load_time_texts();
        state.load_precheck_texts();
        state
    }

    fn load_schedule_texts(&mut self) {
        self.custom_cron = TextEdit::new(&self.schedule.custom_cron);
        self.minutes = TextEdit::new(self.schedule.minute_interval.to_string());
        self.time = TextEdit::new(&self.schedule.time);
        self.clock = Clock::new(TimeValue::parse(&self.schedule.time));
    }

    /// The text of a field that has a calendar.
    fn calendar_text(&mut self, field: CalendarField) -> &mut TextEdit {
        match field {
            CalendarField::RunAt => &mut self.run_at,
            CalendarField::Expires => &mut self.expires_at,
        }
    }

    fn load_time_texts(&mut self) {
        self.run_at = TextEdit::new(format_datetime_input(self.draft.run_at.flatten()));
        self.expires_at = TextEdit::new(format_datetime_input(self.draft.expires_at.flatten()));
    }

    fn load_precheck_texts(&mut self) {
        let precheck = self.draft.precheck.clone().flatten();
        self.precheck_code = TextEdit::new(precheck.as_ref().map_or("", |check| check.code.as_str()));
        self.precheck_args = TextEdit::new(json_text(precheck.as_ref().and_then(|check| check.args.as_ref())));
    }

    fn load_trigger_texts(&mut self) {
        let trigger = self.draft.trigger.clone().flatten();
        let (mut code, mut args, mut event, mut uri, mut filter) =
            (String::new(), String::new(), String::new(), String::new(), String::new());
        match &trigger {
            Some(ScheduledTaskTrigger::Watch {
                source: ScheduledTaskWatchSource::Codemode { code: check, args: input },
                ..
            }) => {
                code.clone_from(check);
                args = json_text(input.as_ref());
            }
            Some(ScheduledTaskTrigger::McpEvent { event: name, resource_uri, code: check, .. }) => {
                event.clone_from(name);
                uri = resource_uri.clone().unwrap_or_default();
                filter = check.clone().unwrap_or_default();
            }
            _ => {}
        }
        self.check_code = TextEdit::new(&code);
        self.check_args = TextEdit::new(&args);
        self.mcp_event = TextEdit::new(&event);
        self.mcp_uri = TextEdit::new(&uri);
        self.mcp_filter = TextEdit::new(&filter);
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
        if d.trigger.clone().flatten().is_none()
            && schedule.cadence == ScheduleCadenceKind::Once
            && self.run_at.text.trim() != format_datetime_input(d.run_at.flatten())
        {
            d.run_at = match parse_datetime_input(&self.run_at.text) {
                Some(at) => Some(Some(at)),
                None => removed(&self.initial.run_at),
            };
        }
        if self.expires_at.text.trim() != format_datetime_input(d.expires_at.flatten()) {
            d.expires_at = match parse_datetime_input(&self.expires_at.text) {
                Some(at) => Some(Some(at)),
                None => removed(&self.initial.expires_at),
            };
        }
        if let Some(Some(precheck)) = d.precheck.as_mut() {
            precheck.code.clone_from(&self.precheck_code.text);
            // Arguments that are not JSON keep the last good ones; the editor blocks Review.
            if let Ok(args) = parse_optional_json_args(&self.precheck_args.text) {
                precheck.args = args;
            }
        }
        if let Some(Some(trigger)) = d.trigger.as_mut() {
            match trigger {
                ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, args }, .. } => {
                    code.clone_from(&self.check_code.text);
                    if let Ok(input) = parse_optional_json_args(&self.check_args.text) {
                        *args = input;
                    }
                }
                ScheduledTaskTrigger::McpEvent { event, resource_uri, code, .. } => {
                    event.clone_from(&self.mcp_event.text);
                    *resource_uri = Some(self.mcp_uri.text.trim().to_owned()).filter(|uri| !uri.is_empty());
                    *code = Some(self.mcp_filter.text.clone()).filter(|code| !code.trim().is_empty());
                }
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

    fn update_schedule(&mut self, now_ms: i64, update: impl FnOnce(&mut ScheduleDraft)) {
        update(&mut self.schedule);
        let cron = cron_from_schedule_draft(&self.schedule);
        if self.schedule.cadence != ScheduleCadenceKind::Custom {
            self.schedule.custom_cron.clone_from(&cron);
        }
        self.draft.cron = cron;
        self.load_schedule_texts();
        if self.schedule.cadence == ScheduleCadenceKind::Once {
            let in_an_hour = now_ms.saturating_add(3_600_000 + 59_999).div_euclid(60_000) * 60_000;
            let at = self.draft.run_at.flatten().or(self.initial.run_at.flatten()).unwrap_or(in_an_hour);
            self.draft.run_at = Some(Some(at));
            self.clear_precheck();
        } else {
            self.draft.run_at = removed(&self.initial.run_at);
        }
        self.run_at = TextEdit::new(format_datetime_input(self.draft.run_at.flatten()));
    }

    fn clear_precheck(&mut self) {
        self.draft.precheck = removed(&self.initial.precheck);
        self.precheck_test = CodemodeTest::default();
        self.load_precheck_texts();
    }

    fn forget_mcp_events(&mut self) {
        self.mcp_events = None;
        self.mcp_events_running = None;
        self.mcp_events_error = None;
    }

    fn test_mut(&mut self, target: CodemodeTarget) -> &mut CodemodeTest {
        match target {
            CodemodeTarget::Watch => &mut self.check_test,
            CodemodeTarget::McpFilter => &mut self.filter_test,
            CodemodeTarget::Precheck => &mut self.precheck_test,
        }
    }

    /// What a dry run of `target` sends (`schedule:testCodemode`), or `None` while its code is
    /// empty or its arguments are not JSON.
    pub fn test_input(&self, target: CodemodeTarget) -> Option<AppTestCodemodeInput> {
        let draft = self.effective();
        let (code, args) = match (target, draft.trigger.flatten(), draft.precheck.flatten()) {
            (
                CodemodeTarget::Watch,
                Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. }),
                _,
            ) => (code, parse_optional_json_args(&self.check_args.text).ok()?),
            (CodemodeTarget::McpFilter, Some(ScheduledTaskTrigger::McpEvent { code: Some(code), args, .. }), _) => {
                (code, args.map(serde_json::Value::Object))
            }
            (CodemodeTarget::Precheck, None, Some(check)) => {
                (check.code, parse_optional_json_args(&self.precheck_args.text).ok()?)
            }
            _ => return None,
        };
        (!code.trim().is_empty()).then(|| AppTestCodemodeInput {
            code,
            args,
            state: None,
            event: None,
            workspace_id: draft.workspace_id,
            mcp_server_ids: draft.mcp_server_ids.filter(|ids| !ids.is_empty()),
            mcp_server_bindings: None,
            permission: draft.permission.unwrap_or(ScheduledTaskPermission::ReadOnly),
        })
    }

    fn set_trigger(&mut self, trigger: Option<ScheduledTaskTrigger>) {
        self.draft.trigger = Some(trigger);
        self.load_trigger_texts();
    }

    /// Back to the schedule: `null` when the saved task had a trigger (so the store removes it),
    /// else unset. A one-shot gets its time back.
    fn leave_trigger(&mut self, now_ms: i64) {
        self.draft.trigger = removed(&self.initial.trigger);
        self.load_trigger_texts();
        if self.schedule.cadence == ScheduleCadenceKind::Once {
            self.update_schedule(now_ms, |_| {});
        }
    }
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
        run_at: task.run_at.map(Some),
        expires_at: task.expires_at.map(Some),
        precheck: task.precheck.clone().map(Some),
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

/// Apply one editor choice at `now_ms`.
pub fn apply(st: &mut ScheduledViewState, now_ms: i64, action: EditorAction) {
    let providers: Vec<EditorProvider> = usable_providers(st).into_iter().cloned().collect();
    let hidden = st.hidden_models.clone();
    let live = st.live_selection.as_ref().map(|s| s.model.clone());
    let selected = st.editor.as_ref().and_then(|ed| ed.draft.mcp_server_ids.clone()).unwrap_or_default();
    let first_server = scheduled_task_mcp_server_choices(&st.mcp_servers, &selected)
        .visible_mcp_servers
        .into_iter()
        .find(|server| server.enabled)
        .map(|server| server.id);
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
        EditorAction::ToggleCalendar(field) => {
            if ed.open_calendar == Some(field) {
                ed.open_calendar = None;
                return;
            }
            let fallback = schedule::civil_datetime(now_ms.saturating_add(3_600_000));
            let shown = schedule::parse_datetime_input(&ed.calendar_text(field).text);
            if let Some(fallback) = fallback {
                ed.calendar = DateTimePicker::open(shown.and_then(schedule::civil_datetime), fallback);
                ed.open_calendar = Some(field);
            }
            return;
        }
        EditorAction::CloseCalendar => {
            ed.open_calendar = None;
            return;
        }
        EditorAction::PickDateTime(value) => {
            if let Some(field) = ed.open_calendar {
                *ed.calendar_text(field) = TextEdit::new(schedule::datetime_text(value));
            }
            return;
        }
        EditorAction::PickTime(value) => {
            ed.time = TextEdit::new(value.format_24(false));
            return;
        }
        EditorAction::ToggleAdvanced => {
            ed.advanced_open = !ed.advanced_open;
            return;
        }
        EditorAction::TogglePrecheckSection => {
            ed.precheck_open = !ed.precheck_open;
            return;
        }
        EditorAction::CodemodeTested { target, run, result } => {
            let test = ed.test_mut(target);
            if test.running == Some(run) {
                let (result, error) = match *result {
                    Ok(result) => (Some(result), None),
                    Err(error) => (None, Some(error)),
                };
                *test = CodemodeTest { running: None, result, error };
            }
            return;
        }
        EditorAction::McpEventsLoaded { run, result } => {
            if ed.mcp_events_running == Some(run) {
                ed.mcp_events_running = None;
                match result {
                    Ok(events) => ed.mcp_events = Some(events),
                    Err(error) => ed.mcp_events_error = Some(error),
                }
            }
            return;
        }
        EditorAction::SourcesFound { run, result } => {
            if ed.finding_sources != Some(run) {
                return;
            }
            ed.finding_sources = None;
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
                    ed.leave_trigger(now_ms);
                }
                if ed.draft.precheck.clone().flatten().is_some() {
                    ed.clear_precheck();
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
        EditorAction::SetPrecheck(on) => {
            ed.clear_precheck();
            if on {
                ed.draft.precheck =
                    Some(Some(ed.initial.precheck.clone().flatten().unwrap_or_else(|| {
                        ScheduledTaskCodemodePrecheck { code: checks::WAKES.to_owned(), args: None }
                    })));
                ed.load_precheck_texts();
            }
        }
        EditorAction::ClearExpiry => {
            ed.draft.expires_at = removed(&ed.initial.expires_at);
            ed.expires_at = TextEdit::default();
            // Checks more than once a minute need an end.
            if let Some(Some(ScheduledTaskTrigger::Watch { every_seconds, every_minutes, .. })) =
                ed.draft.trigger.as_mut()
                && every_seconds.is_some_and(|seconds| seconds < 60)
            {
                *every_seconds = None;
                *every_minutes = (*every_minutes).max(1);
            }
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
            let models = ModelChoices { providers: &providers, hidden: hidden.as_ref(), live: live.as_deref() };
            choose(ed, sel, &value, now_ms, &models, first_server);
        }
        _ => {}
    }
}

/// What the Provider select reads.
struct ModelChoices<'a> {
    providers: &'a [EditorProvider],
    hidden: Option<&'a aiden_json::Value>,
    live: Option<&'a str>,
}

fn choose(
    ed: &mut ScheduledEditorState,
    sel: EditorSelect,
    value: &str,
    now_ms: i64,
    models: &ModelChoices<'_>,
    first_server: Option<String>,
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
                        every_seconds: None,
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
                "mcp_event" => Some(match (&trigger, &saved) {
                    (Some(t @ ScheduledTaskTrigger::McpEvent { .. }), _)
                    | (_, Some(t @ ScheduledTaskTrigger::McpEvent { .. })) => t.clone(),
                    _ => ScheduledTaskTrigger::McpEvent {
                        server_id: first_server.unwrap_or_default(),
                        event: String::new(),
                        resource_uri: None,
                        args: None,
                        code: None,
                    },
                }),
                _ => None,
            };
            ed.check_test = CodemodeTest::default();
            ed.filter_test = CodemodeTest::default();
            ed.forget_mcp_events();
            match next {
                Some(t) => {
                    ed.set_trigger(Some(t));
                    if ed.draft.run_at.is_some() {
                        ed.draft.run_at = removed(&ed.initial.run_at);
                        ed.run_at = TextEdit::default();
                    }
                    if ed.draft.precheck.clone().flatten().is_some() {
                        ed.clear_precheck();
                    }
                }
                None => ed.leave_trigger(now_ms),
            }
        }
        EditorSelect::Repeat => {
            if let Some(cadence) = ScheduleCadenceKind::parse(value) {
                ed.update_schedule(now_ms, |s| s.cadence = cadence);
            }
        }
        EditorSelect::Minute => {
            let minute = value.to_owned();
            ed.update_schedule(now_ms, |s| s.time = format!("00:{minute}"));
        }
        EditorSelect::Weekday => {
            if let Ok(n) = value.parse() {
                ed.update_schedule(now_ms, |s| s.weekday = n);
            }
        }
        EditorSelect::MonthDay => {
            if let Ok(n) = value.parse() {
                ed.update_schedule(now_ms, |s| s.month_day = n);
            }
        }
        EditorSelect::Timezone => ed.draft.timezone = Some(value.to_owned()),
        EditorSelect::Provider => {
            if value == APP_DEFAULT_PROVIDER {
                ed.draft.provider_id = None;
                ed.draft.model = None;
                return;
            }
            let Some(provider) = models.providers.iter().find(|p| p.id == value) else {
                return;
            };
            // A pinned model stays pinned only when the provider is unchanged.
            let pinned = if ed.draft.provider_id.as_deref() == Some(provider.id.as_str()) {
                ed.draft.model.clone()
            } else {
                None
            };
            let options =
                scheduled_task_provider_model_options(provider, models.hidden, pinned.as_deref(), models.live);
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
            if let Some(ScheduledTaskTrigger::Watch { source, every_minutes, every_seconds, agent_proposed }) = trigger
            {
                ed.check_test = CodemodeTest::default();
                let next = match value {
                    "codemode" => ScheduledTaskTrigger::Watch {
                        source: ScheduledTaskWatchSource::Codemode {
                            code: match source {
                                ScheduledTaskWatchSource::Codemode { code, .. } => code,
                                _ => checks::STAYS_QUIET.to_owned(),
                            },
                            args: None,
                        },
                        every_minutes: every_minutes.max(1),
                        every_seconds,
                        agent_proposed,
                    },
                    _ => ScheduledTaskTrigger::Watch {
                        source: if value == "script" {
                            ScheduledTaskWatchSource::Script { script: ed.scripts.first().cloned().unwrap_or_default() }
                        } else {
                            ScheduledTaskWatchSource::Url { url: String::new() }
                        },
                        every_minutes: every_minutes.max(5),
                        every_seconds: None,
                        agent_proposed,
                    },
                };
                ed.set_trigger(Some(next));
            }
        }
        EditorSelect::WatchScript => {
            if let Some(Some(ScheduledTaskTrigger::Watch { source, .. })) = ed.draft.trigger.as_mut() {
                *source = ScheduledTaskWatchSource::Script { script: value.to_owned() };
            }
        }
        EditorSelect::WatchEvery => {
            if let Some(Some(ScheduledTaskTrigger::Watch { every_minutes, every_seconds, .. })) =
                ed.draft.trigger.as_mut()
            {
                if let Some(seconds) = value.strip_prefix("s:").and_then(|n| n.parse().ok()) {
                    *every_minutes = (*every_minutes).max(1);
                    *every_seconds = Some(seconds);
                } else if let Ok(minutes) = value.strip_prefix("m:").unwrap_or(value).parse::<u32>() {
                    *every_minutes = minutes.max(1);
                    *every_seconds = None;
                }
            }
        }
        EditorSelect::ConnectorEvery => {
            if let Ok(n) = value.parse::<u32>()
                && let Some(Some(ScheduledTaskTrigger::Connector { every_minutes, .. })) = ed.draft.trigger.as_mut()
            {
                *every_minutes = n;
            }
        }
        EditorSelect::McpServer => {
            if let Some(Some(ScheduledTaskTrigger::McpEvent { server_id, .. })) = ed.draft.trigger.as_mut() {
                value.clone_into(server_id);
                ed.forget_mcp_events();
            }
        }
        EditorSelect::McpEvent => {
            let chosen = value
                .parse::<usize>()
                .ok()
                .and_then(|index| ed.mcp_events.as_ref().and_then(|events| events.get(index)).cloned());
            if let (Some(chosen), Some(Some(ScheduledTaskTrigger::McpEvent { event, resource_uri, .. }))) =
                (chosen, ed.draft.trigger.as_mut())
            {
                *event = chosen.event;
                *resource_uri = chosen.resource_uri.filter(|uri| !uri.is_empty());
                ed.load_trigger_texts();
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

/// Test check / Test filter: a dry run that keeps no state and wakes no model.
pub fn run_codemode_test<H: ScheduledViewHost + ?Sized>(h: &mut H, target: CodemodeTarget) {
    let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() else { return };
    let Some(input) = ed.test_input(target).filter(|_| ed.test_mut(target).running.is_none()) else { return };
    let run = next_run();
    *ed.test_mut(target) = CodemodeTest { running: Some(run), ..CodemodeTest::default() };
    h.scheduled_start_codemode_test(target, run, input);
}

/// Find sources: the mailboxes and calendars a task can watch.
pub fn find_sources<H: ScheduledViewHost + ?Sized>(h: &mut H) {
    let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() else { return };
    if ed.finding_sources.is_some() {
        return;
    }
    let run = next_run();
    ed.finding_sources = Some(run);
    ed.connector_error = None;
    h.scheduled_start_find_connector_sources(run);
}

/// Stops Find sources: an answer that is on its way is dropped, and what was found before stays.
pub fn stop_finding_sources<H: ScheduledViewHost + ?Sized>(h: &mut H) {
    let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() else { return };
    if ed.finding_sources.take().is_some() {
        h.scheduled_stop_find_connector_sources();
    }
}

/// Load events: what the chosen MCP server says it can push.
pub fn load_mcp_events<H: ScheduledViewHost + ?Sized>(h: &mut H) {
    let Some(ed) = h.scheduled_view_state_mut().editor.as_mut() else { return };
    let Some(ScheduledTaskTrigger::McpEvent { server_id, .. }) = ed.trigger() else { return };
    if server_id.is_empty() || ed.mcp_events_running.is_some() {
        return;
    }
    let run = next_run();
    ed.mcp_events_running = Some(run);
    ed.mcp_events_error = None;
    h.scheduled_start_mcp_events(run, server_id);
}
