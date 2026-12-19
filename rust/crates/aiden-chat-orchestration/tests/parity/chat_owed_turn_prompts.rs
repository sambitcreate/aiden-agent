//! port-of: main/services/chat-owed-turn-prompts.test.ts

use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunRegistry};
use aiden_chat_orchestration::owed_turn_approvals::{
    ATTENDED_TURN_PROMPT_LIFETIME_MS, OWED_TURN_PROMPT_LIFETIME_MS, OwedTurnCard, OwedTurnRuns, TurnPromptKind,
    approval_scopes_away_from_owner, can_decide_owed_turn_approval, expired_turn_prompts, has_owed_turn_question,
    owed_turn_card_for_chat,
};
use aiden_json::{Value, json};
use aiden_shared::bots::routine_schedule::{format_utc_iso_ms, parse_utc_iso_ms};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

const MINUTE: f64 = 60_000.0;

/// The run registry and card lifetimes as the app wires them, with a hand-driven clock. A card that
/// expires is settled the way the coordinators would settle it.
struct Board {
    now: Arc<Mutex<f64>>,
    runs: HostRunRegistry,
    owed: OwedTurnRuns,
    changed: Arc<Mutex<Vec<String>>>,
    expired: Vec<String>,
    heard: Vec<String>,
}

fn board() -> Board {
    let now = Arc::new(Mutex::new(parse_utc_iso_ms("2026-11-11T10:00:00.000Z").unwrap() as f64));
    let clock = Arc::clone(&now);
    let runs = HostRunRegistry::new(Arc::new(move || *clock.lock().unwrap()));
    Board { now, runs, owed: OwedTurnRuns::new(), changed: Arc::default(), expired: Vec::new(), heard: Vec::new() }
}

impl Board {
    fn owed_run(&self, run_id: &str, chat_id: &str) {
        self.runs.begin(run_id, chat_id, HostRunOrigin::Renderer);
        self.owed.insert(run_id);
    }

    fn goal_round(&self, run_id: &str, in_window: bool) {
        self.runs.begin(run_id, "chat-1", HostRunOrigin::Renderer);
        self.owed.insert_attended(run_id, in_window);
    }

    fn watch(&self) {
        let changed = Arc::clone(&self.changed);
        drop(self.runs.on_change(Arc::new(move |run, _| changed.lock().unwrap().push(run.chat_id.clone()))));
    }

    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }

    fn iso(&self, after: f64) -> String {
        format_utc_iso_ms((self.now() + after) as i64)
    }

    fn advance(&mut self, ms: f64) {
        *self.now.lock().unwrap() += ms;
        for card in expired_turn_prompts(&self.runs, &self.owed, self.now()).0 {
            let kind = if card.kind == TurnPromptKind::Approval { "approval" } else { "question" };
            self.expired.push(format!("{kind}:{}", card.id));
            self.runs.resolve_attention(&card.id, None);
            if card.goal_unanswered {
                self.heard.push(format!("{}:{kind}", card.chat_id));
            }
        }
    }

    fn approval(&self, chat_id: &str) -> Option<OwedTurnCard> {
        owed_turn_card_for_chat(&self.runs, &self.owed, self.now(), chat_id, TurnPromptKind::Approval)
    }

    fn question(&self, chat_id: &str) -> Option<OwedTurnCard> {
        owed_turn_card_for_chat(&self.runs, &self.owed, self.now(), chat_id, TurnPromptKind::Question)
    }

    fn can_decide(&self, chat_id: &str, allow: bool) -> bool {
        can_decide_owed_turn_approval(&self.runs, &self.owed, self.now(), chat_id, "approval-1", allow)
    }

    fn ask_approval(&self, run_id: &str, id: &str, tool: &str) {
        let payload = json!({"streamId": run_id, "approvalId": id, "toolCallId": "call-1", "toolName": tool, "summary": "Run npm test"});
        self.runs.publish(run_id, "chat:approval", &payload);
    }

    fn ask_question(&self, run_id: &str, id: &str, expires_at: Option<String>) {
        let mut payload =
            json!({"version": 1, "promptId": id, "streamId": run_id, "toolCallId": "call-2", "questions": questions()});
        if let (Some(at), Some(object)) = (expires_at, payload.as_object_mut()) {
            object.insert("expiresAt", at.into());
        }
        self.runs.publish(run_id, "chat:questionnaire", &payload);
    }
}

fn questions() -> Value {
    json!([{"question": "Which branch?", "header": "Branch", "multiSelect": false, "options": [
        {"label": "main", "description": "The default branch"}, {"label": "next", "description": "The next release"},
    ]}])
}

