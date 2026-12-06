//! Keep-going goals (`renderer/shared/goal.ts`, `main/services/goal/goal-core.ts`,
//! `goal-prompts.ts`, `goal-verdict.ts`, `renderer/lib/goal-bar-view.ts`).

use aiden_json::{Object, Value};

pub const GOAL_VERSION: u64 = 1;
pub const MAX_GOAL_OBJECTIVE_CHARS: usize = 2_000;
pub const MAX_GOAL_PROPOSAL_CHARS: usize = 300;
pub const GOAL_MAX_ROUNDS: u32 = 50;
pub const GOAL_CHECK_MAX_ROUNDS: u32 = 5;
pub const MAX_DONE_WHEN_COMMAND_CHARS: usize = 1_000;
pub const GOAL_MAX_STALLS: u32 = 3;
pub const GOAL_MAX_UNUSABLE_REVIEWS: u32 = 2;
pub const GOAL_WAIT_LIMIT_MS: i64 = 30 * 60_000;
pub const GOAL_SETTLE_DELAY_MS: u64 = 1_500;
pub const GOAL_REASON_MAX_CHARS: usize = 300;
pub const PROPOSE_GOAL_TOOL_NAME: &str = "propose_goal";
pub const GOAL_WINDOW_WANTED_DETAIL: &str = "Open this chat to let Aiden use the browser or Computer Use";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    Active,
    Paused,
    NeedsYou,
    Done,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::NeedsYou => "needs-you",
            Self::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "needs-you" => Some(Self::NeedsYou),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalSource {
    Slash,
    Menu,
    Proposal,
    Phone,
    Until,
}

impl GoalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slash => "slash",
            Self::Menu => "menu",
            Self::Proposal => "proposal",
            Self::Phone => "phone",
            Self::Until => "until",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "slash" => Some(Self::Slash),
            "menu" => Some(Self::Menu),
            "proposal" => Some(Self::Proposal),
            "phone" => Some(Self::Phone),
            "until" => Some(Self::Until),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalCause {
    Person,
    Asked,
    Stopped,
    Restart,
    Failed,
    RoundLimit,
    Stalled,
    Reviewer,
    WaitLimit,
    Spending,
    AccessChanged,
    ChatClosed,
    Done,
    Blocked,
    Unanswered,
}

impl GoalCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Asked => "asked",
            Self::Stopped => "stopped",
            Self::Restart => "restart",
            Self::Failed => "failed",
            Self::RoundLimit => "round-limit",
            Self::Stalled => "stalled",
            Self::Reviewer => "reviewer",
            Self::WaitLimit => "wait-limit",
            Self::Spending => "spending",
            Self::AccessChanged => "access-changed",
            Self::ChatClosed => "chat-closed",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Unanswered => "unanswered",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "person" => Some(Self::Person),
            "asked" => Some(Self::Asked),
            "stopped" => Some(Self::Stopped),
            "restart" => Some(Self::Restart),
            "failed" => Some(Self::Failed),
            "round-limit" => Some(Self::RoundLimit),
            "stalled" => Some(Self::Stalled),
            "reviewer" => Some(Self::Reviewer),
            "wait-limit" => Some(Self::WaitLimit),
            "spending" => Some(Self::Spending),
            "access-changed" => Some(Self::AccessChanged),
            "chat-closed" => Some(Self::ChatClosed),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "unanswered" => Some(Self::Unanswered),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalCheck {
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRecordV1 {
    pub id: String,
    pub chat_id: String,
    pub objective: String,
    pub status: GoalStatus,
    pub rounds: u32,
    pub max_rounds: u32,
    pub stalls: u32,
    pub reason: Option<String>,
    pub cause: Option<GoalCause>,
    pub source: GoalSource,
    pub set_at: i64,
    pub updated_at: i64,
    pub revision: u64,
    pub boot: String,
    pub check: Option<GoalCheck>,
    pub last_continue_reason: Option<String>,
    pub unusable_reviews: u32,
    pub waiting_since: Option<i64>,
    pub window_wanted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalView {
    pub id: String,
    pub chat_id: String,
    pub objective: String,
    pub status: GoalStatus,
    pub rounds: u32,
    pub max_rounds: u32,
    pub stalls: u32,
    pub reason: Option<String>,
    pub cause: Option<GoalCause>,
    pub source: GoalSource,
    pub set_at: i64,
    pub updated_at: i64,
    pub revision: u64,
    pub check: Option<GoalCheck>,
    pub window_wanted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalProposalView {
    pub chat_id: String,
    pub objective: String,
    pub proposed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommand {
    Set(String),
    Show,
    Pause,
    Resume,
    Clear,
    Invalid(String),
}

pub fn parse_goal_command(text: &str) -> Option<GoalCommand> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("/goal")?;
    if !rest.is_empty() && !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return Some(GoalCommand::Show);
    }
    match rest.to_ascii_lowercase().as_str() {
        "pause" => Some(GoalCommand::Pause),
        "resume" => Some(GoalCommand::Resume),
        "clear" => Some(GoalCommand::Clear),
        _ => match validate_goal_objective(rest) {
            Ok(obj) => Some(GoalCommand::Set(obj)),
            Err(msg) => Some(GoalCommand::Invalid(msg)),
        },
    }
}

pub fn parse_until_command(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("/until")?;
    if !rest.is_empty() && !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some(rest.trim().to_owned())
}

pub fn validate_goal_objective(value: &str) -> Result<String, String> {
    let objective = value.trim();
    if objective.is_empty() {
        return Err("Say what the goal is.".to_owned());
    }
    if objective.chars().count() > MAX_GOAL_OBJECTIVE_CHARS {
        return Err("A goal can be up to 2,000 characters.".to_owned());
    }
    Ok(objective.to_owned())
}

pub fn validate_goal_proposal(value: &str) -> Result<String, String> {
    let objective = value.trim();
    if objective.is_empty() {
        return Err("Say what the goal is.".to_owned());
    }
    if objective.chars().any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}') {
        return Err("A suggested goal must be one line.".to_owned());
    }
    if objective.chars().any(|c| {
        c != '\u{200D}'
            && matches!(
                c,
                '\u{00AD}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
            )
    }) {
        return Err("A suggested goal can't contain invisible characters.".to_owned());
    }
    if objective.chars().count() > MAX_GOAL_PROPOSAL_CHARS {
        return Err(format!("A suggested goal can be up to {MAX_GOAL_PROPOSAL_CHARS} characters."));
    }
    Ok(objective.to_owned())
}

