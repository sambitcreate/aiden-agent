//! What a working Bot's status line says (spec 2026-10-14 §5): one phase at a time, with the
//! same ids, words and marks on the Mac and on phones (`renderer/shared/bot-activity.ts`).

use aiden_json::{Object, Value};

use super::util::trim_end_js;

/// The longest connection label a status line shows.
pub const BOT_APP_LABEL_CHARS: usize = 40;
/// Elapsed time shows only after 20 seconds.
pub const BOT_ELAPSED_AFTER_MS: f64 = 20_000.0;
/// "Still going" copy threshold.
pub const BOT_STILL_GOING_AFTER_MS: f64 = 120_000.0;
/// "Taking longer than usual" threshold.
pub const BOT_TAKING_LONGER_AFTER_MS: f64 = 10.0 * 60_000.0;
/// Screen readers hear a phase change at most this often.
pub const BOT_ANNOUNCE_GAP_MS: f64 = 2_000.0;

/// `BOT_ACTIVITY_PHASES`.
pub const BOT_ACTIVITY_PHASES: [&str; 19] = [
    "preparing",
    "thinking",
    "reading",
    "photo",
    "searching",
    "command",
    "editing",
    "app",
    "helper",
    "computer",
    "remembering",
    "routine",
    "working",
    "writing",
    "waiting",
    "tidying",
    "stopping",
    "resuming",
    "reconnecting",
];

/// `BotActivityPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotActivityPhase {
    /// `"preparing"`.
    Preparing,
    /// `"thinking"`.
    Thinking,
    /// `"reading"`.
    Reading,
    /// `"photo"`.
    Photo,
    /// `"searching"`.
    Searching,
    /// `"command"`.
    Command,
    /// `"editing"`.
    Editing,
    /// `"app"`.
    App,
    /// `"helper"`.
    Helper,
    /// `"computer"`.
    Computer,
    /// `"remembering"`.
    Remembering,
    /// `"routine"`.
    Routine,
    /// `"working"`.
    Working,
    /// `"writing"`.
    Writing,
    /// `"waiting"`.
    Waiting,
    /// `"tidying"`.
    Tidying,
    /// `"stopping"`.
    Stopping,
    /// `"resuming"`.
    Resuming,
    /// `"reconnecting"`.
    Reconnecting,
}

impl BotActivityPhase {
    /// The phase id.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Thinking => "thinking",
            Self::Reading => "reading",
            Self::Photo => "photo",
            Self::Searching => "searching",
            Self::Command => "command",
            Self::Editing => "editing",
            Self::App => "app",
            Self::Helper => "helper",
            Self::Computer => "computer",
            Self::Remembering => "remembering",
            Self::Routine => "routine",
            Self::Working => "working",
            Self::Writing => "writing",
            Self::Waiting => "waiting",
            Self::Tidying => "tidying",
            Self::Stopping => "stopping",
            Self::Resuming => "resuming",
            Self::Reconnecting => "reconnecting",
        }
    }

    /// Parse a phase id.
    pub fn parse(value: &str) -> Option<Self> {
        let phase = match value {
            "preparing" => Self::Preparing,
            "thinking" => Self::Thinking,
            "reading" => Self::Reading,
            "photo" => Self::Photo,
            "searching" => Self::Searching,
            "command" => Self::Command,
            "editing" => Self::Editing,
            "app" => Self::App,
            "helper" => Self::Helper,
            "computer" => Self::Computer,
            "remembering" => Self::Remembering,
            "routine" => Self::Routine,
            "working" => Self::Working,
            "writing" => Self::Writing,
            "waiting" => Self::Waiting,
            "tidying" => Self::Tidying,
            "stopping" => Self::Stopping,
            "resuming" => Self::Resuming,
            "reconnecting" => Self::Reconnecting,
            _ => return None,
        };
        Some(phase)
    }

    /// The default word for the phase.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Preparing => "Getting ready",
            Self::Thinking => "Thinking",
            Self::Reading => "Reading",
            Self::Photo => "Looking at your photo",
            Self::Searching => "Searching the web",
            Self::Command => "Running a command",
            Self::Editing => "Editing files",
            Self::App => "Using an app",
            Self::Helper => "Asking a helper",
            Self::Computer => "Using your Mac",
            Self::Remembering => "Remembering",
            Self::Routine => "Setting up a routine",
            Self::Working => "Working",
            Self::Writing => "Writing",
            Self::Waiting => "Waiting for you",
            Self::Tidying => "Tidying up its notes",
            Self::Stopping => "Stopping",
            Self::Resuming => "Picking up where it left off",
            Self::Reconnecting => "Reconnecting to your computer",
        }
    }

    /// The animation mark.
    pub const fn mark(self) -> &'static str {
        match self {
            Self::Preparing | Self::Tidying | Self::Stopping | Self::Resuming | Self::Reconnecting => "bounce",
            Self::Thinking | Self::Routine => "tri-step",
            Self::Reading | Self::Photo | Self::Searching => "scan-grid",
            Self::Command | Self::Editing | Self::App | Self::Helper | Self::Computer | Self::Working => "quad-shuffle",
            Self::Remembering | Self::Writing => "compose",
            Self::Waiting => "glance",
        }
    }
}