/// ts: an owed turn's approval is shown for its chat only, with Allow and its lasting scopes
#[test]
fn an_owed_approval_is_shown_for_its_chat_only() {
    let b = board();
    b.owed_run("owed-1", "chat-1");
    b.watch();
    b.ask_approval("owed-1", "approval-1", "bash");
    assert_eq!(*b.changed.lock().unwrap(), ["chat-1"]);
    assert_eq!(b.approval("chat-2"), None);
    let expected = OwedTurnCard {
        id: "approval-1".to_owned(),
        stream_id: "owed-1".to_owned(),
        payload:
            json!({"approvalId": "approval-1", "summary": "Run npm test", "toolCallId": "call-1", "toolName": "bash"})
                .as_object()
                .unwrap()
                .clone(),
        expires_at: b.now() + OWED_TURN_PROMPT_LIFETIME_MS,
        can_allow: true,
    };
    assert_eq!(b.approval("chat-1"), Some(expected));
    let scopes = [ToolApprovalScope::Once, ToolApprovalScope::Chat];
    assert_eq!(approval_scopes_away_from_owner("bash", &scopes), [ToolApprovalScope::Chat]);
    assert!(b.can_decide("chat-1", true));
    assert!(!b.can_decide("chat-2", false), "another chat cannot answer it");
}

/// ts: a model operation that needs its owning window can only be denied away from it
#[test]
fn an_owning_window_operation_can_only_be_denied_elsewhere() {
    let b = board();
    b.owed_run("owed-1", "chat-1");
    b.ask_approval("owed-1", "approval-1", "generate_image");
    assert!(!b.approval("chat-1").unwrap().can_allow);
    let scopes = [ToolApprovalScope::Once, ToolApprovalScope::Chat];
    assert!(approval_scopes_away_from_owner("generate_image", &scopes).is_empty());
    assert!(!b.can_decide("chat-1", true));
    assert!(b.can_decide("chat-1", false));
}

/// ts: an answered approval disappears and its expiry never fires
#[test]
fn an_answered_approval_disappears() {
    let mut b = board();
    b.owed_run("owed-1", "chat-1");
    b.watch();
    b.ask_approval("owed-1", "approval-1", "bash");
    b.runs.resolve_attention("approval-1", None);
    assert_eq!(b.approval("chat-1"), None);
    assert!(!b.can_decide("chat-1", false));
    assert_eq!(*b.changed.lock().unwrap(), ["chat-1", "chat-1"]);
    b.advance(OWED_TURN_PROMPT_LIFETIME_MS);
    assert!(b.expired.is_empty());
}

/// ts: an approval nobody answers is denied after the phone card lifetime
#[test]
fn an_unanswered_approval_is_denied_after_its_lifetime() {
    let mut b = board();
    b.owed_run("owed-1", "chat-1");
    b.ask_approval("owed-1", "approval-1", "bash");
    b.advance(OWED_TURN_PROMPT_LIFETIME_MS - 1.0);
    assert!(b.expired.is_empty());
    b.advance(1.0);
    assert_eq!(b.expired, ["approval:approval-1"]);
    assert_eq!(b.approval("chat-1"), None);
}

/// ts: a goal round's approval waits 30 minutes, then is denied and its turn hears it expired
#[test]
fn a_goal_rounds_approval_waits_thirty_minutes() {
    let mut b = board();
    b.goal_round("goal-1", false);
    b.ask_approval("goal-1", "approval-1", "bash");
    assert_eq!(b.approval("chat-1").unwrap().expires_at, b.now() + 30.0 * MINUTE);
    b.advance(OWED_TURN_PROMPT_LIFETIME_MS);
    assert!(b.expired.is_empty(), "still open past an owed turn's five minutes");
    assert!(b.can_decide("chat-1", true));
    b.advance(ATTENDED_TURN_PROMPT_LIFETIME_MS - OWED_TURN_PROMPT_LIFETIME_MS);
    assert_eq!(b.expired, ["approval:approval-1"]);
    assert_eq!(b.heard, ["chat-1:approval"]);
}

/// ts: an answered goal-round card never reports expiry, nor does a question closed at the agent's own deadline
#[test]
fn only_an_unanswered_full_lifetime_is_reported() {
    let mut b = board();
    b.goal_round("goal-1", false);
    b.ask_approval("goal-1", "approval-1", "bash");
    b.runs.resolve_attention("approval-1", None);
    b.ask_question("goal-1", "question-1", Some(b.iso(MINUTE)));
    b.advance(ATTENDED_TURN_PROMPT_LIFETIME_MS);
    assert_eq!(b.expired, ["question:question-1"]);
    assert!(b.heard.is_empty());
}

