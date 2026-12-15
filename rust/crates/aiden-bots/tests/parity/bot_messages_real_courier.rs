//! port-of: main/services/bot-messages/real-courier.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::messages::ledger::BotMessageEffectKind;
use aiden_bots::messages::real_courier::{RealCourierHarness, RealCourierOptions, RealGate, RealSessionStep};
use aiden_bots::messages::roster::BotRosterEntry;
use aiden_bots::messages::sessions::{BotReplyOutcome, BotSendInput, BotSessionError, BotSessionState};
use aiden_bots::messages::shared::BotMessageStatusOutcome;
use aiden_bots::messages::tool::{MessageBotTool, MessageBotToolCall, MessageBotToolDeps};
use aiden_json::Value;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    harness: Arc<RealCourierHarness>,
}

impl std::ops::Deref for Fixture {
    type Target = RealCourierHarness;
    fn deref(&self) -> &Self::Target {
        &self.harness
    }
}

fn fixture(responses: Vec<(&str, Vec<RealSessionStep>)>, options: RealCourierOptions) -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let harness =
        Arc::new(RealCourierHarness::new(temp.path().to_path_buf(), responses, options).expect("start real courier"));
    Fixture { _temp: temp, harness }
}

fn inode_of(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).expect("stat").ino()
}

fn sent_id(result: &aiden_bots::messages::courier::BotMessagePostResult) -> String {
    result.delivery_id().expect("sent").to_owned()
}

