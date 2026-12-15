//! Bot activity phases, step phrases, duration formatting, and recap step helpers
//! (`renderer/shared/bot-activity.ts` + `renderer/main/bots/bot-activity-steps.ts`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The phases an active tool maps to (`BotToolPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotToolPhase {
    Reading,
    Photo,
    Searching,
    Command,
    Editing,
    App,
    Helper,
    Computer,
    Remembering,
    Routine,
    Working,
    Waiting,
}

/// Tool result status from a Bot transcript (`BotToolResultStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotToolResultStatus {
    Ok,
    Failed,
    Blocked,
    Stopped,
}

/// Status of a recap step (`BotRecapStepStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRecapStepStatus {
    Ok,
    Failed,
    Blocked,
    Stopped,
    Running,
}

impl From<BotToolResultStatus> for BotRecapStepStatus {
    fn from(status: BotToolResultStatus) -> Self {
        match status {
            BotToolResultStatus::Ok => Self::Ok,
            BotToolResultStatus::Failed => Self::Failed,
            BotToolResultStatus::Blocked => Self::Blocked,
            BotToolResultStatus::Stopped => Self::Stopped,
        }
    }
}

/// A tool call in a Bot transcript (`BotTranscriptToolCall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTranscriptToolCall {
    pub id: String,
    pub name: String,
    pub kind: BotToolPhase,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

/// One step in a Bot activity recap or activity log (`BotRecapStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecapStep {
    pub id: String,
    pub kind: BotToolPhase,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub status: BotRecapStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

/// Semantic tone for rendering a recap step line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStepTone {
    Normal,
    Warning,
    Error,
}

/// Formatted single line for a recap step (`botStepLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotStepLine {
    pub text: String,
    pub detail: Option<String>,
    pub tone: BotStepTone,
    pub active: bool,
}

/// Failure / refusal counts for a turn's steps (`botRecapIssues`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BotRecapIssues {
    pub failed: usize,
    pub blocked: usize,
}

/// A tool call as a step that has not reported back yet (`botStepFromCall`).
pub fn bot_step_from_call(call: &BotTranscriptToolCall) -> BotRecapStep {
    BotRecapStep {
        id: call.id.clone(),
        kind: call.kind,
        label: call.label.clone(),
        detail: call.detail.as_ref().filter(|s| !s.is_empty()).cloned(),
        app: call.app.as_ref().filter(|s| !s.is_empty()).cloned(),
        status: BotRecapStepStatus::Running,
        count: None,
    }
}

/// Settles any still-running steps at the end of a finished turn (`botSettleSteps`).
pub fn bot_settle_steps(steps: &[BotRecapStep], cut_short: bool) -> Vec<BotRecapStep> {
    let unfinished = if cut_short { BotRecapStepStatus::Stopped } else { BotRecapStepStatus::Failed };
    steps
        .iter()
        .map(|step| {
            let mut next = step.clone();
            if next.status == BotRecapStepStatus::Running {
                next.status = unfinished;
            }
            next
        })
        .collect()
}

/// Status-line word for a tool phase (`botPhaseWord`).
pub fn bot_phase_word(kind: BotToolPhase, app: Option<&str>) -> String {
    match kind {
        BotToolPhase::Reading => "Reading".to_owned(),
        BotToolPhase::Photo => "Looking at your photo".to_owned(),
        BotToolPhase::Searching => "Searching the web".to_owned(),
        BotToolPhase::Command => "Running a command".to_owned(),
        BotToolPhase::Editing => "Editing files".to_owned(),
        BotToolPhase::App => {
            if let Some(name) = app.filter(|s| !s.is_empty()) {
                format!("Using {name}")
            } else {
                "Using an app".to_owned()
            }
        }
        BotToolPhase::Helper => "Asking a helper".to_owned(),
        BotToolPhase::Computer => "Using your Mac".to_owned(),
        BotToolPhase::Remembering => "Remembering".to_owned(),
        BotToolPhase::Routine => "Setting up a routine".to_owned(),
        BotToolPhase::Working => "Working".to_owned(),
        BotToolPhase::Waiting => "Waiting for you".to_owned(),
    }
}

