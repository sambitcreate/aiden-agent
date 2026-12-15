//! What a working Bot's status line says (`renderer/shared/bot-activity.ts`, spec §5). The phases,
//! words and labels are `aiden_shared::bots::activity`; this adds the Rune mark for each phase and
//! the live activity a status line draws.

use aiden_ui::activity_mark::ActivityMark;

pub use aiden_shared::bots::activity::{
    BOT_ANNOUNCE_GAP_MS, BOT_STILL_GOING_AFTER_MS, BOT_TAKING_LONGER_AFTER_MS, BotActivityDisplay, BotActivityPhase,
    BotAnnouncement, BotAnnouncementResult, BotChatActivityWording, BotToolPhase, bot_activity_display,
    bot_elapsed_label, next_bot_announcement,
};

/// The activity mark that a phase animates.
pub fn activity_mark(phase: BotActivityPhase) -> ActivityMark {
    match phase.mark() {
        "bounce" => ActivityMark::Bounce,
        "tri-step" => ActivityMark::TriStep,
        "scan-grid" => ActivityMark::ScanGrid,
        "compose" => ActivityMark::Compose,
        "glance" => ActivityMark::Glance,
        _ => ActivityMark::QuadShuffle,
    }
}

/// One step of a running turn (`BotLiveActivityStep`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotLiveActivityStep {
    pub kind: BotToolPhase,
    /// Present tense, the phase word: "Reading", "Using Notion".
    pub label: String,
    pub detail: Option<String>,
}

/// What a Bot in a running turn is doing now (`BotLiveActivity`); null when no turn runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotLiveActivity {
    /// The phase id (kept as a string so an unknown id from another client reads as Working).
    pub phase: String,
    /// The connection's label, for `app`.
    pub app: Option<String>,
    /// When the turn started, for elapsed time.
    pub started_at: i64,
    pub step: Option<BotLiveActivityStep>,
}

impl BotLiveActivity {
    pub fn new(phase: impl Into<String>, started_at: i64) -> Self {
        Self { phase: phase.into(), app: None, started_at, step: None }
    }

    pub fn with_step(mut self, step: BotLiveActivityStep) -> Self {
        self.step = Some(step);
        self
    }

    pub fn with_app(mut self, app: impl Into<String>) -> Self {
        self.app = Some(app.into());
        self
    }
}
