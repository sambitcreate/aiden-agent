//! The Bot chat's one status slot (`renderer/main/bots/bot-status-slot.ts`): below the transcript,
//! at most one status card, the most important one. Each card keeps its own actions; the others
//! come back once it clears.

/// One status card kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotStatusKind {
    ModelError,
    SpendingReached,
    Paused,
    Interrupted,
    UsageLimit,
    SavedResume,
    SpendingNearing,
    Plan,
}

impl BotStatusKind {
    /// The wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ModelError => "model_error",
            Self::SpendingReached => "spending_reached",
            Self::Paused => "paused",
            Self::Interrupted => "interrupted",
            Self::UsageLimit => "usage_limit",
            Self::SavedResume => "saved_resume",
            Self::SpendingNearing => "spending_nearing",
            Self::Plan => "plan",
        }
    }
}

/// `BOT_STATUS_PRIORITY`: highest first. A model the Bot can't use and a spent limit stop
/// everything, so they come first; then the person's own pause, then an interrupted turn. A
/// usage-limit wait clears by itself; a saved Resume waiting for confirmation shows on its own
/// once nothing above applies. The nearing line is only a heads-up, and an approved or ended plan
/// is the quietest.
pub const BOT_STATUS_PRIORITY: [BotStatusKind; 8] = [
    BotStatusKind::ModelError,
    BotStatusKind::SpendingReached,
    BotStatusKind::Paused,
    BotStatusKind::Interrupted,
    BotStatusKind::UsageLimit,
    BotStatusKind::SavedResume,
    BotStatusKind::SpendingNearing,
    BotStatusKind::Plan,
];

/// Which statuses currently apply (`Partial<Record<BotStatusKind, boolean>>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotStatusApplies {
    pub model_error: bool,
    pub spending_reached: bool,
    pub paused: bool,
    pub interrupted: bool,
    pub usage_limit: bool,
    pub saved_resume: bool,
    pub spending_nearing: bool,
    pub plan: bool,
}

impl BotStatusApplies {
    pub const fn get(&self, kind: BotStatusKind) -> bool {
        match kind {
            BotStatusKind::ModelError => self.model_error,
            BotStatusKind::SpendingReached => self.spending_reached,
            BotStatusKind::Paused => self.paused,
            BotStatusKind::Interrupted => self.interrupted,
            BotStatusKind::UsageLimit => self.usage_limit,
            BotStatusKind::SavedResume => self.saved_resume,
            BotStatusKind::SpendingNearing => self.spending_nearing,
            BotStatusKind::Plan => self.plan,
        }
    }
}

/// `pickBotStatus`: the one status to show from those that currently apply, or `None`.
pub fn pick_bot_status(applies: &BotStatusApplies) -> Option<BotStatusKind> {
    BOT_STATUS_PRIORITY.into_iter().find(|kind| applies.get(*kind))
}