/// `BotToolPhase`: the phases an active tool maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotToolPhase {
    /// `"reading"`.
    Reading,
    /// `"photo"`.
    Photo,
    /// `"searching"`.
    Searching,
    /// `"command"`.
    Command,
    /// `"editing"`.
    Editing,
    /// `"app"`.
    App,
    /// `"helper"`.
    Helper,
    /// `"computer"`.
    Computer,
    /// `"remembering"`.
    Remembering,
    /// `"routine"`.
    Routine,
    /// `"working"`.
    Working,
    /// `"waiting"`.
    Waiting,
}

impl BotToolPhase {
    /// The phase id.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reading => "reading",
            Self::Photo => "photo",
            Self::Searching => "searching",
            Self::Command => "command",
            Self::Editing => "editing",
            Self::App => "app",
            Self::Helper => "helper",
            Self::Computer => "computer",
            Self::Remembering => "remembering",
            Self::Routine => "routine",
            Self::Working => "working",
            Self::Waiting => "waiting",
        }
    }

    /// The matching activity phase.
    pub const fn activity_phase(self) -> BotActivityPhase {
        match self {
            Self::Reading => BotActivityPhase::Reading,
            Self::Photo => BotActivityPhase::Photo,
            Self::Searching => BotActivityPhase::Searching,
            Self::Command => BotActivityPhase::Command,
            Self::Editing => BotActivityPhase::Editing,
            Self::App => BotActivityPhase::App,
            Self::Helper => BotActivityPhase::Helper,
            Self::Computer => BotActivityPhase::Computer,
            Self::Remembering => BotActivityPhase::Remembering,
            Self::Routine => BotActivityPhase::Routine,
            Self::Working => BotActivityPhase::Working,
            Self::Waiting => BotActivityPhase::Waiting,
        }
    }
}

/// `BotChatActivityWording`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotChatActivityWording {
    /// `"follows"`.
    Follows,
    /// `"thinking"`.
    Thinking,
}

impl BotChatActivityWording {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Follows => "follows",
            Self::Thinking => "thinking",
        }
    }

    /// Parse a TS string value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "follows" => Some(Self::Follows),
            "thinking" => Some(Self::Thinking),
            _ => None,
        }
    }
}

fn is_browser_tool(tool_name: &str) -> bool {
    let Some(rest) = tool_name.strip_prefix("browser_") else { return false };
    !rest.is_empty() && rest.split('_').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase()))
}

fn mcp_agent_prefix(tool_name: &str) -> Option<&str> {
    let (prefix, tool) = tool_name.split_once("__")?;
    if prefix.is_empty() || tool.is_empty() {
        return None;
    }
    if !tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let valid_prefix = prefix
        .split('_')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    valid_prefix.then_some(prefix)
}

fn mcp_prefix_collision(prefix: &str) -> &str {
    if prefix.len() > 7
        && let Some((rest, suffix)) = prefix.split_at_checked(prefix.len() - 7)
        && suffix.starts_with('_')
        && suffix[1..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return rest;
    }
    prefix
}

/// `botToolApp`: the app label of a tool: the Bot's own computer or browser, or a connection app.
pub fn bot_tool_app(tool_name: &str) -> Option<String> {
    let key = if is_browser_tool(tool_name) { "browser" } else { tool_name };
    match key {
        "computer" => return Some("its computer".to_owned()),
        "browser" => return Some("its browser".to_owned()),
        _ => {}
    }
    let prefix = mcp_agent_prefix(tool_name)?;
    let without_collision = mcp_prefix_collision(prefix);
    let base = if without_collision.is_empty() { prefix } else { without_collision };
    let without_digit_lead = if let Some(rest) = base.strip_prefix("mcp_")
        && rest.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
    {
        rest
    } else {
        base
    };
    let mut label = without_digit_lead
        .split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        return None;
    }
    let count = label.chars().count();
    if count > BOT_APP_LABEL_CHARS {
        let cut: String = label.chars().take(BOT_APP_LABEL_CHARS).collect();
        label = trim_end_js(&cut).to_owned();
    }
    Some(label)
}

