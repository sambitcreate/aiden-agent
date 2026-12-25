//! A "Needs you" issue the host raised for this Bot (`renderer/components/bots/bot-issue-card.tsx`,
//! `renderer/shared/bot-issues.ts`): what happened, why it matters in one line, and up to two
//! actions. It waits in the chat's Needs-you slot above the composer while open.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{El, Icon, Tx, col, text};

use aiden_ui::components::notice_card::{NoticeCard, NoticeTone, notice_card};

/// `BOT_DISMISSED_UNKNOWN_COST_HINT`: shown in chat when an unknown-cost issue's interrupted turn was dismissed.
pub const BOT_DISMISSED_UNKNOWN_COST_HINT: &str = "The interrupted run was dismissed before its provider charge could be confirmed. Send a new message when you’re ready to review and confirm it.";

/// `BotIssueKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotIssueKind {
    PreflightFailed,
    RoutineFailed,
    RoutinePaused,
    RunStalled,
    AccessNeeded,
}

impl BotIssueKind {
    /// The kind a saved issue names.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "preflight_failed" => Self::PreflightFailed,
            "routine_failed" => Self::RoutineFailed,
            "routine_paused" => Self::RoutinePaused,
            "run_stalled" => Self::RunStalled,
            "access_needed" => Self::AccessNeeded,
            _ => return None,
        })
    }
}

/// The settings sections an issue can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotIssueSettingsSection {
    Model,
    Access,
    Connections,
    Providers,
}

impl BotIssueSettingsSection {
    /// The section a saved action names.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        [Self::Model, Self::Access, Self::Connections, Self::Providers].into_iter().find(|s| s.as_str() == id)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Access => "access",
            Self::Connections => "connections",
            Self::Providers => "providers",
        }
    }
}

/// `BotIssueAction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotIssueAction {
    OpenSettings(BotIssueSettingsSection),
    ResumeRoutine { routine_id: String },
    StopRun,
    KeepWaiting,
    OpenChat,
    AllowFolder,
    DismissAccess,
}

impl BotIssueAction {
    /// The action a saved issue offers, from its `kind`, `section` and `routineId`.
    #[must_use]
    pub fn from_parts(kind: &str, section: &str, routine_id: &str) -> Option<Self> {
        Some(match kind {
            "open_settings" => Self::OpenSettings(BotIssueSettingsSection::from_id(section)?),
            "resume_routine" => Self::ResumeRoutine { routine_id: routine_id.to_owned() },
            "stop_run" => Self::StopRun,
            "keep_waiting" => Self::KeepWaiting,
            "open_chat" => Self::OpenChat,
            "allow_folder" => Self::AllowFolder,
            "dismiss_access" => Self::DismissAccess,
            _ => return None,
        })
    }
}

/// The parts of a `BotIssue` its card shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotIssue {
    pub kind: BotIssueKind,
    pub dedupe_key: String,
    pub title: String,
    pub body: String,
    pub actions: Vec<BotIssueAction>,
}

/// `botIssueActionLabel`: the button's words.
pub const fn bot_issue_action_label(action: &BotIssueAction) -> &'static str {
    match action {
        BotIssueAction::OpenSettings(section) => match section {
            BotIssueSettingsSection::Model => "Choose a model",
            BotIssueSettingsSection::Access => "Review access",
            BotIssueSettingsSection::Connections => "Open connections",
            BotIssueSettingsSection::Providers => "Open Providers",
        },
        BotIssueAction::ResumeRoutine { .. } => "Resume routine",
        BotIssueAction::StopRun => "Stop run",
        BotIssueAction::KeepWaiting => "Keep waiting",
        BotIssueAction::OpenChat => "Open chat",
        BotIssueAction::AllowFolder => "Allow this folder",
        BotIssueAction::DismissAccess => "Not now",
    }
}

/// `actionKey`: the stable key of one offered action.
pub fn bot_issue_action_key(action: &BotIssueAction) -> String {
    match action {
        BotIssueAction::ResumeRoutine { routine_id } => format!("resume:{routine_id}"),
        BotIssueAction::OpenSettings(section) => format!("settings:{}", section.as_str()),
        BotIssueAction::StopRun => "stop_run".to_owned(),
        BotIssueAction::KeepWaiting => "keep_waiting".to_owned(),
        BotIssueAction::OpenChat => "open_chat".to_owned(),
        BotIssueAction::AllowFolder => "allow_folder".to_owned(),
        BotIssueAction::DismissAccess => "dismiss_access".to_owned(),
    }
}

