//! `main/services/chat-owed-turn-prompts.ts`'s approval half (`canDecide` and the card lifetime
//! timer) and `main/services/llm-client.ts`'s `decideOwedTurnApproval` checks.
//!
//! An owed turn (`startOwedTurn`: the input a stopped or settled run left behind) has no window or
//! device of its own. Its approval cards are journaled in the host run registry, and another
//! surface answers one through the host-authority path instead of a live stream. TS's
//! `decideOwedTurnApproval` only answers a card of an owed turn (`owedTurnPrompts` holds nothing
//! else) that still belongs to that chat and has not outlived the card's lifetime, and Allow is
//! refused for the model operations whose full payload only the owning window may see
//! (`OWNING_WINDOW_ONLY_TOOLS`). Deny is always offered. A card nobody answers within the lifetime
//! is denied (`expireApproval` → `approvals.decideAsHost(approvalId, false)`).
//!
//! The question half (`hasQuestion`, `expireQuestion`) and goal rounds' `withPromptLifetime` belong
//! to the later `chat-owed-turn-prompts.test.ts` row.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use crate::host_runs::HostRunRegistry;

/// The runs started as owed turns (`owed:<stream>` owners): the only runs whose cards
/// `owedTurnPrompts` keeps, so the only cards a host-authority answer or the lifetime timer may
/// settle. Cloning shares the set.
#[derive(Debug, Clone, Default)]
pub struct OwedTurnRuns(Arc<Mutex<HashSet<String>>>);

impl OwedTurnRuns {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `startOwedTurn` registered `run_id` under its own `owed:<stream>` owner.
    pub fn insert(&self, run_id: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.to_owned());
    }

    /// The run settled (`chat:done` / `chat:error` drops its cards).
    pub fn remove(&self, run_id: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(run_id);
    }

    /// True for a run started as an owed turn.
    #[must_use]
    pub fn contains(&self, run_id: &str) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).contains(run_id)
    }

    fn snapshot(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }
}

/// How long an owed turn's card waits for an answer (`OWED_TURN_PROMPT_LIFETIME_MS`), the same as
/// a phone turn's card.
pub const OWED_TURN_PROMPT_LIFETIME_MS: f64 = 5.0 * 60.0 * 1_000.0;

/// Model operations whose approval needs the full payload on the window that owns the run. A card
/// shown anywhere else offers Deny only (`OWNING_WINDOW_ONLY_TOOLS`).
const OWNING_WINDOW_ONLY_TOOLS: [&str; 2] = ["classify", "generate_image"];

/// False when only the run's own window may allow this tool (`approvalAllowableAwayFromOwner`).
#[must_use]
pub fn approval_allowable_away_from_owner(tool_name: &str) -> bool {
    !OWNING_WINDOW_ONLY_TOOLS.contains(&tool_name)
}

/// `canDecide(chatId, approvalId, decision)`: true when `approval_id` is a card still waiting in
/// this chat that a host-authority answer may settle this way. Deny is always offered; Allow is
/// not for the tools only the owning window may allow.
#[must_use]
pub fn can_decide_owed_turn_approval(
    runs: &HostRunRegistry,
    owed: &OwedTurnRuns,
    now: f64,
    chat_id: &str,
    approval_id: &str,
    allow: bool,
) -> bool {
    let Some(run_id) = runs.run_for_prompt(approval_id) else { return false };
    // `owedTurnPrompts.approvals.get(approvalId)`: only an owed turn's card; a window's or a
    // phone's own run is answered by its owner.
    if !owed.contains(&run_id) {
        return false;
    }
    let Some(run) = runs.summary(&run_id) else { return false };
    if run.chat_id != chat_id {
        return false;
    }
    // `pendingPrompt(id)`: only a still-waiting card is decidable (a resolved or settled run's
    // prompt is gone).
    let Some(prompt) = runs.pending_prompt(approval_id) else { return false };
    if prompt.r#type != "approval_required" {
        return false;
    }
    let Some(raised_at) = runs.prompt_raised_at(approval_id) else { return false };
    if raised_at + OWED_TURN_PROMPT_LIFETIME_MS <= now {
        return false;
    }
    if !allow {
        return true;
    }
    let tool_name = prompt.payload.get("toolName").and_then(aiden_json::Value::as_str).unwrap_or_default();
    approval_allowable_away_from_owner(tool_name)
}