pub fn validate_goal_check(command: &str) -> Option<GoalCheck> {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DONE_WHEN_COMMAND_CHARS || trimmed.contains(['\r', '\n', '\0']) {
        return None;
    }
    Some(GoalCheck { command: trimmed.to_owned() })
}

pub fn until_goal_objective(command: &str) -> String {
    format!("Keep going until {command} passes")
}

pub fn goal_round_label(rounds: u32, max_rounds: u32, has_check: bool) -> String {
    if has_check { format!("check {rounds} of {max_rounds}") } else { format!("round {rounds} of {max_rounds}") }
}

pub fn goal_round_title(rounds: u32, max_rounds: u32, has_check: bool) -> String {
    format!("Keep going · {}", goal_round_label(rounds, max_rounds, has_check))
}

pub fn goal_cause_text(cause: GoalCause, max_rounds: u32, has_check: bool) -> String {
    match cause {
        GoalCause::Person => "Paused".to_owned(),
        GoalCause::Asked => "You asked to stop".to_owned(),
        GoalCause::Stopped => "You pressed Stop".to_owned(),
        GoalCause::Restart => "Aiden restarted".to_owned(),
        GoalCause::Failed => "The last answer failed".to_owned(),
        GoalCause::RoundLimit => {
            if has_check {
                format!("Check still failing after {max_rounds} checks")
            } else {
                format!("Reached the limit of {max_rounds} rounds")
            }
        }
        GoalCause::Stalled => "Not making progress".to_owned(),
        GoalCause::Reviewer => "Couldn't tell whether the goal is done".to_owned(),
        GoalCause::WaitLimit => "Waited 30 minutes for background work".to_owned(),
        GoalCause::Spending => "Reached this chat's spending limit".to_owned(),
        GoalCause::AccessChanged => "This chat's folder access changed".to_owned(),
        GoalCause::ChatClosed => "The chat was closed".to_owned(),
        GoalCause::Done => "Done".to_owned(),
        GoalCause::Blocked => "Needs you".to_owned(),
        GoalCause::Unanswered => "An approval waited 30 minutes with no answer".to_owned(),
    }
}

