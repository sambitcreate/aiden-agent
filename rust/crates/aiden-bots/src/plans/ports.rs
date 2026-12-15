//! Plan ports: `main/services/bot-plans/ports.ts`.

use super::model::{BotAccessAuthorization, PlanFileAccess};
use super::runtime::PlanError;

pub use super::model::BotPlanAuthorization;

/// `BotPlanBotTurnPort`.
pub trait BotPlanBotTurnPort: Send + Sync {
    /// Identify the Bot that originated a joined input, when one did.
    fn origin_of(&self, request_ids: &[Option<String>]) -> Option<String>;
    /// Announce that a Bot is waiting on a plan card; returns the deadline when one applies.
    fn announce_waiting(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        what: &str,
        wait_id: &str,
    ) -> Option<WaitingAnnouncement>;
}

/// The `announceWaiting` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitingAnnouncement {
    /// Wait deadline.
    pub deadline: i64,
    /// Whether it expired immediately.
    pub expired: bool,
}

/// The `scopeOf` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanScope {
    /// Inside fixed Bot locations.
    Inside,
    /// A folder outside fixed access, with its captured authorization.
    Outside {
        /// Captured authorization, validated by the caller (`botAccessAuthorizationOf`).
        authorization: serde_json::Value,
    },
    /// Not a usable folder.
    Invalid,
}

/// The `allowOnce` grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanAccessGrant {
    /// Requested canonical path.
    pub path: String,
    /// Requested access.
    pub access: PlanFileAccess,
    /// Owner request ids.
    pub request_ids: Vec<String>,
    /// Plan id that owns the grant.
    pub plan_id: String,
    /// Requested expiry.
    pub expires_at: i64,
    /// Captured folder authorization.
    pub authorization: BotAccessAuthorization,
}

/// `BotPlanAccessPort`.
pub trait BotPlanAccessPort: Send + Sync {
    /// Classify a requested path for a Bot's current authority.
    fn scope_of(&self, bot_id: &str, path: &str, required: PlanFileAccess) -> PlanScope;
    /// Install a one-use folder grant for an approved plan.
    fn allow_once(&self, bot_id: &str, grant: PlanAccessGrant) -> Result<(), PlanError>;
    /// Revoke every grant owned by `plan_id`.
    fn revoke_plan(&self, bot_id: &str, plan_id: &str);
}