/// The owed turns' approval cards whose lifetime ended by `now` (`expiresAt <= now`), as
/// `(chat_id, approval_id)`: the lifetime timer denies each one. Also returns when the next
/// still-waiting card expires, so the host can wake for it.
#[must_use]
pub fn expired_owed_turn_approvals(
    runs: &HostRunRegistry,
    owed: &OwedTurnRuns,
    now: f64,
) -> (Vec<(String, String)>, Option<f64>) {
    let mut expired = Vec::new();
    let mut next: Option<f64> = None;
    for run_id in owed.snapshot() {
        let Some(run) = runs.summary(&run_id) else {
            owed.remove(&run_id);
            continue;
        };
        if run.state.is_terminal() {
            owed.remove(&run_id);
            continue;
        }
        for approval_id in &run.pending_approval_ids {
            let Some(raised_at) = runs.prompt_raised_at(approval_id) else { continue };
            let expires_at = raised_at + OWED_TURN_PROMPT_LIFETIME_MS;
            if expires_at <= now {
                expired.push((run.chat_id.clone(), approval_id.clone()));
            } else {
                next = Some(next.map_or(expires_at, |at: f64| at.min(expires_at)));
            }
        }
    }
    (expired, next)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aiden_json::json;

    use super::*;
    use crate::host_runs::HostRunOrigin;

    fn publish(runs: &HostRunRegistry, run_id: &str, approval_id: &str, tool_name: &str) {
        runs.publish(
            run_id,
            "chat:approval",
            &json!({"approvalId": approval_id, "summary": "Run npm test", "toolCallId": "call-1", "toolName": tool_name}),
        );
    }

    /// An owed turn `owed-1` in `chat-1` waiting on `approval-1` (raised at 1 000).
    fn owed_card(tool_name: &str) -> (HostRunRegistry, OwedTurnRuns) {
        let runs = HostRunRegistry::new(Arc::new(|| 1_000.0));
        let owed = OwedTurnRuns::new();
        runs.begin("owed-1", "chat-1", HostRunOrigin::Renderer);
        owed.insert("owed-1");
        publish(&runs, "owed-1", "approval-1", tool_name);
        (runs, owed)
    }

    #[test]
    fn a_card_is_decidable_only_in_its_chat_and_while_it_waits() {
        let (runs, owed) = owed_card("bash");
        assert!(can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-1", true));
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-2", "approval-1", false));
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "missing", true));

        runs.resolve_attention("approval-1", None);
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-1", true));
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-1", false));
    }

    #[test]
    fn a_card_of_a_run_that_is_not_an_owed_turn_is_never_decidable() {
        // `owedTurnPrompts` only holds owed turns' cards: a window's own run (or a phone's) is
        // answered by its owner, never by the host-authority fallback.
        let (runs, owed) = owed_card("bash");
        runs.begin("window-1", "chat-1", HostRunOrigin::Renderer);
        publish(&runs, "window-1", "approval-2", "bash");
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-2", true));
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-2", false));
    }

    #[test]
    fn a_model_operation_that_needs_its_owning_window_can_only_be_denied() {
        for tool in ["generate_image", "classify"] {
            let (runs, owed) = owed_card(tool);
            assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-1", true), "{tool}");
            assert!(can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "approval-1", false), "{tool}");
        }
        assert!(approval_allowable_away_from_owner("run_command"));
    }

    #[test]
    fn an_unanswered_card_expires_on_the_phone_lifetime() {
        let (runs, owed) = owed_card("bash");
        let last = 1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS - 1.0;
        assert!(can_decide_owed_turn_approval(&runs, &owed, last, "chat-1", "approval-1", true));
        assert!(!can_decide_owed_turn_approval(
            &runs,
            &owed,
            1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS,
            "chat-1",
            "approval-1",
            false
        ));
    }

    #[test]
    fn the_lifetime_timer_names_only_owed_cards_that_outlived_it() {
        let (runs, owed) = owed_card("bash");
        runs.begin("window-1", "chat-2", HostRunOrigin::Renderer);
        publish(&runs, "window-1", "approval-2", "bash");

        let (expired, next) = expired_owed_turn_approvals(&runs, &owed, 1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS - 1.0);
        assert!(expired.is_empty());
        assert_eq!(next, Some(1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS));

        let (expired, next) = expired_owed_turn_approvals(&runs, &owed, 1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS);
        assert_eq!(expired, vec![("chat-1".to_owned(), "approval-1".to_owned())]);
        assert_eq!(next, None);

        // An answered card is not denied again, and a settled run leaves the set.
        runs.resolve_attention("approval-1", None);
        assert!(expired_owed_turn_approvals(&runs, &owed, 1e12).0.is_empty());
        runs.settle("owed-1");
        assert!(expired_owed_turn_approvals(&runs, &owed, 1e12).0.is_empty());
        assert!(!owed.contains("owed-1"));
    }
}
