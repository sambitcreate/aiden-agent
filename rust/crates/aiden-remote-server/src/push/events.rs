//! What happened on this computer, as alerts and Live Activity updates
//! (`main/services/push/push-events.ts`). Pure: nothing here sends.

use aiden_bots::routine_notifications::{BOT_ROUTINE_FAILED_PREVIEW, redact_remote_text};
use aiden_json::{Object, Value};
use aiden_remote_crypto::{PushPreview, PushUserInfo};
use aiden_remote_host::host_runs::{
    HostRunOrigin, HostRunPendingPrompt, HostRunState, HostRunSummary, phone_may_allow,
};
use aiden_remote_proto::push::PushPreferences;
use aiden_remote_proto::time::parse_rfc3339;

use super::contract::{LiveActivityContentState, LiveActivityUpdate, PushAlertKind};

const FIXED_TITLE: &str = "Aiden";
const NEEDS_APPROVAL: &str = "Needs your approval";
const HAS_QUESTION: &str = "Has a question for you";
const BOT_NEEDS_YOU: &str = "A Bot needs you";
const TASK_FINISHED: &str = "Scheduled task finished";

/// The preference that turns a kind of alert on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushPreference {
    /// `needsAnswer`.
    NeedsAnswer,
    /// `responseReady`.
    ResponseReady,
    /// `runFailed`.
    RunFailed,
    /// `botNeedsMe`.
    BotNeedsMe,
    /// `scheduledTasks`.
    ScheduledTasks,
}

impl PushPreference {
    /// Whether `chosen` has it on.
    pub const fn is_on(self, chosen: &PushPreferences) -> bool {
        match self {
            Self::NeedsAnswer => chosen.needs_answer,
            Self::ResponseReady => chosen.response_ready,
            Self::RunFailed => chosen.run_failed,
            Self::BotNeedsMe => chosen.bot_needs_me,
            Self::ScheduledTasks => chosen.scheduled_tasks,
        }
    }
}

/// `PushEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushEvent {
    /// Kind.
    pub kind: PushAlertKind,
    /// Sent once per key.
    pub dedupe_key: String,
    /// Groups alerts on the phone.
    pub thread: String,
    /// What a phone that shows message text reads.
    pub preview: PushPreview,
    /// What every other phone reads: fixed words.
    pub redacted_preview: PushPreview,
    /// Grants a phone needs to hear about it.
    pub required_grants: Vec<String>,
    /// The preference it obeys.
    pub preference: PushPreference,
    /// Breaks through Focus.
    pub time_sensitive: bool,
    /// iOS notification category.
    pub category: Option<&'static str>,
}

/// `encodeSafeDeepLinkId(value)`: `[A-Za-z0-9._:-]` stays as it is, `:` in Bot ids included, so the
/// phones' link parsers accept it.
pub fn encode_safe_deep_link_id(value: &str) -> String {
    let safe = (1..=160).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if safe { value.to_owned() } else { aiden_shared::redaction::encode_uri_component(value) }
}