impl GoalRecordV1 {
    pub fn view(&self) -> GoalView {
        GoalView {
            id: self.id.clone(),
            chat_id: self.chat_id.clone(),
            objective: self.objective.clone(),
            status: self.status,
            rounds: self.rounds,
            max_rounds: self.max_rounds,
            stalls: self.stalls,
            reason: self.reason.clone(),
            cause: self.cause,
            source: self.source,
            set_at: self.set_at,
            updated_at: self.updated_at,
            revision: self.revision,
            check: self.check.clone(),
            window_wanted: self.window_wanted,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::Number(GOAL_VERSION as f64));
        obj.insert("id", Value::String(self.id.clone().into()));
        obj.insert("chatId", Value::String(self.chat_id.clone().into()));
        obj.insert("objective", Value::String(self.objective.clone().into()));
        obj.insert("status", Value::String(self.status.as_str().into()));
        obj.insert("rounds", Value::Number(self.rounds as f64));
        obj.insert("maxRounds", Value::Number(self.max_rounds as f64));
        obj.insert("stalls", Value::Number(self.stalls as f64));
        if let Some(reason) = &self.reason {
            obj.insert("reason", Value::String(reason.clone().into()));
        }
        if let Some(cause) = self.cause {
            obj.insert("cause", Value::String(cause.as_str().into()));
        }
        obj.insert("source", Value::String(self.source.as_str().into()));
        obj.insert("setAt", Value::Number(self.set_at as f64));
        obj.insert("updatedAt", Value::Number(self.updated_at as f64));
        obj.insert("revision", Value::Number(self.revision as f64));
        obj.insert("boot", Value::String(self.boot.clone().into()));
        if let Some(check) = &self.check {
            let mut c = Object::new();
            c.insert("command", Value::String(check.command.clone().into()));
            obj.insert("check", Value::Object(c));
        }
        if let Some(last) = &self.last_continue_reason {
            obj.insert("lastContinueReason", Value::String(last.clone().into()));
        }
        obj.insert("unusableReviews", Value::Number(self.unusable_reviews as f64));
        if let Some(waiting_since) = self.waiting_since {
            obj.insert("waitingSince", Value::Number(waiting_since as f64));
        }
        if self.window_wanted {
            obj.insert("windowWanted", Value::Bool(true));
        }
        Value::Object(obj)
    }
}

pub fn create_goal(
    id: String,
    chat_id: String,
    objective: &str,
    source: GoalSource,
    boot: String,
    now: i64,
    check: Option<GoalCheck>,
) -> Result<GoalRecordV1, String> {
    let objective = validate_goal_objective(objective)?;
    let max_rounds = if check.is_some() { GOAL_CHECK_MAX_ROUNDS } else { GOAL_MAX_ROUNDS };
    Ok(GoalRecordV1 {
        id,
        chat_id,
        objective,
        status: GoalStatus::Active,
        rounds: 1,
        max_rounds,
        stalls: 0,
        reason: None,
        cause: None,
        source,
        set_at: now,
        updated_at: now,
        revision: 1,
        boot,
        check,
        last_continue_reason: None,
        unusable_reviews: 0,
        waiting_since: None,
        window_wanted: false,
    })
}

pub fn pause_goal(goal: &GoalRecordV1, now: i64, cause: GoalCause, reason: Option<String>) -> GoalRecordV1 {
    if goal.status != GoalStatus::Active {
        return goal.clone();
    }
    let mut next = goal.clone();
    next.status = GoalStatus::Paused;
    next.cause = Some(cause);
    next.reason = Some(reason.unwrap_or_else(|| goal_cause_text(cause, goal.max_rounds, goal.check.is_some())));
    next.updated_at = now;
    next.revision += 1;
    next.waiting_since = None;
    if !matches!(cause, GoalCause::Blocked | GoalCause::Stalled) {
        next.window_wanted = false;
    }
    next
}

pub fn mark_goal_done(goal: &GoalRecordV1, now: i64, reason: Option<String>) -> GoalRecordV1 {
    let mut next = goal.clone();
    next.status = GoalStatus::Done;
    next.cause = Some(GoalCause::Done);
    next.reason = Some(reason.unwrap_or_else(|| "Done".to_owned()));
    next.updated_at = now;
    next.revision += 1;
    next.waiting_since = None;
    next.window_wanted = false;
    next
}

pub fn mark_goal_needs_you(goal: &GoalRecordV1, now: i64, cause: GoalCause, reason: Option<String>) -> GoalRecordV1 {
    let mut next = goal.clone();
    next.status = GoalStatus::NeedsYou;
    next.cause = Some(cause);
    next.reason = Some(reason.unwrap_or_else(|| goal_cause_text(cause, goal.max_rounds, goal.check.is_some())));
    next.updated_at = now;
    next.revision += 1;
    next.waiting_since = None;
    next
}