/// `botToolPhase`: the phase an active tool puts its Bot in (§5.1).
pub fn bot_tool_phase(tool_name: &str, app: Option<&str>) -> BotToolPhase {
    let key = if is_browser_tool(tool_name) { "browser" } else { tool_name };
    match key {
        "read_file" | "list_dir" | "glob" | "grep" => BotToolPhase::Reading,
        "edit_file" | "write_file" => BotToolPhase::Editing,
        "run_command" | "computer_shell" => BotToolPhase::Command,
        "web_search" => BotToolPhase::Searching,
        "computer_use" | "form_fill" => BotToolPhase::Computer,
        "computer" | "browser" => BotToolPhase::App,
        "inspect_image" => BotToolPhase::Photo,
        "subagent" | "message_bot" => BotToolPhase::Helper,
        "bot_memory" => BotToolPhase::Remembering,
        "routines" | "routine_notes" => BotToolPhase::Routine,
        "ask_user_question" | "hand_off" | "request_access" | "sign_in" => BotToolPhase::Waiting,
        _ => {
            if app.is_some_and(|app| !app.is_empty()) {
                BotToolPhase::App
            } else {
                BotToolPhase::Working
            }
        }
    }
}

/// `botPhaseWord`: the status line's word for a phase; `app` fills "Using {app}".
pub fn bot_phase_word(phase: BotActivityPhase, app: Option<&str>) -> String {
    if phase == BotActivityPhase::App
        && let Some(app) = app.filter(|app| !app.is_empty())
    {
        return format!("Using {app}");
    }
    phase.word().to_owned()
}

/// `BotActivityDisplay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotActivityDisplay {
    /// Resolved phase.
    pub phase: BotActivityPhase,
    /// Display word.
    pub word: String,
    /// Animation mark.
    pub mark: &'static str,
}

impl BotActivityDisplay {
    /// The TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("phase", Value::from(self.phase.as_str()));
        out.insert("word", Value::from(self.word.as_str()));
        out.insert("mark", Value::from(self.mark));
        Value::Object(out)
    }
}

/// `botActivityDisplay`: what the line shows for a phase id from any client; unknown ids read
/// as `working`.
pub fn bot_activity_display(phase: &str, wording: BotChatActivityWording, app: Option<&str>) -> BotActivityDisplay {
    let known = BotActivityPhase::parse(phase).unwrap_or(BotActivityPhase::Working);
    let keeps_its_word =
        matches!(known, BotActivityPhase::Waiting | BotActivityPhase::Stopping | BotActivityPhase::Reconnecting);
    let shown =
        if wording == BotChatActivityWording::Thinking && !keeps_its_word { BotActivityPhase::Thinking } else { known };
    BotActivityDisplay { phase: shown, word: bot_phase_word(shown, app), mark: shown.mark() }
}

fn step_one(kind: BotToolPhase, name: &str) -> String {
    match kind {
        BotToolPhase::Reading => "Read 1 file".to_owned(),
        BotToolPhase::Editing => "Edited 1 file".to_owned(),
        BotToolPhase::Command => "Ran a command".to_owned(),
        BotToolPhase::Searching => "Searched the web".to_owned(),
        BotToolPhase::Photo => "Looked at your photo".to_owned(),
        BotToolPhase::Computer => "Used your Mac".to_owned(),
        BotToolPhase::Helper => "Asked a helper".to_owned(),
        BotToolPhase::Remembering => "Updated its memory".to_owned(),
        BotToolPhase::Routine => "Set up a routine".to_owned(),
        BotToolPhase::App => format!("Used {name}"),
        BotToolPhase::Waiting => "Asked you a question".to_owned(),
        BotToolPhase::Working => "Used a tool".to_owned(),
    }
}

fn step_many(kind: BotToolPhase, count: usize, name: &str) -> String {
    match kind {
        BotToolPhase::Reading => format!("Read {count} files"),
        BotToolPhase::Editing => format!("Edited {count} files"),
        BotToolPhase::Command => format!("Ran {count} commands"),
        BotToolPhase::Searching => format!("Searched the web {count} times"),
        BotToolPhase::Photo => format!("Looked at {count} photos"),
        BotToolPhase::Computer => format!("Used your Mac {count} times"),
        BotToolPhase::Helper => format!("Asked {count} helpers"),
        BotToolPhase::Remembering => "Updated its memory".to_owned(),
        BotToolPhase::Routine => format!("Worked on {count} routines"),
        BotToolPhase::App => format!("Used {name} {count} times"),
        BotToolPhase::Waiting => format!("Asked you {count} questions"),
        BotToolPhase::Working => format!("Used {count} tools"),
    }
}

/// `botStepPhrase`: a finished step, past tense ("Read 1 file", "Read 6 files", "Used Notion").
pub fn bot_step_phrase(kind: BotToolPhase, count: usize, app: Option<&str>) -> String {
    let name = app.unwrap_or("an app");
    if count <= 1 { step_one(kind, name) } else { step_many(kind, count, name) }
}