/// `safeText(text, maxChars)`: no paths or credentials, one line, cut by code point.
fn safe_text(text: &str, max_chars: usize) -> Option<String> {
    let redacted = redact_remote_text(text, max_chars * 2);
    let is_space = |c: char| c.is_whitespace() || c == '\u{feff}';
    let clean = redacted.split(is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        return (!clean.is_empty()).then_some(clean);
    }
    let cut: String = clean.chars().take(max_chars - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

fn title_or_fixed(name: &str) -> String {
    safe_text(name, 100).unwrap_or_else(|| FIXED_TITLE.to_owned())
}

fn user_info<const N: usize>(pairs: [(&str, &str); N]) -> PushUserInfo {
    PushUserInfo(pairs.into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect())
}

fn grants<const N: usize>(names: [&str; N]) -> Vec<String> {
    names.map(str::to_owned).to_vec()
}

/// `approvalPromptText(prompt)`: the summary, and whether the phone may allow it. Only an explicit
/// `canAllow` with details a phone can show counts.
fn approval_prompt(prompt: Option<&HostRunPendingPrompt>) -> (String, bool) {
    let text = |key: &str| prompt.and_then(|p| p.payload.get(key)).and_then(Value::as_str);
    let summary = text("summary")
        .or_else(|| text("title"))
        .map(str::to_owned)
        .or_else(|| text("toolName").map(|tool| format!("Allow {tool}?")));
    let can_allow = prompt.is_some_and(|p| {
        p.payload.get("canAllow").and_then(Value::as_bool) == Some(true) && phone_may_allow(&p.payload)
    });
    (summary.and_then(|text| safe_text(&text, 240)).unwrap_or_else(|| NEEDS_APPROVAL.to_owned()), can_allow)
}

/// `questionPromptInfo(prompt)`: the first question, and whether it is the only one.
fn question_prompt(prompt: Option<&HostRunPendingPrompt>) -> (String, bool) {
    let questions = prompt.and_then(|p| p.payload.get("questions")).and_then(Value::as_array);
    let first: Option<&Object> = questions.and_then(|list| list.first()).and_then(Value::as_object);
    let text = |key: &str| first.and_then(|question| question.get(key)).and_then(Value::as_str);
    let body = text("question").or_else(|| text("header")).and_then(|text| safe_text(text, 240));
    (body.unwrap_or_else(|| HAS_QUESTION.to_owned()), questions.is_some_and(|list| list.len() == 1))
}

/// `eventsForRunChange(summary, previous, lookup)`: one alert per new prompt and one for the end.
pub fn events_for_run_change(
    summary: &HostRunSummary,
    previous: Option<&HostRunSummary>,
    instance_id: &str,
    chat_title: &str,
    prompt: &dyn Fn(&str) -> Option<HostRunPendingPrompt>,
) -> Vec<PushEvent> {
    let title = title_or_fixed(chat_title);
    let chat_id = summary.chat_id.as_str();
    let deep_link = format!(
        "aiden-otg://chat?instance={}&chat={}",
        encode_safe_deep_link_id(instance_id),
        encode_safe_deep_link_id(chat_id)
    );
    // A run this computer started is one the phone only observes.
    let observed = summary.origin != HostRunOrigin::Remote;
    let required_grants = if observed { grants(["chat:read", "runs:observe"]) } else { grants(["chat:read"]) };
    let preview = |title: &str, body: &str, category: Option<&str>, user_info: Option<&PushUserInfo>| PushPreview {
        title: title.to_owned(),
        body: body.to_owned(),
        deep_link: deep_link.clone(),
        category: category.map(str::to_owned),
        user_info: user_info.cloned(),
    };
    let ask = |kind, key: &str, id: &str, body: &str, fixed: &str, category, mut info: PushUserInfo| {
        if observed {
            info.0.push(("runID".to_owned(), summary.run_id.clone()));
        }
        PushEvent {
            kind,
            dedupe_key: format!("{key}:{id}"),
            thread: chat_id.to_owned(),
            preview: preview(&title, body, Some(category), Some(&info)),
            redacted_preview: preview(FIXED_TITLE, fixed, Some(category), Some(&info)),
            required_grants: required_grants.clone(),
            preference: PushPreference::NeedsAnswer,
            time_sensitive: true,
            category: Some(category),
        }
    };
    let mut events = Vec::new();
    for id in &summary.pending_approval_ids {
        if previous.is_some_and(|run| run.pending_approval_ids.contains(id)) {
            continue;
        }
        let (body, can_allow) = approval_prompt(prompt(id).as_ref());
        let category = if can_allow { "aiden.run.approval" } else { "aiden.run.approval.deny" };
        let can_allow = if can_allow { "true" } else { "false" };
        let info = user_info([("chatID", chat_id), ("approvalID", id), ("canAllow", can_allow)]);
        events.push(ask(PushAlertKind::Approval, "approval", id, &body, NEEDS_APPROVAL, category, info));
    }
    for id in &summary.pending_question_ids {
        if previous.is_some_and(|run| run.pending_question_ids.contains(id)) {
            continue;
        }
        let (body, single) = question_prompt(prompt(id).as_ref());
        let category = if single { "aiden.run.question.reply" } else { "aiden.run.question" };
        let info = user_info([("chatID", chat_id), ("questionID", id)]);
        events.push(ask(PushAlertKind::Question, "question", id, &body, HAS_QUESTION, category, info));
    }
    let ended = match summary.state {
        state if previous.is_some_and(|run| run.state == state) => None,
        HostRunState::Done => Some((PushAlertKind::Completed, "Response complete", PushPreference::ResponseReady)),
        HostRunState::Failed => Some((PushAlertKind::Failed, "Response failed", PushPreference::RunFailed)),
        _ => None,
    };
    if let Some((kind, body, preference)) = ended {
        events.push(PushEvent {
            kind,
            dedupe_key: format!("terminal:{}", summary.run_id),
            thread: chat_id.to_owned(),
            preview: preview(&title, body, None, None),
            redacted_preview: preview(FIXED_TITLE, body, None, None),
            required_grants,
            preference,
            time_sensitive: false,
            category: None,
        });
    }
    events
}

/// The Bot an alert is about.
#[derive(Debug, Clone, Copy)]
pub struct AlertBot<'a> {
    /// Bot id.
    pub id: &'a str,
    /// Its name.
    pub name: &'a str,
    /// This computer.
    pub instance_id: &'a str,
}

impl AlertBot<'_> {
    fn preview(&self, title: String, body: &str, user_info: &PushUserInfo) -> PushPreview {
        let (bot, instance) = (encode_safe_deep_link_id(self.id), encode_safe_deep_link_id(self.instance_id));
        PushPreview {
            title,
            body: body.to_owned(),
            deep_link: format!("aiden-otg://bot/{bot}/chat?instance={instance}"),
            category: None,
            user_info: Some(user_info.clone()),
        }
    }

    fn event(&self, kind: PushAlertKind, key: String, (body, fixed): (&str, &str), info: &PushUserInfo) -> PushEvent {
        let routine = kind == PushAlertKind::ScheduledRun;
        PushEvent {
            kind,
            dedupe_key: key,
            thread: format!("bot:{}", self.id),
            preview: self.preview(title_or_fixed(self.name), body, info),
            redacted_preview: self.preview(FIXED_TITLE.to_owned(), fixed, info),
            required_grants: grants(["bot:read", "chat:read"]),
            preference: if routine { PushPreference::ScheduledTasks } else { PushPreference::BotNeedsMe },
            time_sensitive: !routine,
            category: None,
        }
    }
}