fn kind_look(kind: BotIssueKind) -> (&'static Icon, NoticeTone) {
    match kind {
        BotIssueKind::PreflightFailed => (&lucide::CIRCLE_ALERT, NoticeTone::Warning),
        BotIssueKind::RoutineFailed => (&lucide::CIRCLE_ALERT, NoticeTone::Red),
        BotIssueKind::RoutinePaused => (&lucide::PAUSE, NoticeTone::Neutral),
        BotIssueKind::RunStalled => (&lucide::CLOCK, NoticeTone::Warning),
        BotIssueKind::AccessNeeded => (&lucide::CIRCLE_ALERT, NoticeTone::Warning),
    }
}

/// The busy key while a run started again from the card is on its way.
pub const RESUME_RUN_KEY: &str = "resume_run";

/// What the person chose on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotIssueAnswer {
    /// One of the issue's own actions (`onAct`).
    Act(BotIssueAction),
    /// Start the interrupted run again (`onResumeRun`).
    ResumeRun,
}

/// `BotIssueCard`'s props.
pub struct BotIssueCard<'a> {
    pub key: &'a str,
    pub issue: &'a BotIssue,
    /// The action key in flight: every button waits, and this one says so.
    pub busy: Option<&'a str>,
    /// Shown inside the Bot's own chat, where "Open chat" would do nothing.
    pub in_chat: bool,
    /// The Bot's run is interrupted, so the card can offer Resume in place of "Open chat".
    pub can_resume_run: bool,
}

/// The `BotIssueCard` view: the shared notice card with its kind icon and actions.
pub fn bot_issue_card<S: 'static>(
    card: &BotIssueCard<'_>,
    on_answer: impl Fn(&mut S, BotIssueAnswer) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let BotIssueCard { key: card_key, issue, busy, in_chat, can_resume_run } = *card;
    let opens_chat = issue.actions.contains(&BotIssueAction::OpenChat);
    let visible: Vec<&BotIssueAction> =
        issue.actions.iter().filter(|action| !in_chat || **action != BotIssueAction::OpenChat).collect();
    let about_cost = issue.dedupe_key.starts_with("execution-cost:");
    let about_run = about_cost || issue.dedupe_key.starts_with("execution:");
    let show_resume = in_chat && opens_chat && about_run && can_resume_run;
    let show_dismissed_hint = in_chat && opens_chat && about_cost && !can_resume_run;

    let button = |action_key: &str, label: &str, variant, answer: BotIssueAnswer| {
        let on_answer = on_answer.clone();
        Button::<S>::new(
            format!("{card_key}-action-{action_key}"),
            if busy == Some(action_key) { "Working…" } else { label },
        )
        .variant(variant)
        .size(Size::Small)
        .disabled(busy.is_some())
        .on_press(move |s: &mut S, _tx: &mut Tx| on_answer(s, answer.clone()))
        .build(p, t)
    };
    let last = visible.len().saturating_sub(1);
    let mut actions: Vec<El> = visible
        .iter()
        .enumerate()
        .map(|(index, action)| {
            let variant = if !show_resume && index == last { Variant::Accent } else { Variant::Transparent };
            let answer = BotIssueAnswer::Act((*action).clone());
            button(&bot_issue_action_key(action), bot_issue_action_label(action), variant, answer)
        })
        .collect();
    if show_resume {
        actions.push(button(RESUME_RUN_KEY, "Resume", Variant::Accent, BotIssueAnswer::ResumeRun));
    }

    let (glyph, tone) = kind_look(issue.kind);
    let mut notice =
        NoticeCard::new(card_key, issue.title.clone(), issue.title.clone()).icon(glyph, tone).actions(actions);
    if !issue.body.is_empty() || show_dismissed_hint {
        let line = |words: &str| text(words.to_owned()).font(t.small).color(p.text2).wrap();
        let mut body = col().gap(4.0);
        if !issue.body.is_empty() {
            body = body.child(line(&issue.body));
        }
        if show_dismissed_hint {
            body = body.child(line(BOT_DISMISSED_UNKNOWN_COST_HINT));
        }
        notice = notice.body(body);
    }
    notice_card(notice, p, t)
}