/// `botToolStepLabel`: one finished call, past tense.
pub fn bot_tool_step_label(tool_name: &str, kind: BotToolPhase, app: Option<&str>) -> String {
    if tool_name == "message_bot" {
        return match app {
            Some(name) => format!("Messaged {name}"),
            None => "Messaged a Bot".to_owned(),
        };
    }
    match tool_name {
        "codemode" => "Ran a script".to_owned(),
        "hand_off" => "Handed you a step".to_owned(),
        "request_access" => "Asked you for access".to_owned(),
        "sign_in" => "Asked you to sign in".to_owned(),
        _ => bot_step_phrase(kind, 1, app),
    }
}

/// `botStepInfinitive`: the bare verb phrase for "Couldn’t …" and "Blocked: …".
pub fn bot_step_infinitive(kind: BotToolPhase, app: Option<&str>) -> String {
    let name = app.unwrap_or("an app");
    match kind {
        BotToolPhase::Reading => "read a file".to_owned(),
        BotToolPhase::Editing => "edit a file".to_owned(),
        BotToolPhase::Command => "run a command".to_owned(),
        BotToolPhase::Searching => "search the web".to_owned(),
        BotToolPhase::Photo => "look at your photo".to_owned(),
        BotToolPhase::Computer => "use your Mac".to_owned(),
        BotToolPhase::Helper => "ask a helper".to_owned(),
        BotToolPhase::Remembering => "update its memory".to_owned(),
        BotToolPhase::Routine => "set up a routine".to_owned(),
        BotToolPhase::App => format!("use {name}"),
        BotToolPhase::Waiting => "ask you a question".to_owned(),
        BotToolPhase::Working => "use a tool".to_owned(),
    }
}

/// `botDurationLabel`: "18s", "1m 12s", "2m", "1h 2m". Never less than one second.
pub fn bot_duration_label(ms: f64) -> String {
    let seconds = (ms / 1_000.0).floor().max(1.0) as i64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    let rest = seconds % 60;
    if minutes < 60 {
        return if rest == 0 { format!("{minutes}m") } else { format!("{minutes}m {rest}s") };
    }
    let hours = minutes / 60;
    let remainder = minutes % 60;
    if remainder == 0 { format!("{hours}h") } else { format!("{hours}h {remainder}m") }
}

/// `botElapsedLabel`: the status line's elapsed time, once a turn has run for 20 seconds.
pub fn bot_elapsed_label(started_at: f64, now: f64) -> Option<String> {
    let elapsed = now - started_at;
    (elapsed.is_finite() && elapsed >= BOT_ELAPSED_AFTER_MS).then(|| bot_duration_label(elapsed))
}

/// `BotAnnouncement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAnnouncement {
    /// Text to announce.
    pub text: String,
    /// When it was shown.
    pub at: i64,
}

/// `{ shown, retryInMs? }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAnnouncementResult {
    /// What is shown now.
    pub shown: BotAnnouncement,
    /// When to try again, if the newest text had to wait.
    pub retry_in_ms: Option<i64>,
}

/// `nextBotAnnouncement`: a change inside the gap keeps the current text and says when to try
/// again; the newest text wins once the gap has passed.
pub fn next_bot_announcement(
    current: Option<&BotAnnouncement>,
    text: &str,
    now: i64,
    gap_ms: i64,
) -> BotAnnouncementResult {
    if let Some(current) = current
        && current.text == text
    {
        return BotAnnouncementResult { shown: current.clone(), retry_in_ms: None };
    }
    let Some(current) = current else {
        return BotAnnouncementResult { shown: BotAnnouncement { text: text.to_owned(), at: now }, retry_in_ms: None };
    };
    if now - current.at >= gap_ms {
        return BotAnnouncementResult { shown: BotAnnouncement { text: text.to_owned(), at: now }, retry_in_ms: None };
    }
    BotAnnouncementResult { shown: current.clone(), retry_in_ms: Some(gap_ms - (now - current.at)) }
}

/// `nextBotAnnouncement` with the default 2-second gap.
pub fn next_bot_announcement_default(current: Option<&BotAnnouncement>, text: &str, now: i64) -> BotAnnouncementResult {
    next_bot_announcement(current, text, now, 2_000)
}

/// A tool slot the status line can follow.
pub trait BotToolSlot {
    /// The slot's status (`"pending"`, `"running"`, `"done"`, …).
    fn status(&self) -> &str;
}

/// `pickActiveToolSlot`: when tools run in parallel, the most recently started one wins; with
/// none running, the first pending one.
pub fn pick_active_tool_slot<T: BotToolSlot>(slots: Option<&[T]>) -> Option<&T> {
    let slots = slots?;
    if let Some(slot) = slots.iter().rev().find(|slot| slot.status() == "running") {
        return Some(slot);
    }
    slots.iter().find(|slot| slot.status() == "pending")
}