/// `eventForBotHandoff`: a Bot waits for the person. Its note stays on the computer.
pub fn event_for_bot_handoff(bot: AlertBot<'_>, wait_id: &str) -> PushEvent {
    let info = user_info([("botID", bot.id), ("waitID", wait_id)]);
    let key = format!("handoff:{wait_id}");
    let mut event = bot.event(PushAlertKind::BotHandoff, key, (BOT_NEEDS_YOU, BOT_NEEDS_YOU), &info);
    event.required_grants.push("bot:handoffs".to_owned());
    event
}

/// `eventForBotIssue`: something a Bot asks the person to fix. The caller leaves heads-ups out.
pub fn event_for_bot_issue(
    bot: AlertBot<'_>,
    id: &str,
    body: &str,
    reminder: bool,
    required_capability: Option<&str>,
) -> PushEvent {
    let info = user_info([("botID", bot.id), ("issueID", id)]);
    let key = if reminder { format!("issue-reminder:{id}") } else { format!("issue:{id}") };
    let body = safe_text(body, 240).unwrap_or_else(|| BOT_NEEDS_YOU.to_owned());
    let mut event = bot.event(PushAlertKind::BotNeedsYou, key, (&body, BOT_NEEDS_YOU), &info);
    event.required_grants.push("bot:issues".to_owned());
    if let Some(extra) = required_capability.filter(|extra| !event.required_grants.iter().any(|grant| grant == extra)) {
        event.required_grants.push(extra.to_owned());
    }
    event
}

/// `eventForBotRoutineDelivery`: a routine's result. A failure's own words stay on the computer.
pub fn event_for_bot_routine(bot: AlertBot<'_>, id: &str, routine_name: &str, body: &str, failed: bool) -> PushEvent {
    let info = user_info([("botID", bot.id)]);
    let body = if failed {
        BOT_ROUTINE_FAILED_PREVIEW.to_owned()
    } else {
        safe_text(body, 240).or_else(|| safe_text(routine_name, 120)).unwrap_or_else(|| TASK_FINISHED.to_owned())
    };
    bot.event(PushAlertKind::ScheduledRun, format!("bot-routine:{id}"), (&body, TASK_FINISHED), &info)
}

fn epoch_seconds(iso: &str, fallback_ms: i64) -> i64 {
    parse_rfc3339(iso, "").unwrap_or(fallback_ms).div_euclid(1_000)
}

/// `liveActivityPushFor(summary, previous, now)`: only a wait, the return from one, and the end.
pub fn live_activity_update(
    summary: &HostRunSummary,
    previous: Option<&HostRunSummary>,
    now_ms: i64,
) -> Option<LiveActivityUpdate> {
    let now = now_ms.div_euclid(1_000);
    let before = previous.map(|run| run.state);
    let same = before == Some(summary.state);
    let is_final = summary.state.is_terminal();
    let content_state = LiveActivityContentState {
        status: summary.state.as_str(),
        started_at: epoch_seconds(&summary.started_at, now_ms),
        updated_at: epoch_seconds(&summary.updated_at, now_ms),
        is_final,
    };
    if is_final {
        let done = summary.state == HostRunState::Done;
        return (!same).then_some(LiveActivityUpdate {
            end: true,
            content_state,
            stale_date: None,
            dismissal_date: Some(now + if done { 300 } else { 30 }),
            alert_kind: match summary.state {
                HostRunState::Done => Some(PushAlertKind::Completed),
                HostRunState::Failed => Some(PushAlertKind::Failed),
                _ => None,
            },
        });
    }
    let changed = match summary.state {
        HostRunState::NeedsApproval => {
            !same || summary.pending_approval_ids.first() != previous.and_then(|run| run.pending_approval_ids.first())
        }
        HostRunState::NeedsInput => {
            !same || summary.pending_question_ids.first() != previous.and_then(|run| run.pending_question_ids.first())
        }
        _ => matches!(before, Some(HostRunState::NeedsApproval | HostRunState::NeedsInput)),
    };
    changed.then_some(LiveActivityUpdate {
        end: false,
        content_state,
        stale_date: Some(now + 900),
        dismissal_date: None,
        alert_kind: None,
    })
}
