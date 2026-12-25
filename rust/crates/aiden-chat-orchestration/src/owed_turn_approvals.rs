//! `main/services/chat-owed-turn-prompts.ts`: how long a turn's cards wait when Aiden started the
//! turn itself, and who may answer them, plus `main/services/llm-client.ts`'s
//! `decideOwedTurnApproval` / `answerOwedTurnQuestion` checks.
//!
//! An owed turn (`startOwedTurn`: the input a stopped or settled run left behind) has no window or
//! device of its own, and neither has a goal round no window shows. Their cards are journaled in
//! the host run registry, and another surface answers one through the host-authority path instead
//! of a live stream: only while it still belongs to that chat and has not outlived its lifetime,
//! and Allow is refused for the model operations whose full payload only the owning window may see
//! (`OWNING_WINDOW_ONLY_TOOLS`). Deny is always offered. A card nobody answers within the lifetime
//! is denied (`expireApproval`) or closed (`expireQuestion`). A goal round a window does show is
//! answered there as usual, but its cards expire the same way (`withPromptLifetime`).
//!
//! TS arms one timer per card. The registry already remembers when each card was raised and drops
//! it when it is answered or its run ends, so here the host asks [`expired_turn_prompts`] what is
//! due and when to look again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use aiden_shared::bots::routine_schedule::parse_utc_iso_ms;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::host_runs::{HostRunPendingPrompt, HostRunRegistry};

/// How long an owed turn's card waits for an answer (`OWED_TURN_PROMPT_LIFETIME_MS`), the same as
/// a phone turn's card.
pub const OWED_TURN_PROMPT_LIFETIME_MS: f64 = 5.0 * 60.0 * 1_000.0;

/// How long a card of a turn Aiden started for an attended chat (a goal round) waits: the person
/// started the goal but may be away for a while (`ATTENDED_TURN_PROMPT_LIFETIME_MS`).
pub const ATTENDED_TURN_PROMPT_LIFETIME_MS: f64 = 30.0 * 60.0 * 1_000.0;

/// Who started a run whose cards have a lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnKind {
    /// Saved input another run left behind.
    Owed,
    /// A goal round with no window behind it (`attendedTurnOwner`).
    Attended,
    /// A goal round in a window that shows the chat (`attendedWindowOwner`).
    AttendedInWindow,
}

impl TurnKind {
    fn lifetime_ms(self) -> f64 {
        match self {
            Self::Owed => OWED_TURN_PROMPT_LIFETIME_MS,
            Self::Attended | Self::AttendedInWindow => ATTENDED_TURN_PROMPT_LIFETIME_MS,
        }
    }

    /// No window owns the run, so `owedTurnPrompts` holds its cards.
    fn on_board(self) -> bool {
        self != Self::AttendedInWindow
    }
}

/// The runs Aiden started itself, whose cards expire. The ones no window owns are also the only
/// runs a host-authority answer may settle. Cloning shares the set.
#[derive(Debug, Clone, Default)]
pub struct OwedTurnRuns {
    runs: Arc<Mutex<HashMap<String, TurnKind>>>,
    /// Cards shown with one of these runs that are not its own.
    others: Arc<Mutex<HashSet<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl OwedTurnRuns {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn set(&self, run_id: &str, kind: TurnKind) {
        lock(&self.runs).insert(run_id.to_owned(), kind);
    }

    /// `startOwedTurn` registered `run_id` under its own `owed:<stream>` owner.
    pub fn insert(&self, run_id: &str) {
        self.set(run_id, TurnKind::Owed);
    }

    /// `run_id` is a goal round: its cards wait 30 minutes. `in_window` when a window showing the
    /// chat owns it and answers its cards as its own.
    pub fn insert_attended(&self, run_id: &str, in_window: bool) {
        self.set(run_id, if in_window { TurnKind::AttendedInWindow } else { TurnKind::Attended });
    }

    /// The run settled (`chat:done` / `chat:error` drops its cards).
    pub fn remove(&self, run_id: &str) {
        lock(&self.runs).remove(run_id);
    }

    /// `prompt_id` is the card of a helper that works in the background. It may be shown with a run of
    /// this set, but it waits for its helper: no lifetime ends it, and it is answered as a helper's
    /// card.
    pub fn insert_helper_card(&self, prompt_id: &str) {
        lock(&self.others).insert(prompt_id.to_owned());
    }

    /// The helper's card is gone.
    pub fn remove_helper_card(&self, prompt_id: &str) {
        lock(&self.others).remove(prompt_id);
    }

    fn is_helper_card(&self, prompt_id: &str) -> bool {
        lock(&self.others).contains(prompt_id)
    }

    /// True for a card of a run no window owns, which any surface answers with host authority.
    #[must_use]
    pub fn owns_prompt(&self, runs: &HostRunRegistry, prompt_id: &str) -> bool {
        !self.is_helper_card(prompt_id) && runs.run_for_prompt(prompt_id).is_some_and(|run_id| self.contains(&run_id))
    }

    fn kind(&self, run_id: &str) -> Option<TurnKind> {
        lock(&self.runs).get(run_id).copied()
    }

    /// True for a run no window owns, whose cards any surface answers with host authority.
    #[must_use]
    pub fn contains(&self, run_id: &str) -> bool {
        self.kind(run_id).is_some_and(TurnKind::on_board)
    }

    fn snapshot(&self) -> Vec<(String, TurnKind)> {
        lock(&self.runs).iter().map(|(id, kind)| (id.clone(), *kind)).collect()
    }
}

/// Model operations whose approval needs the full payload on the window that owns the run. A card
/// shown anywhere else offers Deny only (`OWNING_WINDOW_ONLY_TOOLS`).
const OWNING_WINDOW_ONLY_TOOLS: [&str; 2] = ["classify", "generate_image"];

/// False when only the run's own window may allow this tool (`approvalAllowableAwayFromOwner`).
#[must_use]
pub fn approval_allowable_away_from_owner(tool_name: &str) -> bool {
    !OWNING_WINDOW_ONLY_TOOLS.contains(&tool_name)
}

/// The lasting scopes a card offers away from its owning window: every one but `once`, and none
/// when the card can only be denied there.
#[must_use]
pub fn approval_scopes_away_from_owner(tool_name: &str, scopes: &[ToolApprovalScope]) -> Vec<ToolApprovalScope> {
    if !approval_allowable_away_from_owner(tool_name) {
        return Vec::new();
    }
    scopes.iter().copied().filter(|scope| *scope != ToolApprovalScope::Once).collect()
}

/// An approval or a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPromptKind {
    Approval,
    Question,
}

