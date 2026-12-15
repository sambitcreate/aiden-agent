//! Bot event-driven routines (file change, webhook link, URL/script watch)
//! (`renderer/main/bots/bot-event-routines.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};
use serde::{Deserialize, Serialize};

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
    Warning,
    Error,
}

/// Status line for a watch routine (`botWatchStatusLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotWatchStatusLine {
    pub text: String,
    pub tone: WatchLineTone,
}

/// Returns `true` if a URL targets localhost or a private network address.
pub fn is_local_or_private_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("http://").or_else(|| lower.strip_prefix("https://")).unwrap_or(&lower);
    let host = rest.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
    host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "[::1]"
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.ends_with(".local")
}

/// Validates a watch URL: remote hosts require `https://`; local/private hosts allow `http://`.
pub fn validate_watch_url(raw: &str) -> Result<(), &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an address to check.");
    }
    if trimmed.starts_with("https://") && trimmed.len() > "https://".len() {
        return Ok(());
    }
    if trimmed.starts_with("http://") && is_local_or_private_url(trimmed) {
        return Ok(());
    }
    if trimmed.starts_with("http://") {
        return Err("Use an https address for sites beyond this Mac.");
    }
    Err("Enter a valid https address.")
}

/// Formats the trigger summary line (`botEventRoutineLabel`).
pub fn bot_event_routine_label(trigger: &BotEventRoutineTrigger) -> String {
    match trigger {
        BotEventRoutineTrigger::FileChange { folder } => format!("When files change in {folder}"),
        BotEventRoutineTrigger::Webhook => "When its link is called".to_owned(),
        BotEventRoutineTrigger::Watch { source, every_minutes, .. } => {
            let cadence = match every_minutes {
                60 => "Every hour".to_owned(),
                m => format!("Every {m} min"),
            };
            match source {
                BotWatchSource::Url { url } => format!("{cadence}, when {url} changes"),
                BotWatchSource::Script { script } => format!("{cadence}, when the output of {script} changes"),
            }
        }
    }
}

