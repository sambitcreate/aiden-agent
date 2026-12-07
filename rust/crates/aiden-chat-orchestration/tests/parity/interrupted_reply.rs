//! port-of: main/services/interrupted-reply.test.ts

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_agent_runtime::effects::{EffectStore, Lane, OperationState, StartOperation};
use aiden_agent_runtime::interrupted::chat_reply_interrupted;
use aiden_chat_orchestration::interrupted_wait::{
    INTERRUPTED_WAIT_MAX_AGE_MS, InterruptedWait, InterruptedWaitDatabase, InterruptedWaitPersistence,
    InterruptedWaitStore, clip_interrupted_wait_summary, empty_interrupted_waits,
    format_recovered_ask_user_question_answers, interrupted_wait_settled, normalize_interrupted_waits,
};
use aiden_composer_core::ask_user_question::{AskUserQuestionAnswer, parse_ask_user_questions};
use aiden_core::FakeClock;
use aiden_json::{Value, json};

fn run(operation_id: &str, chat_id: &str, lane: Lane) -> StartOperation {
    StartOperation {
        operation_id: operation_id.to_owned(),
        run_id: format!("run-{operation_id}"),
        session_id: format!("session-{chat_id}"),
        chat_id: chat_id.to_owned(),
        lane,
        contribution_revision: 0,
    }
}

fn open_store(directory: &std::path::Path) -> EffectStore {
    let store = EffectStore::new(directory, Arc::new(FakeClock::new(1_000)));
    store.initialize().unwrap();
    store
}

/// ts: a reply still running at a crash is offered for resume on the next launch
#[test]
fn a_reply_still_running_at_a_crash_is_offered_for_resume_on_the_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let before = open_store(dir.path());
    before.start_operation(&run("done", "chat", Lane::Foreground)).unwrap();
    before.finish_operation("done", OperationState::Completed).unwrap();
    before.start_operation(&run("crashed", "chat", Lane::Foreground)).unwrap();
    assert!(!chat_reply_interrupted(&before, "chat"), "a running reply is not interrupted");

    let after = open_store(dir.path());
    assert!(chat_reply_interrupted(&after, "chat"));
    assert!(!chat_reply_interrupted(&after, "other-chat"));
}

/// ts: a quit offers resume, but a reply stopped or finished after it does not
#[test]
fn a_quit_offers_resume_but_a_reply_stopped_or_finished_after_it_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(dir.path());
    store.start_operation(&run("quit", "chat", Lane::Foreground)).unwrap();
    store.finish_operation("quit", OperationState::Interrupted).unwrap();
    assert!(chat_reply_interrupted(&store, "chat"));

    store.start_operation(&run("stopped", "chat", Lane::Foreground)).unwrap();
    store.finish_operation("stopped", OperationState::AppCancelled).unwrap();
    assert!(!chat_reply_interrupted(&store, "chat"));

    store.start_operation(&run("quit-again", "chat", Lane::Foreground)).unwrap();
    store.finish_operation("quit-again", OperationState::Interrupted).unwrap();
    store.start_operation(&run("resumed", "chat", Lane::Foreground)).unwrap();
    store.finish_operation("resumed", OperationState::Completed).unwrap();
    assert!(!chat_reply_interrupted(&store, "chat"));
}

/// ts: subagent runs under the chat do not decide whether its reply was interrupted
#[test]
fn subagent_runs_under_the_chat_do_not_decide_whether_its_reply_was_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(dir.path());
    store.start_operation(&run("parent", "chat", Lane::Foreground)).unwrap();
    store.finish_operation("parent", OperationState::Interrupted).unwrap();
    store.start_operation(&run("helper", "chat", Lane::Child)).unwrap();
    store.finish_operation("helper", OperationState::Completed).unwrap();
    assert!(chat_reply_interrupted(&store, "chat"));

    store.start_operation(&run("finished", "other", Lane::Foreground)).unwrap();
    store.finish_operation("finished", OperationState::Completed).unwrap();
    store.start_operation(&run("helper-crash", "other", Lane::Child)).unwrap();
    assert!(!chat_reply_interrupted(&open_store(dir.path()), "other"));
}

fn questions_value() -> Value {
    json!([
        {
            "question": "Which database should I use?",
            "header": "Database",
            "multiSelect": false,
            "options": [
                { "label": "Postgres", "description": "Relational." },
                { "label": "SQLite", "description": "Embedded." }
            ]
        },
        {
            "question": "Which checks should run?",
            "header": "Checks",
            "multiSelect": true,
            "options": [
                { "label": "Lint", "description": "Style." },
                { "label": "Tests", "description": "Behavior." }
            ]
        }
    ])
}

fn questions() -> Vec<aiden_composer_core::ask_user_question::AskUserQuestion> {
    parse_ask_user_questions(&questions_value()).unwrap()
}

struct FilePersistence {
    path: PathBuf,
}

impl InterruptedWaitPersistence for FilePersistence {
    fn load(&self) -> InterruptedWaitDatabase {
        let text = fs::read_to_string(&self.path).unwrap_or_default();
        let value: Option<Value> = aiden_json::parse(&text).ok();
        normalize_interrupted_waits(value.as_ref())
    }

    fn update(&self, mutation: &mut dyn FnMut(&mut InterruptedWaitDatabase)) {
        let mut database = self.load();
        mutation(&mut database);
        fs::write(&self.path, aiden_json::to_string(&database.to_value())).unwrap();
    }
}

fn open_waits(path: &std::path::Path, now: f64) -> InterruptedWaitStore<FilePersistence, impl Fn() -> f64> {
    InterruptedWaitStore::new(FilePersistence { path: path.to_path_buf() }, move || now)
}