impl TurnPromptKind {
    fn of(prompt: &HostRunPendingPrompt) -> Self {
        if prompt.r#type == "approval_required" { Self::Approval } else { Self::Question }
    }
}

/// When a card raised at `raised_at` expires, and whether that is its whole lifetime. A question
/// closes at the agent's own deadline when that is sooner.
fn expiry(prompt: &HostRunPendingPrompt, raised_at: f64, lifetime_ms: f64) -> (f64, bool) {
    let full = raised_at + lifetime_ms;
    let agent_deadline = match TurnPromptKind::of(prompt) {
        TurnPromptKind::Approval => None,
        TurnPromptKind::Question => prompt.payload.get("expiresAt").and_then(Value::as_str).and_then(parse_utc_iso_ms),
    };
    let expires_at = agent_deadline.map_or(full, |deadline| (deadline as f64).max(raised_at).min(full));
    (expires_at, expires_at >= full)
}

/// An open card of a run no window owns (`approvalForChat` / `questionForChat`).
#[derive(Debug, Clone, PartialEq)]
pub struct OwedTurnCard {
    /// The approval or question id.
    pub id: String,
    /// Its run.
    pub stream_id: String,
    /// The card as journaled.
    pub payload: aiden_json::Object,
    /// When it is denied or closed (epoch ms).
    pub expires_at: f64,
    /// False when it can only be denied away from its owning window.
    pub can_allow: bool,
}

fn open_card(
    runs: &HostRunRegistry,
    owed: &OwedTurnRuns,
    now: f64,
    chat_id: &str,
    id: &str,
    kind: TurnPromptKind,
) -> Option<OwedTurnCard> {
    if owed.is_helper_card(id) {
        return None;
    }
    let stream_id = runs.run_for_prompt(id)?;
    let turn = owed.kind(&stream_id).filter(|turn| turn.on_board())?;
    if runs.summary(&stream_id)?.chat_id != chat_id {
        return None;
    }
    // `pendingPrompt(id)`: a resolved or settled run's prompt is gone.
    let prompt = runs.pending_prompt(id).filter(|prompt| TurnPromptKind::of(prompt) == kind)?;
    let (expires_at, _) = expiry(&prompt, runs.prompt_raised_at(id)?, turn.lifetime_ms());
    if expires_at <= now {
        return None;
    }
    let tool_name = prompt.payload.get("toolName").and_then(Value::as_str).unwrap_or_default();
    Some(OwedTurnCard {
        id: id.to_owned(),
        stream_id,
        can_allow: approval_allowable_away_from_owner(tool_name),
        payload: prompt.payload,
        expires_at,
    })
}

