//! A "Needs you" issue the host raised for this Bot (`renderer/components/bots/bot-issue-card.tsx`,
//! `renderer/shared/bot-issues.ts`): what happened, why it matters in one line, and up to two
//! actions. It waits in the chat's Needs-you slot above the composer while open.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{Cx, El, Icon, Tx, text};

use crate::Look;
use crate::shared_cards::{NoticeCard, NoticeTone, notice_card};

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

/// The `BotIssueCard` view: the shared notice card with its kind icon and actions.
pub fn bot_issue_card_with<H: BotIssueCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let issue = h.issue();
    let busy = h.issue_busy();
    let (glyph, tone) = kind_look(issue.kind);
    let mut actions = Vec::new();
    for (index, action) in issue.actions.iter().enumerate() {
        let key = bot_issue_action_key(action);
        let label = if busy == Some(key.as_str()) { "Working…".to_owned() } else { bot_issue_action_label(action) };
        let variant = if index + 1 == issue.actions.len() { Variant::Accent } else { Variant::Transparent };
        let item = action.clone();
        actions.push(
            Button::<H>::new(format!("bot-issue-action-{key}"), label)
                .variant(variant)
                .size(Size::Small)
                .disabled(busy.is_some())
                .on_press(move |s: &mut H, _tx: &mut Tx| act(s, item.clone()))
                .build(p, t),
        );
    }
    let mut card = NoticeCard::new("bot-issue-card", issue.title.clone(), issue.title.clone()).icon(glyph, tone);
    if !issue.body.is_empty() {
        card.body = Some(text(issue.body.clone()).font(t.small).color(p.text2).wrap());
    }
    card.actions = actions;
    notice_card(card, p, t)
}

/// The mounted view function.
pub fn bot_issue_card<H: BotIssueCardHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    bot_issue_card_with(h, &look.p, &look.t)
}