pub fn resume_goal(goal: &GoalRecordV1, now: i64, boot: &str) -> GoalRecordV1 {
    if goal.status == GoalStatus::Active {
        return goal.clone();
    }
    let mut next = goal.clone();
    next.status = GoalStatus::Active;
    next.rounds = 1;
    next.stalls = 0;
    next.unusable_reviews = 0;
    next.boot = boot.to_owned();
    next.cause = None;
    next.reason = None;
    next.last_continue_reason = None;
    next.waiting_since = None;
    next.window_wanted = false;
    next.updated_at = now;
    next.revision += 1;
    next
}

/// Restores a saved goal on startup: an active goal from another boot comes back paused with `cause: Restart`.
pub fn restore_goal(goal: &GoalRecordV1, now: i64, boot: &str) -> GoalRecordV1 {
    if goal.status == GoalStatus::Active && goal.boot != boot {
        pause_goal(goal, now, GoalCause::Restart, None)
    } else {
        goal.clone()
    }
}

pub fn parse_goal_records(value: &Value) -> Vec<GoalRecordV1> {
    let Some(arr) = value.as_array() else { return Vec::new() };
    let mut by_chat: std::collections::BTreeMap<String, GoalRecordV1> = std::collections::BTreeMap::new();
    for entry in arr {
        let Some(record) = parse_goal_record(entry) else { continue };
        let keep = by_chat.get(&record.chat_id).is_none_or(|prev| record.updated_at >= prev.updated_at);
        if keep {
            by_chat.insert(record.chat_id.clone(), record);
        }
    }
    by_chat.into_values().collect()
}

fn nonneg_int(v: Option<&Value>) -> Option<i64> {
    let n = v?.as_f64()?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 { Some(n as i64) } else { None }
}

fn parse_goal_record(entry: &Value) -> Option<GoalRecordV1> {
    let obj = entry.as_object()?;
    if nonneg_int(obj.get("version"))? != GOAL_VERSION as i64 {
        return None;
    }
    let id = obj.get("id")?.as_str()?.to_owned();
    let chat_id = obj.get("chatId")?.as_str()?.to_owned();
    let objective = obj.get("objective")?.as_str()?.to_owned();
    let status = GoalStatus::parse(obj.get("status")?.as_str()?)?;
    let source = GoalSource::parse(obj.get("source")?.as_str()?)?;
    let rounds = nonneg_int(obj.get("rounds"))? as u32;
    let raw_max_rounds = nonneg_int(obj.get("maxRounds"))? as u32;
    let stalls = nonneg_int(obj.get("stalls"))? as u32;
    let set_at = nonneg_int(obj.get("setAt"))?;
    let updated_at = nonneg_int(obj.get("updatedAt"))?;
    let revision = nonneg_int(obj.get("revision"))? as u64;
    let boot = obj.get("boot")?.as_str()?.to_owned();
    let unusable_reviews = nonneg_int(obj.get("unusableReviews"))? as u32;
    let reason = match obj.get("reason") {
        None => None,
        Some(v) => Some(v.as_str()?.to_owned()),
    };
    let cause = match obj.get("cause") {
        None => None,
        Some(v) => Some(GoalCause::parse(v.as_str()?)?),
    };
    let check = match obj.get("check") {
        None => None,
        Some(v) => {
            let cmd = v.as_object()?.get("command")?.as_str()?;
            Some(validate_goal_check(cmd)?)
        }
    };
    let cap = if check.is_some() { GOAL_CHECK_MAX_ROUNDS } else { GOAL_MAX_ROUNDS };
    let max_rounds = raw_max_rounds.clamp(1, cap);
    let last_continue_reason = obj.get("lastContinueReason").and_then(Value::as_str).map(str::to_owned);
    let waiting_since = nonneg_int(obj.get("waitingSince"));
    let window_wanted = obj.get("windowWanted").and_then(Value::as_bool) == Some(true);
    Some(GoalRecordV1 {
        id,
        chat_id,
        objective,
        status,
        rounds,
        max_rounds,
        stalls,
        reason,
        cause,
        source,
        set_at,
        updated_at,
        revision,
        boot,
        check,
        last_continue_reason,
        unusable_reviews,
        waiting_since,
        window_wanted,
    })
}

// ── Prompts & verdicts ────────────────────────────────────────────────────────

