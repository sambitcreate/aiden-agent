//! A "Needs you" issue the host raised for this Bot (`renderer/components/bots/bot-issue-card.tsx`,
//! `renderer/shared/bot-issues.ts`): what happened, why it matters in one line, and up to two
//! actions. It waits in the chat's Needs-you slot above the composer while open.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{Cx, El, Icon, Tx, col, text};

use crate::Look;
use crate::shared_cards::{NoticeCard, NoticeTone, notice_card};

/// `BOT_DISMISSED_UNKNOWN_COST_HINT`: shown in chat when an unknown-cost issue's interrupted turn was dismissed.
pub const BOT_DISMISSED_UNKNOWN_COST_HINT: &str = "The interrupted run was dismissed before its provider charge could be confirmed. Send a new message when you’re ready to review and confirm it.";

/// `BOT_ISSUE_ENTRY_KIND`.
pub const BOT_ISSUE_ENTRY_KIND: &str = "aiden.bot-issue";
/// `BOT_ISSUE_STATUS_ENTRY_KIND`.
pub const BOT_ISSUE_STATUS_ENTRY_KIND: &str = "aiden.bot-issue-status";
/// `BOT_ISSUE_LIMITS.titleChars`.
pub const BOT_ISSUE_TITLE_CHARS: usize = 80;
/// `BOT_ISSUE_LIMITS.bodyChars`.
pub const BOT_ISSUE_BODY_CHARS: usize = 280;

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
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreflightFailed => "preflight_failed",
            Self::RoutineFailed => "routine_failed",
            Self::RoutinePaused => "routine_paused",
            Self::RunStalled => "run_stalled",
            Self::AccessNeeded => "access_needed",
        }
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

/// `BotIssue`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotIssue {
    pub id: String,
    pub bot_id: String,
    pub kind: BotIssueKind,
    pub dedupe_key: String,
    pub title: String,
    pub body: String,
    pub routine_id: Option<String>,
    pub actions: Vec<BotIssueAction>,
    pub created_at: i64,
}

impl BotIssue {
    /// A minimal issue with the given kind/title/body/actions.
    pub fn new(kind: BotIssueKind, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            bot_id: String::new(),
            kind,
            dedupe_key: String::new(),
            title: title.into(),
            body: body.into(),
            routine_id: None,
            actions: Vec::new(),
            created_at: 0,
        }
    }
}

/// `botIssueActionLabel`: the button's words.
pub fn bot_issue_action_label(action: &BotIssueAction) -> String {
    match action {
        BotIssueAction::OpenSettings(section) => match section {
            BotIssueSettingsSection::Model => "Choose a model",
            BotIssueSettingsSection::Access => "Review access",
            BotIssueSettingsSection::Connections => "Open connections",
            BotIssueSettingsSection::Providers => "Open Providers",
        }
        .to_owned(),
        BotIssueAction::ResumeRoutine { .. } => "Resume routine".to_owned(),
        BotIssueAction::StopRun => "Stop run".to_owned(),
        BotIssueAction::KeepWaiting => "Keep waiting".to_owned(),
        BotIssueAction::OpenChat => "Open chat".to_owned(),
        BotIssueAction::AllowFolder => "Allow this folder".to_owned(),
        BotIssueAction::DismissAccess => "Not now".to_owned(),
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

/// What `BotIssueCard` needs from its host.
pub trait BotIssueCardHost {
    fn issue(&self) -> &BotIssue;
    /// The action key in flight while an answer is on its way.
    fn issue_busy(&self) -> Option<&str> {
        None
    }
    fn set_issue_busy(&mut self, busy: Option<String>);
    /// Carries out one offered action. An error leaves the card answerable.
    fn issue_act(&mut self, action: &BotIssueAction) -> Result<(), String>;
    /// True when shown inside the Bot's own chat, where "Open chat" would be a no-op.
    fn issue_in_chat(&self) -> bool {
        false
    }
    /// Whether an interrupted run can be resumed directly from this in-chat card.
    fn issue_can_resume_run(&self) -> bool {
        false
    }
    /// Offered in place of "Open chat" for an interrupted run's review card inside chat.
    fn issue_resume_run(&mut self) -> Result<(), String> {
        Ok(())
    }
}

fn act<H: BotIssueCardHost + 'static>(h: &mut H, action: BotIssueAction) {
    if h.issue_busy().is_some() {
        return;
    }
    let key = bot_issue_action_key(&action);
    h.set_issue_busy(Some(key));
    // The answer shows at once; the live transcript confirms it moments later.
    let _ignored = h.issue_act(&action);
    h.set_issue_busy(None);
}

fn resume_run<H: BotIssueCardHost + 'static>(h: &mut H) {
    if h.issue_busy().is_some() || !h.issue_can_resume_run() {
        return;
    }
    h.set_issue_busy(Some("resume_run".to_owned()));
    let _ignored = h.issue_resume_run();
    h.set_issue_busy(None);
}