/// The chat's first open card of `kind` among the runs no window owns (`approvalForChat`,
/// `questionForChat`).
#[must_use]
pub fn owed_turn_card_for_chat(
    runs: &HostRunRegistry,
    owed: &OwedTurnRuns,
    now: f64,
    chat_id: &str,
    kind: TurnPromptKind,
) -> Option<OwedTurnCard> {
    owed.snapshot()
        .into_iter()
        .filter_map(|(run_id, _)| runs.summary(&run_id))
        .filter(|run| run.chat_id == chat_id)
        .flat_map(|run| match kind {
            TurnPromptKind::Approval => run.pending_approval_ids,
            TurnPromptKind::Question => run.pending_question_ids,
        })
        .find_map(|id| open_card(runs, owed, now, chat_id, &id, kind))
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
    open_card(runs, owed, now, chat_id, approval_id, TurnPromptKind::Approval)
        .is_some_and(|card| !allow || card.can_allow)
}

/// `hasQuestion(chatId, promptId)`: true when `prompt_id` is an open question of a run no window
/// owns in this chat.
#[must_use]
pub fn has_owed_turn_question(
    runs: &HostRunRegistry,
    owed: &OwedTurnRuns,
    now: f64,
    chat_id: &str,
    prompt_id: &str,
) -> bool {
    open_card(runs, owed, now, chat_id, prompt_id, TurnPromptKind::Question).is_some()
}

/// A card nobody answered in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredTurnPrompt {
    pub chat_id: String,
    pub id: String,
    pub kind: TurnPromptKind,
    /// A goal round's card waited its whole lifetime, so the goal hears the person is away
    /// (`OwedTurnPromptLifetime.expired`). False when a question closed at the agent's own sooner
    /// deadline: that is the agent's choice.
    pub goal_unanswered: bool,
}

/// The cards whose lifetime ended by `now`: the host denies each approval and closes each
/// question. Also returns when the next still-waiting card expires, so the host can wake for it.
#[must_use]
pub fn expired_turn_prompts(
    runs: &HostRunRegistry,
    owed: &OwedTurnRuns,
    now: f64,
) -> (Vec<ExpiredTurnPrompt>, Option<f64>) {
    let mut expired = Vec::new();
    let mut next: Option<f64> = None;
    for (run_id, turn) in owed.snapshot() {
        let Some(run) = runs.summary(&run_id).filter(|run| !run.state.is_terminal()) else {
            owed.remove(&run_id);
            continue;
        };
        for id in run.pending_approval_ids.iter().chain(&run.pending_question_ids).filter(|id| !owed.is_helper_card(id))
        {
            let (Some(prompt), Some(raised_at)) = (runs.pending_prompt(id), runs.prompt_raised_at(id)) else {
                continue;
            };
            let (expires_at, full) = expiry(&prompt, raised_at, turn.lifetime_ms());
            // A window's question with a sooner deadline of its own closes itself.
            if !full && !turn.on_board() {
                continue;
            }
            if expires_at <= now {
                expired.push(ExpiredTurnPrompt {
                    chat_id: run.chat_id.clone(),
                    id: id.clone(),
                    kind: TurnPromptKind::of(&prompt),
                    goal_unanswered: full && turn != TurnKind::Owed,
                });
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

        let (expired, next) = expired_turn_prompts(&runs, &owed, 1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS - 1.0);
        assert!(expired.is_empty());
        assert_eq!(next, Some(1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS));

        let (expired, next) = expired_turn_prompts(&runs, &owed, 1_000.0 + OWED_TURN_PROMPT_LIFETIME_MS);
        assert_eq!(expired.iter().map(|card| card.id.as_str()).collect::<Vec<_>>(), ["approval-1"]);
        assert!(!expired[0].goal_unanswered);
        assert_eq!(next, None);

        // An answered card is not denied again, and a settled run leaves the set.
        runs.resolve_attention("approval-1", None);
        assert!(expired_turn_prompts(&runs, &owed, 1e12).0.is_empty());
        runs.settle("owed-1");
        assert!(expired_turn_prompts(&runs, &owed, 1e12).0.is_empty());
        assert!(!owed.contains("owed-1"));
    }

    #[test]
    fn a_background_helpers_card_is_no_card_of_the_turn_it_is_shown_with() {
        let (runs, owed) = owed_card("bash");
        runs.begin("round-1", "chat-2", HostRunOrigin::Renderer);
        owed.insert_attended("round-1", true);
        for (run_id, card) in [("owed-1", "helper-1"), ("round-1", "helper-2")] {
            owed.insert_helper_card(card);
            publish(&runs, run_id, card, "mcp__mail__send_mail");
            assert!(!owed.owns_prompt(&runs, card));
        }
        let (expired, next) = expired_turn_prompts(&runs, &owed, 1e12);
        assert_eq!(expired.iter().map(|card| card.id.as_str()).collect::<Vec<_>>(), ["approval-1"]);
        assert_eq!(next, None);
        assert!(!can_decide_owed_turn_approval(&runs, &owed, 1_000.0, "chat-1", "helper-1", true));
        assert!(owed.owns_prompt(&runs, "approval-1"));
    }
}