/// ts: a question asked during the interrupted run is offered after a relaunch, and only that one
#[test]
fn a_question_asked_during_the_interrupted_run_is_offered_after_a_relaunch_and_only_that_one() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("interrupted-waits.json");
    let before = open_waits(&file, 5_000.0);
    before.remember(
        "chat",
        InterruptedWait::Question { wait_id: "q-1".into(), asked_at: 5_000.0, questions: questions() },
    );
    before.remember(
        "other-chat",
        InterruptedWait::Approval { wait_id: "a-1".into(), asked_at: 5_000.0, summary: "Run npm test".into() },
    );

    let after = open_waits(&file, 6_000.0);
    assert_eq!(
        after.for_run("chat", 4_000.0),
        [InterruptedWait::Question { wait_id: "q-1".into(), asked_at: 5_000.0, questions: questions() }]
    );
    assert_eq!(
        after.for_run("other-chat", 4_000.0),
        [InterruptedWait::Approval { wait_id: "a-1".into(), asked_at: 5_000.0, summary: "Run npm test".into() }]
    );
    // Asked during an earlier run, not the one that was cut short.
    assert!(after.for_run("chat", 5_001.0).is_empty());

    // Dismissing needs the chat the card belongs to.
    assert!(!after.forget("q-1", Some("other-chat")));
    assert_eq!(open_waits(&file, 6_000.0).for_run("chat", 4_000.0).len(), 1);
    // Answering it (or its card settling before the quit) removes it, and says so.
    assert!(after.forget("q-1", Some("chat")));
    assert!(!after.forget("q-1", Some("chat")));
    assert!(open_waits(&file, 6_000.0).for_run("chat", 4_000.0).is_empty());
    // Deleting a chat removes what it was waiting on.
    after.forget_chat("other-chat");
    assert!(open_waits(&file, 6_000.0).for_run("other-chat", 4_000.0).is_empty());
}

/// ts: a reply waiting on an approval and a question keeps both, question first, and week-old ones leave the disk
#[test]
fn a_reply_waiting_on_an_approval_and_a_question_keeps_both_question_first_and_week_old_ones_leave_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("interrupted-waits.json");
    let store = open_waits(&file, 5_000.0);
    store.remember(
        "chat",
        InterruptedWait::Approval { wait_id: "a-1".into(), asked_at: 4_900.0, summary: "Edit README.md".into() },
    );
    store.remember(
        "chat",
        InterruptedWait::Question { wait_id: "q-1".into(), asked_at: 5_000.0, questions: questions() },
    );
    let ids = |waits: Vec<InterruptedWait>| waits.into_iter().map(|wait| wait.wait_id().to_owned()).collect::<Vec<_>>();
    assert_eq!(ids(open_waits(&file, 5_200.0).for_run("chat", 0.0)), ["q-1", "a-1"]);
    // Settling one leaves the other.
    store.forget("q-1", Some("chat"));
    assert_eq!(ids(open_waits(&file, 5_200.0).for_run("chat", 0.0)), ["a-1"]);

    let week_later = open_waits(&file, 4_900.0 + INTERRUPTED_WAIT_MAX_AGE_MS + 1.0);
    assert!(week_later.for_run("chat", 0.0).is_empty());
    week_later.prune();
    assert!(!fs::read_to_string(&file).unwrap().contains("README"));
}

/// ts: a damaged saved card is dropped instead of being offered
#[test]
fn a_damaged_saved_card_is_dropped_instead_of_being_offered() {
    let normalized = normalize_interrupted_waits(Some(&json!({
        "version": 1,
        "waits": [
            { "kind": "question", "chatId": "chat", "waitId": "q-1", "askedAt": 1, "questions": [{ "question": "Only one option?", "header": "One", "options": [{ "label": "A", "description": "a" }] }] },
            { "kind": "approval", "chatId": "chat", "waitId": "a-1", "askedAt": "soon", "summary": "Run it" },
            { "kind": "approval", "chatId": "chat", "waitId": "a-2", "askedAt": 2, "summary": "Run it" }
        ]
    })));
    assert_eq!(normalized.waits.iter().map(|record| record.wait.wait_id()).collect::<Vec<_>>(), ["a-2"]);
    assert_eq!(normalize_interrupted_waits(Some(&json!("not json"))), empty_interrupted_waits());
    assert_eq!(clip_interrupted_wait_summary("Run\n  npm   test"), "Run npm test");
    assert_eq!(clip_interrupted_wait_summary(&"x".repeat(400)).chars().count(), 300);
}

/// ts: answers to a question from before a restart start a new turn that names each question
#[test]
fn answers_to_a_question_from_before_a_restart_start_a_new_turn_that_names_each_question() {
    let answers = [AskUserQuestionAnswer::Multi { question_index: 1, selected: vec!["Lint".into(), "Tests".into()] }];
    assert_eq!(
        format_recovered_ask_user_question_answers(&questions(), &answers),
        "Answering the question you asked before Aiden restarted:\n\n1. Which database should I use?\nAnswer: Skipped\n\n2. Which checks should run?\nAnswer: Lint, Tests"
    );
}

/// ts: only a card withdrawn while Aiden quits is kept for the next launch
#[test]
fn only_a_card_withdrawn_while_aiden_quits_is_kept_for_the_next_launch() {
    // The person answered, allowed, denied or closed it.
    assert!(interrupted_wait_settled(true, false, true));
    // It expired: the agent already went on without an answer.
    assert!(interrupted_wait_settled(false, true, true));
    // Stop, a closed window or a reloaded renderer: the reply goes on (or ends) without it.
    assert!(interrupted_wait_settled(false, false, false));
    // Quit: the reply is cut short while still waiting.
    assert!(!interrupted_wait_settled(false, false, true));
}
