//! Bot event-driven routines (file change, webhook link, URL/script watch)
//! (`renderer/main/bots/bot-event-routines.tsx`).

use aiden_bots::routine_trigger::{BotRoutineTrigger, format_bot_routine_trigger_label, parse_bot_watch_url};
use aiden_schedule::trigger::is_private_watch_address;
use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::connector_watches::format_watch_relative_time;

mod view;
pub use view::{EventRoutineLink, EventRoutinesHandlers, EventRoutinesProps, bot_event_routines_view};

/// Watch source: URL or script inside the Bot's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotWatchSource {
    Url { url: String },
    Script { script: String },
}

/// Event routine trigger (`BotEventRoutineTrigger`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotEventRoutineTrigger {
    FileChange {
        folder: String,
        /// Only files whose name matches this (`*.pdf`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
    Webhook,
    Watch {
        source: BotWatchSource,
        #[serde(rename = "everyMinutes")]
        every_minutes: u32,
        #[serde(rename = "agentProposed", default)]
        agent_proposed: bool,
    },
}

/// Runtime status of a watch routine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWatchStatus {
    #[serde(default)]
    pub failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// One event routine (`BotEventRoutineView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotEventRoutineView {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub trigger: BotEventRoutineTrigger,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<BotWatchStatus>,
}

/// Tone of a watch status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchLineTone {
    Normal,
    Error,
}

/// Status line for a watch routine (`botWatchStatusLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotWatchStatusLine {
    pub text: String,
    pub tone: WatchLineTone,
}

/// When the routine runs, in words (`formatBotRoutineTriggerLabel`).
pub fn bot_event_routine_label(trigger: &BotEventRoutineTrigger) -> String {
    let shared: Option<BotRoutineTrigger> =
        serde_json::to_value(trigger).ok().and_then(|value| serde_json::from_value(value).ok());
    shared.map(|trigger| format_bot_routine_trigger_label(&trigger)).unwrap_or_default()
}

/// `failuresBeforePause`: a watch turns itself off after this many failed checks in a row.
const FAILURES_BEFORE_PAUSE: u32 = 3;

/// Its last check, or why it isn't checking (`botWatchStatusLine`).
pub fn bot_watch_status_line(watch: &BotWatchStatus, enabled: bool, bot_name: &str, now_ms: i64) -> BotWatchStatusLine {
    let normal = |text: String| BotWatchStatusLine { text, tone: WatchLineTone::Normal };
    let error = |text: String| BotWatchStatusLine { text, tone: WatchLineTone::Error };
    let Some(checked_at) = watch.last_check_at else {
        return normal(if enabled { "First check soon." } else { "Not checked yet." }.to_owned());
    };
    let ago = format_watch_relative_time(checked_at, now_ms);
    if !enabled && watch.failures >= FAILURES_BEFORE_PAUSE {
        let why = watch.last_error.as_ref().map(|why| format!(" {why}")).unwrap_or_default();
        return error(format!(
            "Turned off after {} failed checks in a row.{why} Turn it on to try again.",
            watch.failures
        ));
    }
    match watch.last_result.as_deref() {
        Some("error") => {
            let streak = if watch.failures > 1 { format!(" ({} in a row)", watch.failures) } else { String::new() };
            let why = watch.last_error.as_deref().unwrap_or("the check failed.");
            error(format!("Couldn’t check {ago}{streak}: {why}"))
        }
        Some("changed") => normal(format!("Checked {ago} · Changed, so {bot_name} took a look")),
        Some("baseline") => normal(format!("Checked {ago} · Watching for changes from here")),
        _ => {
            let since = watch.same_since.and_then(short_local_time).map(|since| format!(" since {since}"));
            normal(format!("Checked {ago} · No change{}", since.unwrap_or_default()))
        }
    }
}

/// "Dec 13, 9:30 AM", on this computer's clock.
fn short_local_time(at_ms: i64) -> Option<String> {
    let at = aiden_schedule::tz::to_local_datetime(&aiden_schedule::tz::system_timezone(), at_ms.div_euclid(1_000))?;
    let (hour, half) = (at.hour() % 12, if at.hour() < 12 { "AM" } else { "PM" });
    let hour = if hour == 0 { 12 } else { hour };
    let month = at.month().to_string();
    Some(format!("{} {}, {hour}:{:02} {half}", month.get(..3)?, at.day(), at.minute()))
}

impl BotEventRoutineView {
    /// The line under what starts it, for a watch.
    pub fn watch_line(&self, bot_name: &str, now_ms: i64) -> Option<BotWatchStatusLine> {
        let BotEventRoutineTrigger::Watch { source, agent_proposed, .. } = &self.trigger else { return None };
        let watch = self.watch.clone().unwrap_or_default();
        let unapproved = *agent_proposed
            && matches!(source, BotWatchSource::Url { url } if is_private_watch_address(url))
            && watch.last_result.as_deref() != Some("error")
            && (self.enabled || watch.failures < FAILURES_BEFORE_PAUSE);
        Some(if unapproved {
            BotWatchStatusLine {
                text: "Needs your approval to check a local or private address. Edit to approve.".to_owned(),
                tone: WatchLineTone::Error,
            }
        } else {
            bot_watch_status_line(&watch, self.enabled, bot_name, now_ms)
        })
    }
}

/// Editor kind for creating/editing an event routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventRoutineKind {
    FileChange,
    Webhook,
    Watch,
}