/// ts: a question closes at the agent's own deadline, never later than the card lifetime
#[test]
fn a_question_closes_at_the_sooner_deadline() {
    let mut early = board();
    early.owed_run("owed-1", "chat-1");
    early.ask_question("owed-1", "question-1", Some(early.iso(MINUTE)));
    assert_eq!(early.question("chat-1").unwrap().expires_at, early.now() + MINUTE);
    early.advance(MINUTE);
    assert_eq!(early.expired, ["question:question-1"]);
    assert_eq!(early.question("chat-1"), None);

    let mut late = board();
    late.owed_run("owed-1", "chat-1");
    late.ask_question("owed-1", "question-1", Some(late.iso(60.0 * MINUTE)));
    late.advance(OWED_TURN_PROMPT_LIFETIME_MS);
    assert_eq!(late.expired, ["question:question-1"]);
}

/// ts: an open question is the chat's, with its questions, until it is answered
#[test]
fn an_open_question_is_the_chats_until_answered() {
    let b = board();
    b.owed_run("owed-1", "chat-1");
    b.ask_question("owed-1", "question-1", None);
    let has = |chat: &str| has_owed_turn_question(&b.runs, &b.owed, b.now(), chat, "question-1");
    assert_eq!(b.question("chat-2"), None);
    assert!(!has("chat-2"));
    assert!(has("chat-1"));
    let card = b.question("chat-1").unwrap();
    assert_eq!((card.id.as_str(), card.stream_id.as_str()), ("question-1", "owed-1"));
    assert_eq!(card.payload.get("toolCallId"), Some(&json!("call-2")));
    assert_eq!(card.payload.get("questions"), Some(&questions()));
    assert_eq!(card.expires_at, b.now() + OWED_TURN_PROMPT_LIFETIME_MS);
    b.runs.resolve_attention("question-1", None);
    assert!(!has("chat-1"));
}

/// ts: the owed turn ending takes its open cards with it
#[test]
fn the_owed_turn_ending_takes_its_cards() {
    let mut b = board();
    b.owed_run("owed-1", "chat-1");
    b.owed_run("owed-2", "chat-2");
    b.ask_approval("owed-1", "approval-1", "bash");
    b.ask_question("owed-1", "question-1", None);
    b.ask_approval("owed-2", "approval-2", "bash");
    b.runs.publish("owed-1", "chat:done", &json!({"streamId": "owed-1"}));
    assert_eq!(b.approval("chat-1"), None);
    assert_eq!(b.question("chat-1"), None);
    assert_eq!(b.approval("chat-2").unwrap().id, "approval-2", "another turn's card stays");
    b.advance(OWED_TURN_PROMPT_LIFETIME_MS);
    assert_eq!(b.expired, ["approval:approval-2"]);
}

/// ts: a goal round on screen shows its cards in the window, and one unanswered for 30 minutes is denied and reported
#[test]
fn a_round_on_screen_expires_only_its_unanswered_card() {
    let mut b = board();
    b.goal_round("goal-1", true);
    b.ask_approval("goal-1", "approval-1", "bash");
    b.ask_approval("goal-1", "approval-2", "bash");
    assert!(!b.owed.contains("goal-1"), "the window still owns the round");
    assert_eq!(b.approval("chat-1"), None, "and answers its cards itself");
    assert!(!b.can_decide("chat-1", true));
    b.runs.resolve_attention("approval-2", None); // answered in the window
    b.advance(ATTENDED_TURN_PROMPT_LIFETIME_MS - 1.0);
    assert!(b.heard.is_empty(), "29 minutes is not long enough");
    b.advance(1.0);
    assert_eq!(b.expired, ["approval:approval-1"], "only the unanswered card is denied");
    assert_eq!(b.heard, ["chat-1:approval"], "and the goal hears it once");
}

/// ts: a goal round on screen: a question past 30 minutes closes, its own sooner deadline doesn't count, and the round ending stops the clock
#[test]
fn a_round_on_screen_closes_its_question_and_stops_with_the_round() {
    let mut b = board();
    b.goal_round("goal-1", true);
    b.ask_question("goal-1", "q1", None);
    b.ask_question("goal-1", "q2", Some(b.iso(MINUTE)));
    b.advance(ATTENDED_TURN_PROMPT_LIFETIME_MS);
    assert_eq!(b.expired, ["question:q1"], "the agent's own one-minute question closes itself");
    assert_eq!(b.heard, ["chat-1:question"]);

    let mut ended = board();
    ended.goal_round("goal-1", true);
    ended.ask_approval("goal-1", "a1", "bash");
    ended.runs.publish("goal-1", "chat:done", &json!({"streamId": "goal-1"}));
    ended.advance(ATTENDED_TURN_PROMPT_LIFETIME_MS);
    assert!(ended.heard.is_empty(), "a round that ended has no card left to expire");
    assert!(ended.expired.is_empty(), "and nothing is denied");
}