/// ts: a real busy target settles naturally and admits its saved request without a state-change wake
#[test]
fn a_real_busy_target_settles_naturally_and_admits_its_saved_request_without_a_state_change_wake() {
    let busy = Arc::new(RealGate::new());
    let f = fixture(
        vec![
            ("A", vec![RealSessionStep::reply("For person")]),
            ("B", vec![RealSessionStep::gated(&busy, "Person's result"), RealSessionStep::reply("Answer")]),
        ],
        RealCourierOptions::default(),
    );
    f.send_person("B", "person", "person").expect("send");
    assert_eq!(f.models_calls("B"), 1);
    f.post("A", "B");
    f.until(|| f.active_waits() == 1);
    assert_eq!(f.sends().len(), 0);
    busy.release();
    f.until(|| f.deliveries().len() == 1);
    assert_eq!(f.sends().len(), 2);
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

/// ts: a real busy reply recipient settles naturally and gets its saved reply
#[test]
fn a_real_busy_reply_recipient_settles_naturally_and_gets_its_saved_reply() {
    let busy = Arc::new(RealGate::new());
    let f = fixture(
        vec![
            (
                "A",
                vec![RealSessionStep::gated(&busy, "Initial person turn"), RealSessionStep::reply("Final for person")],
            ),
            ("B", vec![RealSessionStep::reply("B answer")]),
        ],
        RealCourierOptions::default(),
    );
    f.send_person("A", "person", "person").expect("send");
    assert_eq!(f.models_calls("A"), 1);
    f.post("A", "B");
    f.until(|| f.sends().len() == 1 && f.active_waits() == 1);
    assert_eq!(f.models_calls("A"), 1);
    busy.release();
    f.until(|| f.deliveries().len() == 1);
    assert_eq!(f.sends()[1].bot_id, "A");
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

/// ts: two senders share one busy-submission wait and drain through a real target naturally
#[test]
fn two_senders_share_one_busy_submission_wait_and_drain_through_a_real_target_naturally() {
    let busy = Arc::new(RealGate::new());
    let first = Arc::new(RealGate::new());
    let f = fixture(
        vec![
            ("A", vec![RealSessionStep::reply("A final")]),
            ("C", vec![RealSessionStep::reply("C final")]),
            (
                "B",
                vec![
                    RealSessionStep::gated(&busy, "Person result"),
                    RealSessionStep::gated(&first, "First Bot result"),
                    RealSessionStep::reply("Second Bot result"),
                ],
            ),
        ],
        RealCourierOptions::default(),
    );
    f.send_person("B", "person", "person").expect("send");
    assert_eq!(f.models_calls("B"), 1);
    let a = f.post("A", "B");
    let c = f.post("C", "B");
    assert_eq!(a.status(), "sent");
    assert_eq!(c.status(), "sent");
    f.until(|| f.counts().waits >= 1 && f.ledger().open().expect("open").len() == 2);
    assert_eq!(f.active_waits(), 1);
    busy.release();
    f.until(|| f.models_calls("B") == 2);
    first.release();
    f.until(|| f.deliveries().len() == 2);
    assert_eq!(f.sends().iter().filter(|send| send.bot_id == "B").count(), 2);
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

fn real_timers_become_quiescent(outcome: &str, read_delay_ms: u64) {
    let busy = Arc::new(RealGate::new());
    let expired = outcome == "expired";
    let f = fixture(
        vec![
            ("A", Vec::new()),
            (
                "B",
                vec![if expired {
                    RealSessionStep::gated(&busy, "Person result")
                } else {
                    RealSessionStep::reply("[SILENT]")
                }],
            ),
        ],
        RealCourierOptions { window_ms: expired.then_some(80), ..RealCourierOptions::default() },
    );
    f.slow_ledger_reads(read_delay_ms);
    if expired {
        f.send_person("B", "person", "person").expect("send");
        assert_eq!(f.models_calls("B"), 1);
    }
    let sent = f.post("A", "B");
    let delivery_id = sent_id(&sent);
    let expected = if expired { BotMessageStatusOutcome::Expired } else { BotMessageStatusOutcome::Silent };
    f.until(|| {
        f.ledger().get(&delivery_id).expect("get").and_then(|row| row.outcome).and_then(|outcome| outcome.status())
            == Some(expected)
            && f.ledger().open().expect("open").is_empty()
    });
    let inode = inode_of(&f.file());
    f.until(|| f.workers_stopped());
    let before = f.counts();
    // Nothing may write or call the ledger/timers from here on.
    f.advance(0);
    assert_eq!(f.counts(), before);
    assert_eq!(inode_of(&f.file()), inode);
    assert_eq!(f.active_waits(), 0);
    if expired {
        assert!(matches!(f.session().state_of("B"), BotSessionState::Running { .. }));
    }
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[test]
fn real_timers_and_ledger_operations_become_quiescent_after_expired() {
    real_timers_become_quiescent("expired", 0);
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[test]
fn real_timers_and_ledger_operations_become_quiescent_after_silent() {
    real_timers_become_quiescent("silent", 0);
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[test]
fn real_timers_and_ledger_operations_become_quiescent_after_expired_with_slow_ledger_reads() {
    real_timers_become_quiescent("expired", 30);
}

/// ts: real timers and ledger operations become quiescent after ${outcome}${reads}
#[test]
fn real_timers_and_ledger_operations_become_quiescent_after_silent_with_slow_ledger_reads() {
    real_timers_become_quiescent("silent", 30);
}

/// ts: real durable tool settlement collects its receipt before display pruning
#[test]
fn real_durable_tool_settlement_collects_its_receipt_before_display_pruning() {
    let f = fixture(
        vec![("A", vec![RealSessionStep::reply("Initial ended")]), ("B", vec![RealSessionStep::reply("[SILENT]")])],
        RealCourierOptions::default(),
    );
    let task_id = "41";
    f.session().hold_task(task_id);
    let post_harness = Arc::clone(&f.harness);
    let deps = MessageBotToolDeps::new(
        Arc::new(move |input| post_harness.post_input(input)),
        Arc::new(|| Ok(Vec::<BotRosterEntry>::new())),
    );
    let recorded: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let recorded_memo = Arc::clone(&recorded);
    let call = MessageBotToolCall {
        memo: Arc::new(move |_key, candidate: &Value| {
            *recorded_memo.lock().unwrap() = candidate.get("deliveryId").and_then(Value::as_str).map(str::to_owned);
            Ok(candidate.clone())
        }),
        run_request_ids: Arc::new(|| Ok(vec![None])),
        signal: None,
        task_id: Some(task_id.to_owned()),
    };
    let tool = MessageBotTool::new("A", deps, Some(call));
    let result =
        tool.execute(&aiden_json::json!({"bot": "B", "message": "private tool message"})).expect("tool execute");
    assert_eq!(result.details.get("status").and_then(Value::as_str), Some("sent"));
    let delivery_id = recorded.lock().unwrap().take().expect("delivery id");
    assert_eq!(f.ledger().receipt(&delivery_id).expect("receipt").expect("receipt").task_id.as_deref(), Some(task_id));
    let saved_text = std::fs::read_to_string(f.file()).expect("read ledger");
    let saved = aiden_json::parse(&saved_text).expect("parse ledger");
    let receipts = saved.get("receipts").cloned().unwrap_or(Value::Null);
    assert!(!aiden_json::to_string(&receipts).contains("private tool message"));
    f.until(|| {
        f.ledger()
            .get(&delivery_id)
            .expect("get")
            .is_some_and(|row| row.status == aiden_bots::messages::ledger::BotMessageDeliveryStatus::Answered)
    });
    assert!(
        f.ledger().receipt(&delivery_id).expect("receipt").is_some(),
        "unsettled tool remains replayable after the delivery settles"
    );
    f.session().release_task(task_id, true);
    f.until(|| f.ledger().receipt(&delivery_id).expect("receipt").is_none());
    assert!(f.ledger().get(&delivery_id).expect("get").is_some(), "display retention is independent");
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

/// ts: a real ConversationBusy admission race remains pending and wakes on the competing submission
#[test]
fn a_real_conversation_busy_admission_race_remains_pending_and_wakes_on_the_competing_submission() {
    let busy = Arc::new(RealGate::new());
    let f = fixture(
        vec![
            ("A", vec![RealSessionStep::reply("For person")]),
            (
                "B",
                vec![
                    RealSessionStep::reply("Ready"),
                    RealSessionStep::reply("competing tool step"),
                    RealSessionStep::reply("Person complete"),
                    RealSessionStep::reply("B answer"),
                ],
            ),
        ],
        RealCourierOptions::default(),
    );
    let admission_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let armed = Arc::new(AtomicBool::new(false));
    let armed_hook = Arc::clone(&armed);
    let errors_hook = Arc::clone(&admission_errors);
    let busy_hook = Arc::clone(&busy);
    f.session().set_send_hook(Some(Arc::new(
        move |service: &aiden_bots::messages::real_courier::RealSessionService, bot: &str, input: &BotSendInput| {
            if bot == "B" && armed_hook.swap(false, Ordering::SeqCst) {
                service.start_competing_turn(
                    "B",
                    "competing-person",
                    &busy_hook,
                    "winning person's action",
                    "Person complete",
                );
                errors_hook.lock().unwrap().push("ConversationBusy".to_owned());
                return Err(BotSessionError::conversation_busy("busy"));
            }
            service.runtime_send(bot, input)
        },
    )));
    // B has run before, so its earlier preparation installed the attended set.
    let warm = f.send_person("B", "warm up", "warm-up").expect("warm");
    assert_eq!(
        f.session().outcome_of(&warm.submission_id),
        Some(BotReplyOutcome::Completed { text: "Ready".to_owned() })
    );
    armed.store(true, Ordering::SeqCst);
    let sent = f.post("A", "B");
    let sent_id = sent_id(&sent);
    f.until(|| f.models_calls("B") == 2 && f.active_waits() == 1);
    assert_eq!(
        f.ledger().get(&sent_id).expect("get").expect("row").status,
        aiden_bots::messages::ledger::BotMessageDeliveryStatus::Delivered
    );
    assert_eq!(f.sends().len(), 0);
    busy.release();
    f.until(|| f.deliveries().len() == 1);
    assert_eq!(f.sends().len(), 2);
    assert_eq!(*admission_errors.lock().unwrap(), vec!["ConversationBusy".to_owned()]);
    assert_eq!(
        f.session().person_tool_executions(),
        vec!["winning person's action".to_owned()],
        "the person who wins admission keeps the attended inventory"
    );
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

fn real_unavailable_sender_keeps_reply(unavailable: &str) {
    let model_error = unavailable == "model_error";
    let f = fixture(
        vec![("A", Vec::new()), ("B", vec![RealSessionStep::reply("Saved answer")])],
        RealCourierOptions {
            resolve_model: Some(Arc::new(move |id: &str| {
                if id == "A" {
                    if model_error { Err("Sign-in expired".to_owned()) } else { Ok(None) }
                } else {
                    Ok(Some("faux-model".to_owned()))
                }
            })),
            ..RealCourierOptions::default()
        },
    );
    let accepted = f.post("A", "B");
    let accepted_id = sent_id(&accepted);
    f.until(|| f.ledger().open().expect("open").is_empty());
    let saved = f.session().status_entries("A");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].outcome, BotMessageStatusOutcome::RepliedWhilePaused);
    assert_eq!(saved[0].text.as_deref(), Some("Saved answer"));
    assert_eq!(f.models_calls("A"), 0);
    assert_eq!(f.sends().len(), 1);
    assert!(
        f.ledger()
            .get(&accepted_id)
            .expect("get")
            .expect("row")
            .effects
            .iter()
            .find(|effect| effect.kind == BotMessageEffectKind::Reply)
            .and_then(|effect| effect.acknowledged_at)
            .is_some()
    );
    f.until(|| f.workers_stopped());
    let counts = f.counts();
    f.advance(0);
    assert_eq!(f.counts(), counts);
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

/// ts: a real ${unavailable} sender keeps the saved reply and the courier becomes quiescent
#[test]
fn a_real_needs_model_sender_keeps_the_saved_reply_and_the_courier_becomes_quiescent() {
    real_unavailable_sender_keeps_reply("needs_model");
}

/// ts: a real ${unavailable} sender keeps the saved reply and the courier becomes quiescent
#[test]
fn a_real_model_error_sender_keeps_the_saved_reply_and_the_courier_becomes_quiescent() {
    real_unavailable_sender_keeps_reply("model_error");
}

fn real_reply_turn_preserves_answer(outcome: &str) {
    let stopped = outcome == "stopped";
    let reply_step = if stopped {
        RealSessionStep::blocking_tool()
    } else {
        RealSessionStep::failed("401 Unauthorized: invalid API key")
    };
    let f = fixture(
        vec![("A", vec![reply_step]), ("B", vec![RealSessionStep::reply("Saved target result")])],
        RealCourierOptions::default(),
    );
    f.post("A", "B");
    if stopped {
        f.until(|| f.session().blocking_tool_executions("A") == 1);
        f.session().stop("A");
    }
    f.until(|| f.ledger().open().expect("open").is_empty());
    let saved = f.session().status_entries("A");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].outcome, BotMessageStatusOutcome::RepliedWhilePaused);
    assert_eq!(saved[0].text.as_deref(), Some("Saved target result"));
    assert_eq!(f.models_calls("A"), 1);
    assert_eq!(f.sends().len(), 2);
    assert!(!f.deliveries().iter().any(|delivery| delivery.dedupe_key.ends_with(":final")));
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}

/// ts: a real ${outcome} reply turn preserves the received answer without a replacement turn
#[test]
fn a_real_failed_reply_turn_preserves_the_received_answer_without_a_replacement_turn() {
    real_reply_turn_preserves_answer("failed");
}

/// ts: a real ${outcome} reply turn preserves the received answer without a replacement turn
#[test]
fn a_real_stopped_reply_turn_preserves_the_received_answer_without_a_replacement_turn() {
    real_reply_turn_preserves_answer("stopped");
}

/// ts: a real spending refusal preserves the reply immediately without running the sender
#[test]
fn a_real_spending_refusal_preserves_the_reply_immediately_without_running_the_sender() {
    let f =
        fixture(
            vec![("A", Vec::new()), ("B", vec![RealSessionStep::reply("Saved budget result")])],
            RealCourierOptions {
                spending_refusal: Some(Arc::new(|id: &str| {
                    if id == "A" { Some("Monthly limit reached".to_owned()) } else { None }
                })),
                ..RealCourierOptions::default()
            },
        );
    let accepted = f.post("A", "B");
    let accepted_id = sent_id(&accepted);
    f.until(|| f.ledger().open().expect("open").is_empty());
    let rows = f.session().status_entries("A");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, BotMessageStatusOutcome::RepliedWhilePaused);
    assert_eq!(rows[0].text.as_deref(), Some("Saved budget result"));
    assert_eq!(f.models_calls("A"), 0);
    assert_eq!(f.sends().len(), 1);
    assert!(
        f.ledger()
            .get(&accepted_id)
            .expect("get")
            .expect("row")
            .effects
            .iter()
            .find(|effect| effect.kind == BotMessageEffectKind::Reply)
            .and_then(|effect| effect.acknowledged_at)
            .is_some()
    );
    assert_eq!(f.errors(), Vec::<String>::new());
    f.dispose();
}