/// Draft form state for adding or editing an event routine.
#[derive(Debug, Clone)]
pub struct EventRoutineDraft {
    pub editing_id: Option<String>,
    pub original_trigger: Option<BotEventRoutineTrigger>,
    pub kind: EventRoutineKind,
    pub name: String,
    pub prompt: String,
    pub folder: String,
    pub watch_is_script: bool,
    pub watch_url: String,
    pub watch_script: String,
    pub every_minutes: u32,
    pub approve_owner_url: bool,
}

impl Default for EventRoutineDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            original_trigger: None,
            kind: EventRoutineKind::FileChange,
            name: String::new(),
            prompt: String::new(),
            folder: String::new(),
            watch_is_script: false,
            watch_url: String::new(),
            watch_script: String::new(),
            every_minutes: 60,
            approve_owner_url: false,
        }
    }
}

impl EventRoutineDraft {
    pub fn from_existing(routine: &BotEventRoutineView) -> Self {
        let mut d = Self {
            editing_id: Some(routine.id.clone()),
            original_trigger: Some(routine.trigger.clone()),
            name: routine.name.clone(),
            prompt: routine.prompt.clone(),
            ..Default::default()
        };
        match &routine.trigger {
            BotEventRoutineTrigger::FileChange { folder, .. } => {
                d.kind = EventRoutineKind::FileChange;
                d.folder = folder.clone();
            }
            BotEventRoutineTrigger::Webhook => {
                d.kind = EventRoutineKind::Webhook;
            }
            BotEventRoutineTrigger::Watch { source, every_minutes, .. } => {
                d.kind = EventRoutineKind::Watch;
                d.every_minutes = *every_minutes;
                match source {
                    BotWatchSource::Url { url } => {
                        d.watch_is_script = false;
                        d.watch_url = url.clone();
                    }
                    BotWatchSource::Script { script } => {
                        d.watch_is_script = true;
                        d.watch_script = script.clone();
                    }
                }
            }
        }
        d
    }

    /// The saved address of a watch the Bot asked for: "Allow local or private network" is offered
    /// while it is unchanged.
    pub fn shows_private_approval_switch(&self) -> bool {
        !self.watch_is_script
            && matches!(
                &self.original_trigger,
                Some(BotEventRoutineTrigger::Watch { source: BotWatchSource::Url { url }, agent_proposed: true, .. })
                    if parse_bot_watch_url(&self.watch_url).as_deref() == Some(url.as_str())
            )
    }

    pub fn set_watch_url(&mut self, next: String) {
        if self.watch_url != next {
            self.watch_url = next;
            // Changing the URL resets the unchanged-URL opt-in!
            self.approve_owner_url = false;
        }
    }

    /// Why the address can't be saved, once the rest is there. `computer` is "Mac" or "computer".
    pub fn url_error(&self, computer: &str) -> Option<String> {
        let judged = self.kind == EventRoutineKind::Watch
            && !self.watch_is_script
            && ![&self.name, &self.prompt, &self.watch_url].iter().any(|typed| typed.trim().is_empty());
        (judged && parse_bot_watch_url(&self.watch_url).is_none())
            .then(|| format!("Use an https address, or http only for this {computer} (localhost)."))
    }

    pub fn can_submit(&self) -> bool {
        if self.name.trim().is_empty() || self.prompt.trim().is_empty() {
            return false;
        }
        match self.kind {
            EventRoutineKind::FileChange => !self.folder.trim().is_empty(),
            EventRoutineKind::Webhook => true,
            EventRoutineKind::Watch => {
                if self.watch_is_script {
                    !self.watch_script.trim().is_empty()
                } else {
                    parse_bot_watch_url(&self.watch_url).is_some()
                }
            }
        }
    }

    pub fn build_trigger(&self) -> BotEventRoutineTrigger {
        match self.kind {
            EventRoutineKind::FileChange => {
                BotEventRoutineTrigger::FileChange { folder: self.folder.trim().to_owned(), pattern: None }
            }
            EventRoutineKind::Webhook => BotEventRoutineTrigger::Webhook,
            EventRoutineKind::Watch => BotEventRoutineTrigger::Watch {
                source: if self.watch_is_script {
                    BotWatchSource::Script { script: self.watch_script.trim().to_owned() }
                } else {
                    BotWatchSource::Url { url: self.watch_url.trim().to_owned() }
                },
                every_minutes: self.every_minutes,
                agent_proposed: false,
            },
        }
    }
}

/// Actions emitted by `BotEventRoutines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotEventRoutineAction {
    OpenAdd,
    OpenEdit(String),
    Submit,
    ToggleEnabled { id: String, enabled: bool },
    RotateLink(String),
    ToggleApproveOwnerUrl(bool),
    Remove(String),
    CancelEditor,
}

/// Rune edit buffers for the event routine editor.
#[derive(Default)]
pub struct EventRoutineEditorEdits {
    pub name: TextEdit,
    pub prompt: TextEdit,
    pub folder: TextEdit,
    pub watch_url: TextEdit,
    pub watch_script: TextEdit,
}

impl EventRoutineEditorEdits {
    /// Loads an editor draft into the text buffers.
    pub fn sync(&mut self, draft: Option<&EventRoutineDraft>) {
        match draft {
            Some(draft) => {
                self.name = TextEdit::new(&draft.name);
                self.prompt = TextEdit::new(&draft.prompt);
                self.folder = TextEdit::new(&draft.folder);
                self.watch_url = TextEdit::new(&draft.watch_url);
                self.watch_script = TextEdit::new(&draft.watch_script);
            }
            None => *self = Self::default(),
        }
    }
}

/// One edit made in the event routine editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventRoutineEditorChange {
    Name(String),
    Prompt(String),
    Folder(String),
    WatchUrl(String),
    WatchScript(String),
    EveryMinutes(u32),
    Kind(EventRoutineKind),
    WatchIsScript(bool),
}