/// Formats the watch status line (`botWatchStatusLine`).
pub fn bot_watch_status_line(watch: &BotWatchStatus, enabled: bool, bot_name: &str, now_ms: i64) -> BotWatchStatusLine {
    if !enabled && watch.failures >= 3 {
        let err = watch.last_error.as_deref().unwrap_or("The check failed.");
        return BotWatchStatusLine {
            text: format!("Turned off after {} failed checks in a row. {err} Turn it on to try again.", watch.failures),
            tone: WatchLineTone::Error,
        };
    }
    let Some(last_at) = watch.last_check_at else {
        return BotWatchStatusLine { text: "First check soon.".to_owned(), tone: WatchLineTone::Normal };
    };
    let mins = ((now_ms - last_at).max(0) / 60_000) as u64;
    let ago = match mins {
        0 => "just now".to_owned(),
        1 => "1 minute ago".to_owned(),
        m => format!("{m} minutes ago"),
    };
    match watch.last_result.as_deref() {
        Some("error") => {
            let err = watch.last_error.as_deref().unwrap_or("Check failed.");
            let count = if watch.failures > 1 { format!(" ({} in a row)", watch.failures) } else { String::new() };
            BotWatchStatusLine { text: format!("Checked {ago}{count}: {err}"), tone: WatchLineTone::Error }
        }
        Some("changed") => BotWatchStatusLine {
            text: format!("Checked {ago} · Changed, so {bot_name} took a look"),
            tone: WatchLineTone::Normal,
        },
        _ => {
            let since = watch.same_since.map(|_| " · No change since earlier").unwrap_or("");
            BotWatchStatusLine { text: format!("Checked {ago}{since}"), tone: WatchLineTone::Normal }
        }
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
            BotEventRoutineTrigger::FileChange { folder } => {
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

    /// Shows the "Allow local or private network" switch ONLY when editing an `agentProposed` URL watch
    /// whose URL has NOT been changed from the original URL.
    pub fn shows_private_approval_switch(&self) -> bool {
        if self.watch_is_script {
            return false;
        }
        matches!(
            &self.original_trigger,
            Some(BotEventRoutineTrigger::Watch {
                source: BotWatchSource::Url { url },
                agent_proposed: true,
                ..
            }) if url == self.watch_url.trim() && is_local_or_private_url(url)
        )
    }

    pub fn set_watch_url(&mut self, next: String) {
        if self.watch_url != next {
            self.watch_url = next;
            // Changing the URL resets the unchanged-URL opt-in!
            self.approve_owner_url = false;
        }
    }

    pub fn url_error(&self) -> Option<&'static str> {
        if self.kind != EventRoutineKind::Watch || self.watch_is_script || self.watch_url.trim().is_empty() {
            return None;
        }
        validate_watch_url(&self.watch_url).err()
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
                    validate_watch_url(&self.watch_url).is_ok()
                }
            }
        }
    }

    pub fn build_trigger(&self) -> BotEventRoutineTrigger {
        match self.kind {
            EventRoutineKind::FileChange => {
                BotEventRoutineTrigger::FileChange { folder: self.folder.trim().to_owned() }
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
}

/// Renders `BotEventRoutines` (`bot-event-routines.tsx`).
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_event_routines_view<S: 'static>(
    bot_name: &str,
    routines: &[BotEventRoutineView],
    draft: Option<&EventRoutineDraft>,
    shown_link: Option<Option<&str>>,
    now_ms: i64,
    on_action: crate::ActionCallback<S, BotEventRoutineAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let cb_add = on_action.clone();
    let mut root = col().key("bot-event-routines").gap(10.0).child(
        Button::new("er-open-add", "Add")
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| cb_add(s, BotEventRoutineAction::OpenAdd))
            .build(p, t),
    );

    if let Some(link_opt) = shown_link {
        match link_opt {
            Some(url) => {
                root = root.child(
                    row()
                        .key("er-webhook-link")
                        .gap(8.0)
                        .child(text(url.to_owned()).font(t.small).color(p.text))
                        .child(Button::<S>::new("er-copy-link", "Copy link").size(Size::Small).build(p, t)),
                );
            }
            None => {
                root = root.child(
                    text("Turn on remote access in Settings to get a link for this routine.")
                        .font(t.small)
                        .color(p.text2),
                );
            }
        }
    }

    for routine in routines {
        let mut r = col()
            .key(format!("er-row-{}", routine.id))
            .gap(4.0)
            .child(text(routine.name.clone()).font(t.strong).color(p.text))
            .child(text(bot_event_routine_label(&routine.trigger)).font(t.small).color(p.text2));

        if let BotEventRoutineTrigger::Watch { source: BotWatchSource::Url { url }, agent_proposed: true, .. } =
            &routine.trigger
            && is_local_or_private_url(url)
        {
            r = r.child(
                text("Needs your approval to check a local or private address. Edit to approve.")
                    .font(t.small)
                    .color(p.status(Tone::Warning).ink),
            );
        } else if let Some(watch) = &routine.watch {
            let line = bot_watch_status_line(watch, routine.enabled, bot_name, now_ms);
            let color = match line.tone {
                WatchLineTone::Error => p.status(Tone::Red).ink,
                WatchLineTone::Warning => p.status(Tone::Warning).ink,
                WatchLineTone::Normal => p.text2,
            };
            r = r.child(text(line.text).font(t.small).color(color));
        }

        let id_tog = routine.id.clone();
        let next_en = !routine.enabled;
        let cb_tog = on_action.clone();
        let id_ed = routine.id.clone();
        let cb_ed = on_action.clone();
        let mut actions = row()
            .gap(8.0)
            .child(switch(
                &format!("er-switch-{}", routine.id),
                &format!("{} on", routine.name),
                routine.enabled,
                move |s: &mut S| {
                    cb_tog(s, BotEventRoutineAction::ToggleEnabled { id: id_tog.clone(), enabled: next_en })
                },
                p,
            ))
            .child(
                Button::new(format!("er-edit-{}", routine.id), "Edit")
                    .aria_label(format!("Edit {}", routine.name))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_ed(s, BotEventRoutineAction::OpenEdit(id_ed.clone())))
                    .build(p, t),
            );
        if matches!(routine.trigger, BotEventRoutineTrigger::Webhook) {
            let id_rot = routine.id.clone();
            let cb_rot = on_action.clone();
            actions = actions.child(
                Button::new(format!("er-rotate-{}", routine.id), "New link")
                    .aria_label(format!("New link for {}", routine.name))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_rot(s, BotEventRoutineAction::RotateLink(id_rot.clone())))
                    .build(p, t),
            );
        }
        r = r.child(actions);
        root = root.child(r);
    }

    if let Some(d) = draft {
        let mut form = col().key("er-form").gap(6.0);
        if let Some(err) = d.url_error() {
            form = form.child(text(err.to_owned()).font(t.small).color(p.status(Tone::Red).ink));
        }
        if d.shows_private_approval_switch() {
            let next_val = !d.approve_owner_url;
            let cb_app = on_action.clone();
            form = form.child(switch(
                "er-approve-private-switch",
                "Allow local or private network",
                d.approve_owner_url,
                move |s: &mut S| cb_app(s, BotEventRoutineAction::ToggleApproveOwnerUrl(next_val)),
                p,
            ));
        }
        let cb_sub = on_action;
        let submit_label = if d.editing_id.is_some() { "Save" } else { "Add routine" };
        form = form.child(
            Button::new("er-submit", submit_label)
                .size(Size::Small)
                .variant(Variant::Accent)
                .disabled(!d.can_submit())
                .on_press(move |s: &mut S, _tx| cb_sub(s, BotEventRoutineAction::Submit))
                .build(p, t),
        );
        root = root.child(form);
    }

    root
}
