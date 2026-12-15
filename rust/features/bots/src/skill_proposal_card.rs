//! A skill the Bot proposed, or one found in its folder, as a suggestion card
//! (`renderer/components/bots/skill-proposal-card.tsx`, `renderer/shared/bot-skill-proposals.ts`).
//! Nothing loads until the person presses Add; once answered the card settles to a receipt line.

use aiden_icons::lucide;
use aiden_ui::pal::{Pal, Tone};
use aiden_ui::typo::Type;
use rune::{Cx, El, Tx, col, text};

use crate::Look;
use crate::shared_cards::{receipt_line, suggestion_card};

/// `BOT_SKILL_PROPOSAL_ENTRY_KIND`.
pub const BOT_SKILL_PROPOSAL_ENTRY_KIND: &str = "aiden.skill-proposal";
/// `BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND`.
pub const BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND: &str = "aiden.skill-proposal-status";

/// `BotSkillProposalStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotSkillProposalStatus {
    Pending,
    Added,
    Dismissed,
}

/// `BotSkillProposalOrigin`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotSkillProposalOrigin {
    #[default]
    Bot,
    Folder,
}

impl BotSkillProposalOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Folder => "folder",
        }
    }
}

/// `BotSkillProposalEntryData`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSkillProposalEntryData {
    pub proposal_id: String,
    pub name: String,
    pub description: String,
    /// The Bot's one line on why; absent for a skill found in the folder.
    pub reason: Option<String>,
    pub origin: BotSkillProposalOrigin,
    /// What would change: the new file, or a unified diff against the current one.
    pub preview: String,
    /// Whether this replaces a skill the Bot already has.
    pub update: bool,
}

/// The card's decision (`onRespond`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillProposalDecision {
    Add,
    Dismiss,
}

/// The answer a settled response carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillProposalAnswer {
    Added,
    Dismissed,
}

impl SkillProposalAnswer {
    pub fn from_status(status: BotSkillProposalStatus) -> Option<Self> {
        match status {
            BotSkillProposalStatus::Added => Some(Self::Added),
            BotSkillProposalStatus::Dismissed => Some(Self::Dismissed),
            BotSkillProposalStatus::Pending => None,
        }
    }

    pub fn status(self) -> BotSkillProposalStatus {
        match self {
            Self::Added => BotSkillProposalStatus::Added,
            Self::Dismissed => BotSkillProposalStatus::Dismissed,
        }
    }
}

/// The suggestion card's title.
pub fn skill_proposal_title(proposal: &BotSkillProposalEntryData) -> &'static str {
    if proposal.origin == BotSkillProposalOrigin::Folder {
        "Use this skill?"
    } else if proposal.update {
        "Update a skill?"
    } else {
        "Add a skill?"
    }
}

/// The card's element state (its answered/busy status).
#[derive(Clone, Debug)]
pub struct SkillProposalCardState {
    pub proposal: BotSkillProposalEntryData,
    pub status: BotSkillProposalStatus,
    pub answered: Option<BotSkillProposalStatus>,
    pub busy: Option<SkillProposalDecision>,
}

impl SkillProposalCardState {
    pub fn new(proposal: BotSkillProposalEntryData, status: BotSkillProposalStatus) -> Self {
        Self { proposal, status, answered: None, busy: None }
    }

    /// The settled status shown on the receipt, if any.
    pub fn settled(&self) -> Option<BotSkillProposalStatus> {
        let status = if self.status != BotSkillProposalStatus::Pending { self.status } else { self.answered? };
        (status != BotSkillProposalStatus::Pending).then_some(status)
    }
}

/// What `SkillProposalCard` needs from its host.
pub trait SkillProposalHost {
    fn skill_card(&self) -> &SkillProposalCardState;
    fn skill_card_mut(&mut self) -> &mut SkillProposalCardState;
    /// Sends the decision; returns the settled answer, or `None` when it didn't settle here.
    fn skill_proposal_respond(
        &mut self,
        decision: SkillProposalDecision,
    ) -> Result<Option<SkillProposalAnswer>, String>;
}

fn respond<H: SkillProposalHost + 'static>(h: &mut H, decision: SkillProposalDecision) {
    if h.skill_card().busy.is_some() {
        return;
    }
    h.skill_card_mut().busy = Some(decision);
    let result = h.skill_proposal_respond(decision);
    let card = h.skill_card_mut();
    match result {
        Ok(Some(answer)) => card.answered = Some(answer.status()),
        Ok(None) => {}
        Err(_) => {
            // The caller reports the failure; the card stays answerable.
        }
    }
    card.busy = None;
}

fn diff_lines(preview: &str, p: &Pal, t: &Type) -> El {
    // Every line: Add approves exactly this text, so none of it may be hidden.
    let mut pre = col()
        .key("skill-preview")
        .label("What would load")
        .mt(8.0)
        .max_h(224.0)
        .gap(1.0)
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.control)
        .padding(8.0);
    for (index, line) in preview.split('\n').enumerate() {
        let ink = if line.starts_with('+') && !line.starts_with("+++") {
            p.status(Tone::Green).ink
        } else if line.starts_with('-') && !line.starts_with("---") {
            p.status(Tone::Red).ink
        } else {
            p.text2
        };
        pre = pre.child(text(line.to_owned()).key(format!("skill-preview-line-{index}")).font(t.mini).color(ink));
    }
    pre
}

/// The `SkillProposalCard` view.
pub fn skill_proposal_card_with<H: SkillProposalHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let card = h.skill_card();
    let proposal = &card.proposal;
    let label = format!("Skill: {}", proposal.name);
    if let Some(settled) = card.settled() {
        return match settled {
            BotSkillProposalStatus::Added => receipt_line::<H>(
                "skill-proposal-receipt",
                Some(&lucide::CHECK),
                &format!("Added skill: {}", proposal.name),
                Vec::new(),
                p,
                t,
            ),
            _ => receipt_line::<H>(
                "skill-proposal-receipt",
                Some(&lucide::SPARKLES),
                &format!("Not added: {}", proposal.name),
                Vec::new(),
                p,
                t,
            ),
        };
    }
    let mut body = col()
        .gap(2.0)
        .child(text(format!("{} · {}", proposal.name, proposal.description)).font(t.regular).color(p.text).wrap());
    if let Some(reason) = &proposal.reason {
        body = body.child(text(reason.clone()).font(t.small).color(p.text2).wrap());
    }
    if proposal.origin == BotSkillProposalOrigin::Folder {
        body = body.child(
            text("Found in this Bot’s folder. It won’t be used until you say so.").font(t.small).color(p.text2).wrap(),
        );
    }
    body = body.child(diff_lines(&proposal.preview, p, t));
    let overview = SkillProposalOverview {
        label,
        title: skill_proposal_title(proposal),
        busy: card.busy.is_some(),
        adding: card.busy == Some(SkillProposalDecision::Add),
        body,
    };
    suggestion_card(
        "skill-proposal-card",
        &overview.label,
        &lucide::SPARKLES,
        overview.title,
        Some(overview.body),
        overview.busy,
        overview.adding,
        |s: &mut H, _tx: &mut Tx| respond(s, SkillProposalDecision::Add),
        |s: &mut H, _tx: &mut Tx| respond(s, SkillProposalDecision::Dismiss),
        p,
        t,
    )
}

struct SkillProposalOverview {
    label: String,
    title: &'static str,
    busy: bool,
    adding: bool,
    body: El,
}

/// The mounted view function.
pub fn skill_proposal_card<H: SkillProposalHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    skill_proposal_card_with(h, &look.p, &look.t)
}