/// Past-tense finished step phrase (`botStepPhrase`).
pub fn bot_step_phrase(kind: BotToolPhase, count: usize, app: Option<&str>) -> String {
    let name = app.filter(|s| !s.is_empty()).unwrap_or("an app");
    if count <= 1 {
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
    } else {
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
}

/// Bare verb phrase for "Couldn’t …", "Blocked: …", and "Stopped: …" (`botStepInfinitive`).
pub fn bot_step_infinitive(kind: BotToolPhase, app: Option<&str>) -> String {
    let name = app.filter(|s| !s.is_empty()).unwrap_or("an app");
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

/// Duration label ("18s", "1m 12s", "2m", "1h 2m"; never less than 1s) (`botDurationLabel`).
pub fn bot_duration_label(ms: u64) -> String {
    let seconds = (ms / 1_000).max(1);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    let rest = seconds % 60;
    if minutes < 60 {
        return if rest > 0 { format!("{minutes}m {rest}s") } else { format!("{minutes}m") };
    }
    let hours = minutes / 60;
    let remainder = minutes % 60;
    if remainder > 0 { format!("{hours}h {remainder}m") } else { format!("{hours}h") }
}

/// Consecutive successful steps of the same kind (and app) become one row (`mergeBotSteps`).
pub fn merge_bot_steps(steps: &[BotRecapStep]) -> Vec<BotRecapStep> {
    let mut merged: Vec<BotRecapStep> = Vec::with_capacity(steps.len());
    for step in steps {
        if let Some(last) = merged.last_mut()
            && last.status == BotRecapStepStatus::Ok
            && step.status == BotRecapStepStatus::Ok
            && last.kind == step.kind
            && last.app == step.app
        {
            let count = last.count.unwrap_or(1) + 1;
            last.detail = None;
            last.count = Some(count);
            last.label = bot_step_phrase(step.kind, count, step.app.as_deref());
            continue;
        }
        merged.push(step.clone());
    }
    merged
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_lowercase().to_string() + chars.as_str(),
    }
}

fn bot_recap_sentence(steps: &[BotRecapStep]) -> String {
    let mut order: Vec<(BotToolPhase, Option<String>)> = Vec::new();
    let mut counts: BTreeMap<(BotToolPhase, Option<String>), usize> = BTreeMap::new();
    for step in steps {
        if step.status != BotRecapStepStatus::Ok || step.kind == BotToolPhase::Waiting {
            continue;
        }
        let key = (step.kind, step.app.clone());
        let entry = counts.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            0
        });
        *entry += 1;
    }
    order
        .into_iter()
        .map(|key| {
            let count = counts[&key];
            lower_first(&bot_step_phrase(key.0, count, key.1.as_deref()))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Summary header for a recap (`botRecapHeader`).
pub fn bot_recap_header(steps: &[BotRecapStep], duration_ms: u64, live: bool) -> String {
    let sentence = bot_recap_sentence(steps);
    let lead = if live { "Working".to_owned() } else { format!("Worked for {}", bot_duration_label(duration_ms)) };
    if sentence.is_empty() { lead } else { format!("{lead} · {sentence}") }
}

/// Failures and refusals counted apart (`botRecapIssues`).
pub fn bot_recap_issues(steps: &[BotRecapStep]) -> BotRecapIssues {
    let mut issues = BotRecapIssues::default();
    for step in steps {
        match step.status {
            BotRecapStepStatus::Failed => issues.failed += 1,
            BotRecapStepStatus::Blocked => issues.blocked += 1,
            _ => {}
        }
    }
    issues
}

/// Formatted single line for a recap step (`botStepLine`).
pub fn bot_step_line(step: &BotRecapStep) -> BotStepLine {
    let detail = step.detail.as_ref().filter(|s| !s.is_empty()).cloned();
    match step.status {
        BotRecapStepStatus::Running => BotStepLine {
            text: bot_phase_word(step.kind, step.app.as_deref()),
            detail,
            tone: BotStepTone::Normal,
            active: true,
        },
        BotRecapStepStatus::Failed => BotStepLine {
            text: format!("Couldn’t {}", bot_step_infinitive(step.kind, step.app.as_deref())),
            detail,
            tone: BotStepTone::Error,
            active: false,
        },
        BotRecapStepStatus::Blocked => BotStepLine {
            text: format!("Blocked: {}", bot_step_infinitive(step.kind, step.app.as_deref())),
            detail,
            tone: BotStepTone::Warning,
            active: false,
        },
        BotRecapStepStatus::Stopped => BotStepLine {
            text: format!("Stopped: {}", bot_step_infinitive(step.kind, step.app.as_deref())),
            detail,
            tone: BotStepTone::Normal,
            active: false,
        },
        BotRecapStepStatus::Ok => {
            BotStepLine { text: step.label.clone(), detail, tone: BotStepTone::Normal, active: false }
        }
    }
}