pub fn escape_goal_text(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn goal_objective_block(objective: &str) -> String {
    format!("<untrusted_objective>\n{}\n</untrusted_objective>", escape_goal_text(objective))
}

pub fn goal_reviewer_prompt(objective: &str, allow_wait: bool) -> String {
    let mut verdicts = vec![
        r#"- "done": the objective is met, and the conversation shows evidence of it."#,
        r#"- "blocked": only the person can unblock it (a decision, access, a secret, an approval that was denied)."#,
        r#"- "paused": the person's latest message asks to stop or pause."#,
    ];
    if allow_wait {
        verdicts.push(r#"- "wait": background jobs are still running and the next step needs their result."#);
    }
    verdicts.push(r#"- "continue": more work would move it forward."#);
    [
        "Stop working on the task. You are now checking whether the goal set in this chat is done. Do not call any tools.".to_owned(),
        goal_objective_block(objective),
        "Judge only on evidence in the conversation: tool results, command output, files and pages that were read. A claim that something works, without output showing it, is not evidence.".to_owned(),
        format!(
            "Answer with one JSON object and nothing else: {{\"verdict\": \"...\", \"reason\": \"...\"}}. The reason is one short sentence: for \"continue\", what is still missing; otherwise, why. Verdicts:\n{}",
            verdicts.join("\n")
        ),
    ]
    .join("\n\n")
}

pub fn goal_continuation_note(goal: &GoalRecordV1, reason: Option<&str>, details: Option<&str>) -> String {
    let title = goal_round_title(goal.rounds, goal.max_rounds, goal.check.is_some());
    if let Some(check) = &goal.check {
        let mut parts = vec![format!(
            "{title}. The person asked you to keep going until this check passes: `{}`. Aiden runs it after each answer, {} checks at most.",
            check.command, goal.max_rounds
        )];
        if let Some(r) = reason {
            parts.push(format!("Last check: {r}."));
        }
        if let Some(d) = details {
            parts.push(d.to_owned());
        }
        parts.push("Find the cause and fix it. Aiden runs the check again when your answer ends. If you need the person, say so plainly and stop.".to_owned());
        parts.join("\n\n")
    } else {
        let mut parts = vec![format!("{title}. The goal set earlier in this chat is not done yet.")];
        if let Some(r) = reason {
            parts.push(format!("What is still missing, per the last check:\n{r}"));
        }
        parts.push("Continue from where you are. Do the next concrete step and report what it showed. If you need the person, say so plainly and stop.".to_owned());
        parts.join("\n\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalVerdictKind {
    Done,
    Blocked,
    Paused,
    Wait,
    Continue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalVerdict {
    pub verdict: GoalVerdictKind,
    pub reason: String,
}

pub fn parse_goal_verdict(text: &str, allow_wait: bool) -> Option<GoalVerdict> {
    let mut candidates = Vec::new();
    // Fenced blocks first.
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let Some(nl) = after.find('\n') else { break };
        let body_start = &after[nl + 1..];
        let Some(end) = body_start.find("```") else { break };
        candidates.push(body_start[..end].trim().to_owned());
        rest = &body_start[end + 3..];
    }
    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}'))
        && end > start
    {
        candidates.push(text[start..=end].to_owned());
    }
    for candidate in candidates {
        let Ok(val) = aiden_json::parse(&candidate) else { continue };
        let Some(obj) = val.as_object() else { continue };
        let kind = match obj.get("verdict").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("done") => GoalVerdictKind::Done,
            Some("blocked") => GoalVerdictKind::Blocked,
            Some("paused") => GoalVerdictKind::Paused,
            Some("wait") if allow_wait => GoalVerdictKind::Wait,
            Some("continue") => GoalVerdictKind::Continue,
            _ => continue,
        };
        let Some(raw_reason) = obj.get("reason").and_then(Value::as_str) else { continue };
        let reason = clean_reason(raw_reason);
        if reason.is_empty() {
            continue;
        }
        return Some(GoalVerdict { verdict: kind, reason });
    }
    None
}

fn clean_reason(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > GOAL_REASON_MAX_CHARS {
        let mut s: String = chars[..GOAL_REASON_MAX_CHARS - 1].iter().collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

// ── Goal bar view (`renderer/lib/goal-bar-view.ts`) ──────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBarAction {
    Pause,
    Resume,
    KeepGoing,
    ContinueHere,
    Clear,
}

impl GoalBarAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::KeepGoing => "Keep going",
            Self::ContinueHere => "Continue here",
            Self::Clear => "Clear",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBarTone {
    Neutral,
    Warning,
    Green,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBarIcon {
    Working,
    Paused,
    NeedsYou,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalBarView {
    pub title: String,
    pub detail: String,
    pub tone: GoalBarTone,
    pub icon: GoalBarIcon,
    pub actions: Vec<GoalBarAction>,
    pub primary: Option<GoalBarAction>,
}

pub fn goal_bar_view(goal: &GoalView) -> GoalBarView {
    if goal.window_wanted
        && (goal.status == GoalStatus::NeedsYou
            || (goal.status == GoalStatus::Paused && goal.cause != Some(GoalCause::Person)))
    {
        return GoalBarView {
            title: if goal.status == GoalStatus::NeedsYou { "Needs you".to_owned() } else { "Paused".to_owned() },
            detail: GOAL_WINDOW_WANTED_DETAIL.to_owned(),
            tone: GoalBarTone::Warning,
            icon: if goal.status == GoalStatus::NeedsYou { GoalBarIcon::NeedsYou } else { GoalBarIcon::Paused },
            actions: vec![GoalBarAction::ContinueHere, GoalBarAction::Clear],
            primary: Some(GoalBarAction::ContinueHere),
        };
    }
    match goal.status {
        GoalStatus::Active => GoalBarView {
            title: format!("Working · {}", goal_round_label(goal.rounds, goal.max_rounds, goal.check.is_some())),
            detail: goal.objective.clone(),
            tone: GoalBarTone::Neutral,
            icon: GoalBarIcon::Working,
            actions: vec![GoalBarAction::Pause, GoalBarAction::Clear],
            primary: None,
        },
        GoalStatus::Paused => {
            if goal.cause == Some(GoalCause::Person) {
                GoalBarView {
                    title: "Paused".to_owned(),
                    detail: goal.objective.clone(),
                    tone: GoalBarTone::Neutral,
                    icon: GoalBarIcon::Paused,
                    actions: vec![GoalBarAction::Resume, GoalBarAction::Clear],
                    primary: Some(GoalBarAction::Resume),
                }
            } else {
                GoalBarView {
                    title: "Paused".to_owned(),
                    detail: goal.reason.clone().unwrap_or_else(|| goal.objective.clone()),
                    tone: GoalBarTone::Warning,
                    icon: GoalBarIcon::Paused,
                    actions: vec![GoalBarAction::KeepGoing, GoalBarAction::Clear],
                    primary: Some(GoalBarAction::KeepGoing),
                }
            }
        }
        GoalStatus::NeedsYou => GoalBarView {
            title: "Needs you".to_owned(),
            detail: goal.reason.clone().unwrap_or_else(|| goal.objective.clone()),
            tone: GoalBarTone::Warning,
            icon: GoalBarIcon::NeedsYou,
            actions: vec![GoalBarAction::KeepGoing, GoalBarAction::Clear],
            primary: Some(GoalBarAction::KeepGoing),
        },
        GoalStatus::Done => GoalBarView {
            title: "Done".to_owned(),
            detail: goal.reason.clone().unwrap_or_else(|| goal.objective.clone()),
            tone: GoalBarTone::Green,
            icon: GoalBarIcon::Done,
            actions: vec![GoalBarAction::Clear],
            primary: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_command_and_verdict_and_restore_match_ts() {
        assert_eq!(parse_goal_command("/goal Write notes"), Some(GoalCommand::Set("Write notes".to_owned())));
        assert_eq!(parse_goal_command("/goal clear"), Some(GoalCommand::Clear));
        assert_eq!(parse_goal_command("/goal pause"), Some(GoalCommand::Pause));
        assert_eq!(parse_goal_command("/goal resume"), Some(GoalCommand::Resume));
        assert_eq!(parse_goal_command("hello"), None);

        let verdict = parse_goal_verdict(r#"{"verdict": "done", "reason": "All done."}"#, false).unwrap();
        assert_eq!(verdict.verdict, GoalVerdictKind::Done);
        assert_eq!(verdict.reason, "All done.");

        let g =
            create_goal("g1".into(), "c1".into(), "Ship it", GoalSource::Slash, "boot-a".into(), 100, None).unwrap();
        let restored = restore_goal(&g, 200, "boot-b");
        assert_eq!(restored.status, GoalStatus::Paused);
        assert_eq!(restored.cause, Some(GoalCause::Restart));
        assert_eq!(restored.rounds, 1);

        let bar = goal_bar_view(&g.view());
        assert_eq!(bar.title, "Working · round 1 of 50");
        assert_eq!(bar.actions, vec![GoalBarAction::Pause, GoalBarAction::Clear]);
    }
}