/// The `BotIssueCard` view: the shared notice card with its kind icon and actions.
pub fn bot_issue_card_with<H: BotIssueCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let issue = h.issue();
    let busy = h.issue_busy();
    let in_chat = h.issue_in_chat();
    let can_resume = h.issue_can_resume_run();
    let has_open_chat = issue.actions.iter().any(|action| matches!(action, BotIssueAction::OpenChat));
    let visible_actions: Vec<&BotIssueAction> = if in_chat {
        issue.actions.iter().filter(|action| !matches!(action, BotIssueAction::OpenChat)).collect()
    } else {
        issue.actions.iter().collect()
    };
    let is_execution_cost = issue.dedupe_key.starts_with("execution-cost:");
    let is_execution_issue = is_execution_cost || issue.dedupe_key.starts_with("execution:");
    let show_resume = in_chat && has_open_chat && is_execution_issue && can_resume;
    let show_dismissed_cost_hint = in_chat && has_open_chat && is_execution_cost && !can_resume;

    let (glyph, tone) = kind_look(issue.kind);
    let mut actions = Vec::new();
    for (index, action) in visible_actions.iter().enumerate() {
        let key = bot_issue_action_key(action);
        let label = if busy == Some(key.as_str()) { "Working…".to_owned() } else { bot_issue_action_label(action) };
        let variant =
            if !show_resume && index + 1 == visible_actions.len() { Variant::Accent } else { Variant::Transparent };
        let item = (*action).clone();
        actions.push(
            Button::<H>::new(format!("bot-issue-action-{key}"), label)
                .variant(variant)
                .size(Size::Small)
                .disabled(busy.is_some())
                .on_press(move |s: &mut H, _tx: &mut Tx| act(s, item.clone()))
                .build(p, t),
        );
    }
    if show_resume {
        let label = if busy == Some("resume_run") { "Working…".to_owned() } else { "Resume".to_owned() };
        actions.push(
            Button::<H>::new("bot-issue-action-resume_run", label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(busy.is_some())
                .on_press(|s: &mut H, _tx: &mut Tx| resume_run(s))
                .build(p, t),
        );
    }
    let mut card = NoticeCard::new("bot-issue-card", issue.title.clone(), issue.title.clone()).icon(glyph, tone);
    if !issue.body.is_empty() && show_dismissed_cost_hint {
        card.body = Some(
            col()
                .gap(4.0)
                .child(text(issue.body.clone()).font(t.small).color(p.text2).wrap())
                .child(text(BOT_DISMISSED_UNKNOWN_COST_HINT).font(t.small).color(p.text3).wrap()),
        );
    } else if !issue.body.is_empty() {
        card.body = Some(text(issue.body.clone()).font(t.small).color(p.text2).wrap());
    } else if show_dismissed_cost_hint {
        card.body = Some(text(BOT_DISMISSED_UNKNOWN_COST_HINT).font(t.small).color(p.text3).wrap());
    }
    card.actions = actions;
    notice_card(card, p, t)
}

/// The mounted view function.
pub fn bot_issue_card<H: BotIssueCardHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    bot_issue_card_with(h, &look.p, &look.t)
}
