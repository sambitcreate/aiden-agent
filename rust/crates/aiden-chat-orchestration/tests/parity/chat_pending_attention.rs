//! port-of: main/handlers/chat-pending-attention.test.ts
//!
//! The handler's dependencies become the real [`HostRunRegistry`] (the TS fixture builds the real
//! class), the real [`DetachedPromptLog`] and the real interrupted-wait store. The IPC handler's
//! `chats:pendingAttention(ids)` is [`parse_pending_attention_ids`] followed by
//! [`pending_attention_for_chats`]; `chats:dismissDetachedAttention` is
//! [`dismiss_detached_attention`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunPromptResolution, HostRunRegistry};
use aiden_chat_orchestration::interrupted_wait::{
    InterruptedWait, InterruptedWaitDatabase, InterruptedWaitPersistence, InterruptedWaitStore, empty_interrupted_waits,
};
use aiden_chat_orchestration::pending_attention::{
    CHAT_PENDING_ATTENTION_MAX_IDS, CHAT_PENDING_ATTENTION_SUMMARY_MAX, ChatPendingAttention, ChatPendingAttentionKind,
    ChatPendingAttentionSources, DetachedPrompt, DetachedPromptLog, GoalNeedsYou, InterruptedRunSource,
    InterruptedRunWaits, LiveRunAttention, PendingAttentionRecorder, ShortCircuitedPrompt,
    clip_pending_attention_summary, dismiss_detached_attention_request, is_local_chat_owner_id, live_run_attention,
    parse_pending_attention_ids, pending_attention_for_chats, read_interrupted_run_waits,
};
use aiden_composer_core::ask_user_question::parse_ask_user_questions;
use aiden_json::{Value, json};

const T0: f64 = 1_792_432_800_000.0;

fn question() -> Value {
    json!({
        "question": "Which branch should I target?",
        "header": "Branch",
        "multiSelect": false,
        "options": [
            { "label": "main", "description": "The default branch." },
            { "label": "release", "description": "The release branch." },
        ],
    })
}

fn approval(approval_id: &str, summary: &str) -> Value {
    json!({ "approvalId": approval_id, "summary": summary, "toolCallId": "call-a", "toolName": "run_command" })
}

fn questionnaire(prompt_id: &str) -> Value {
    json!({ "version": 1, "promptId": prompt_id, "toolCallId": "call-q", "questions": [question()] })
}

struct Clock(Arc<Mutex<f64>>);

impl Clock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(T0)))
    }
    fn set(&self, now: f64) {
        *self.0.lock().unwrap() = now;
    }
    fn source(&self) -> Arc<dyn Fn() -> f64 + Send + Sync> {
        let now = Arc::clone(&self.0);
        Arc::new(move || *now.lock().unwrap())
    }
}

fn title(kind: ChatPendingAttentionKind) -> &'static str {
    kind.as_str()
}

struct Fixture {
    clock: Clock,
    registry: Arc<HostRunRegistry>,
    log: Arc<DetachedPromptLog>,
    chats: Mutex<Vec<String>>,
    interrupted: HashMap<String, InterruptedRunWaits>,
    goals: HashMap<String, GoalNeedsYou>,
    changes: Arc<AtomicUsize>,
    dismissals: Arc<AtomicUsize>,
}

impl Fixture {
    fn new(chats: &[&str]) -> Self {
        let clock = Clock::new();
        let registry = Arc::new(HostRunRegistry::new(clock.source()));
        Self {
            clock,
            registry,
            log: Arc::new(DetachedPromptLog::new()),
            chats: Mutex::new(chats.iter().map(|chat| (*chat).to_owned()).collect()),
            interrupted: HashMap::new(),
            goals: HashMap::new(),
            changes: Arc::default(),
            dismissals: Arc::default(),
        }
    }

    fn recorder(&self) -> PendingAttentionRecorder {
        // `createPendingAttentionRecorder`'s `onChange`: a short-circuited prompt tells the
        // renderer to reread; the handler's dismissal callback is `dismiss` below.
        let changes = Arc::clone(&self.changes);
        PendingAttentionRecorder::new(
            Arc::clone(&self.registry),
            Arc::clone(&self.log),
            self.clock.source(),
            Some(Arc::new(move || {
                changes.fetch_add(1, Ordering::SeqCst);
            })),
        )
    }

    /// `chats:dismissDetachedAttention(id)`: when rows were dropped, `onChange` reports it once.
    fn dismiss(&self, chat_id: &str) -> Result<bool, String> {
        let chats = self.chats.lock().unwrap().clone();
        let dropped = dismiss_detached_attention_request(
            Some(&json!(chat_id)),
            |id| chats.iter().any(|chat| chat == id),
            &self.log,
        )?;
        if dropped {
            self.dismissals.fetch_add(1, Ordering::SeqCst);
        }
        Ok(dropped)
    }

    fn pending(&self, ids: Result<Vec<String>, String>) -> Result<Vec<ChatPendingAttention>, String> {
        let requested = ids?;
        if requested.is_empty() {
            return Ok(Vec::new());
        }
        let chats = self.chats.lock().unwrap().clone();
        let interrupted = self.interrupted.clone();
        let goals = self.goals.clone();
        Ok(pending_attention_for_chats(
            &requested,
            |id| chats.iter().any(|chat| chat == id),
            |chat_id| ChatPendingAttentionSources {
                runs: &self.registry,
                detached: &self.log,
                interrupted: interrupted.get(chat_id).cloned(),
                goal: goals.get(chat_id).cloned(),
            },
        ))
    }

    fn pending_ids(&self, ids: &[&str]) -> Result<Vec<ChatPendingAttention>, String> {
        self.pending(parse_pending_attention_ids(Some(&json!(ids))))
    }
}

/// A deterministic interruption store over an in-memory database.
struct MemoryPersistence {
    database: Mutex<InterruptedWaitDatabase>,
    reads: Arc<AtomicUsize>,
}

impl InterruptedWaitPersistence for MemoryPersistence {
    fn load(&self) -> InterruptedWaitDatabase {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.database.lock().unwrap().clone()
    }

    fn update(&self, mutation: &mut dyn FnMut(&mut InterruptedWaitDatabase)) {
        let mut database = self.database.lock().unwrap();
        mutation(&mut database);
    }
}

fn memory_waits(
    now: impl Fn() -> f64 + Send + Sync + 'static,
    reads: Arc<AtomicUsize>,
) -> InterruptedWaitStore<MemoryPersistence, impl Fn() -> f64 + Send + Sync> {
    InterruptedWaitStore::new(MemoryPersistence { database: Mutex::new(empty_interrupted_waits()), reads }, now)
}

struct Operations {
    initialize: Arc<Mutex<Result<(), String>>>,
    initialized: Arc<AtomicUsize>,
    by_chat: HashMap<String, Vec<f64>>,
}

impl InterruptedRunSource for Operations {
    fn initialize(&self) -> Result<(), String> {
        self.initialized.fetch_add(1, Ordering::SeqCst);
        self.initialize.lock().unwrap().clone()
    }

    fn latest_interrupted_run_started_at(&self, chat_id: &str) -> Result<Option<f64>, String> {
        Ok(self.by_chat.get(chat_id).and_then(|runs| runs.last().copied()))
    }
}

fn wait_approval(wait_id: &str, asked_at: f64, summary: &str) -> InterruptedWait {
    InterruptedWait::Approval { wait_id: wait_id.to_owned(), asked_at, summary: summary.to_owned() }
}

fn wait_question(wait_id: &str, asked_at: f64) -> InterruptedWait {
    let questions = parse_ask_user_questions(&json!([question()])).unwrap();
    InterruptedWait::Question { wait_id: wait_id.to_owned(), asked_at, questions }
}

/// ts: a live approval reports its summary, when it was raised, and when its run started
#[test]
fn a_live_approval_reports_its_summary_and_times() {
    let fixture = Fixture::new(&["chat-a", "chat-b"]);
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    fixture.clock.set(T0 + 5_000.0);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run npm test"));
    fixture.clock.set(T0 + 9_000.0);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-2", "Delete the build folder"));

    let pending = fixture.pending_ids(&["chat-a", "chat-b"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chat_id, "chat-a");
    assert_eq!(title(pending[0].kind), "approval");
    assert_eq!(pending[0].summary, "Run npm test");
    assert_eq!(pending[0].since, Some(T0 + 5_000.0));
    assert_eq!(pending[0].run_started_at, Some(T0));
    assert_eq!(pending[0].count, 2);
}

/// ts: an approval outranks a question, and the question shows once the approval is answered
#[test]
fn an_approval_outranks_a_question() {
    let fixture = Fixture::new(&["chat-a"]);
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Remote);
    fixture.clock.set(T0 + 1_000.0);
    fixture.registry.publish("run-a", "chat:questionnaire", &questionnaire("prompt-1"));
    fixture.clock.set(T0 + 2_000.0);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run npm test"));
    assert_eq!(title(fixture.pending_ids(&["chat-a"]).unwrap()[0].kind), "approval");

    fixture.registry.resolve_attention("approval-1", None);
    let pending = fixture.pending_ids(&["chat-a"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chat_id, "chat-a");
    assert_eq!(title(pending[0].kind), "question");
    assert_eq!(pending[0].summary, "Which branch should I target?");
    assert_eq!(pending[0].since, Some(T0 + 1_000.0));
    assert_eq!(pending[0].run_started_at, Some(T0));
    assert_eq!(pending[0].count, 1);
}

/// ts: a long command is cut to 200 characters on one line
#[test]
fn a_long_command_is_cut_to_200_characters_on_one_line() {
    let fixture = Fixture::new(&["chat-a"]);
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    let command = format!("git commit -m \"{}\"\n  && {}", "x".repeat(150), "y".repeat(150));
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", &command));

    let pending = fixture.pending_ids(&["chat-a"]).unwrap();
    let summary = &pending[0].summary;
    assert_eq!(summary.chars().count(), 200);
    assert!(summary.starts_with("git commit -m \"xxx"));
    assert!(summary.ends_with('\u{2026}'));
    assert!(!summary.contains('\n'));
    assert_eq!(CHAT_PENDING_ATTENTION_SUMMARY_MAX, 200);
}

/// ts: a run with nothing to answer reports when it started; a finished one reports nothing
#[test]
fn a_run_with_nothing_to_answer_reports_when_it_started() {
    let fixture = Fixture::new(&["chat-a"]);
    fixture.clock.set(T0 + 3_000.0);
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Headless);
    let pending = fixture.pending_ids(&["chat-a"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chat_id, "chat-a");
    assert_eq!(title(pending[0].kind), "working");
    assert_eq!(pending[0].summary, "");
    assert_eq!(pending[0].run_started_at, Some(T0 + 3_000.0));
    assert_eq!(pending[0].count, 0);

    fixture.registry.publish("run-a", "chat:done", &json!({}));
    assert!(fixture.pending_ids(&["chat-a"]).unwrap().is_empty());
}

/// ts: prompts a window left behind stay as Unavailable until the chat runs again
#[test]
fn prompts_a_window_left_behind_stay_unavailable_until_the_chat_runs_again() {
    let fixture = Fixture::new(&["chat-a"]);
    let recorder = fixture.recorder();
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    fixture.clock.set(T0 + 4_000.0);
    fixture.registry.publish("run-a", "chat:questionnaire", &questionnaire("prompt-1"));
    fixture.clock.set(T0 + 6_000.0);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run npm test"));

    recorder.run_detached("run-a");
    fixture.registry.resolve_attention("prompt-1", None);
    fixture.registry.resolve_attention("approval-1", None);
    let unavailable = ChatPendingAttention {
        chat_id: "chat-a".to_owned(),
        kind: ChatPendingAttentionKind::Detached,
        summary: "Which branch should I target?".to_owned(),
        since: Some(T0 + 4_000.0),
        run_started_at: Some(T0),
        count: 2,
    };
    assert_eq!(fixture.pending_ids(&["chat-a"]).unwrap(), vec![unavailable.clone()]);
    fixture.registry.publish("run-a", "chat:done", &json!({}));
    assert_eq!(fixture.pending_ids(&["chat-a"]).unwrap(), vec![unavailable]);

    fixture.clock.set(T0 + 60_000.0);
    recorder.run_began("chat-a");
    fixture.registry.begin("run-b", "chat-a", HostRunOrigin::Renderer);
    let pending = fixture.pending_ids(&["chat-a"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(title(pending[0].kind), "working");
    assert_eq!(pending[0].run_started_at, Some(T0 + 60_000.0));
    assert_eq!(pending[0].count, 0);

    fixture.registry.publish("run-b", "chat:approval", &approval("approval-2", "Run npm test"));
    recorder.run_detached("run-b");
    fixture.registry.resolve_attention("approval-2", None);
    fixture.registry.publish("run-b", "chat:done", &json!({}));
    assert_eq!(title(fixture.pending_ids(&["chat-a"]).unwrap()[0].kind), "detached");
    assert!(fixture.dismiss("chat-a").unwrap());
    assert!(fixture.pending_ids(&["chat-a"]).unwrap().is_empty());
    assert_eq!(fixture.dismissals.load(Ordering::SeqCst), 1);
    assert!(!fixture.dismiss("chat-a").unwrap());
    assert_eq!(fixture.dismissals.load(Ordering::SeqCst), 1);
}

/// Rust-only: the card of a helper in the background waits on when the window leaves its run.
#[test]
fn a_prompt_that_still_waits_is_not_unavailable_when_the_window_leaves() {
    let fixture = Fixture::new(&["chat-a"]);
    let recorder = fixture.recorder().with_waiting(Arc::new(|id| id == "helper-card"));
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    fixture.registry.publish("run-a", "chat:approval", &approval("helper-card", "Send the mail"));
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run npm test"));
    recorder.run_detached("run-a");
    fixture.registry.resolve_attention("approval-1", None);
    fixture.registry.resolve_attention("helper-card", None);
    let left = fixture.pending_ids(&["chat-a"]).unwrap();
    let left = left.iter().find(|entry| title(entry.kind) == "detached").expect("the turn's own card is unavailable");
    assert_eq!((left.summary.as_str(), left.count), ("Run npm test", 1));
}

/// ts: a prompt the run raises after its window left shows as Unavailable from when it was refused
#[test]
fn a_prompt_raised_after_its_window_left_shows_as_unavailable() {
    let fixture = Fixture::new(&["chat-a"]);
    let recorder = fixture.recorder();
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    fixture.clock.set(T0 + 2_000.0);
    recorder.run_detached("run-a");
    assert_eq!(title(fixture.pending_ids(&["chat-a"]).unwrap()[0].kind), "working");

    fixture.clock.set(T0 + 30_000.0);
    recorder.prompt_short_circuited(
        "run-a",
        ShortCircuitedPrompt {
            id: "approval-late".to_owned(),
            r#type: "approval_required".to_owned(),
            payload: json!({ "summary": "Run   npm\n publish" }).as_object().cloned().unwrap(),
        },
    );
    fixture.clock.set(T0 + 31_000.0);
    recorder.prompt_short_circuited(
        "run-a",
        ShortCircuitedPrompt {
            id: "prompt-late".to_owned(),
            r#type: "question_required".to_owned(),
            payload: json!({ "questions": [question()] }).as_object().cloned().unwrap(),
        },
    );
    let pending = fixture.pending_ids(&["chat-a"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chat_id, "chat-a");
    assert_eq!(title(pending[0].kind), "detached");
    assert_eq!(pending[0].summary, "Run npm publish");
    assert_eq!(pending[0].since, Some(T0 + 30_000.0));
    assert_eq!(pending[0].run_started_at, Some(T0));
    assert_eq!(pending[0].count, 2);
    // Each refusal tells the renderer to reread, since no activity change will.
    assert_eq!(fixture.changes.load(Ordering::SeqCst), 2);

    // A run the registry never heard of leaves nothing behind.
    recorder.prompt_short_circuited(
        "run-unknown",
        ShortCircuitedPrompt {
            id: "x".to_owned(),
            r#type: "approval_required".to_owned(),
            payload: json!({ "summary": "x" }).as_object().cloned().unwrap(),
        },
    );
    assert_eq!(fixture.pending_ids(&["chat-a"]).unwrap()[0].count, 2);
    assert_eq!(fixture.changes.load(Ordering::SeqCst), 2);
}

/// ts: summaries drop control and bidirectional formatting characters
#[test]
fn summaries_drop_control_and_formatting_characters() {
    let fixture = Fixture::new(&["chat-a", "chat-b", "chat-c"]);
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    fixture.registry.publish(
        "run-a",
        "chat:approval",
        &approval("approval-1", "rm \u{202E}txt.exe\u{202C}\u{0007} -f\u{200B} now"),
    );
    assert_eq!(fixture.pending_ids(&["chat-a"]).unwrap()[0].summary, "rm txt.exe -f now");

    // Joiners shape emoji and scripts such as Persian, so they survive.
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    let scotland = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";
    let persian = "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}";
    fixture.registry.begin("run-b", "chat-b", HostRunOrigin::Renderer);
    let send = format!("Send {family} {scotland} {persian}");
    fixture.registry.publish("run-b", "chat:approval", &approval("approval-2", &send));
    assert_eq!(fixture.pending_ids(&["chat-b"]).unwrap()[0].summary, send);

    // Tag characters outside a flag hide text, so they go.
    let hidden = "\u{E0069}\u{E0067}\u{E006E}\u{E006F}\u{E0072}\u{E0065}";
    fixture.registry.begin("run-c", "chat-c", HostRunOrigin::Renderer);
    fixture.registry.publish(
        "run-c",
        "chat:approval",
        &approval("approval-3", &format!("Run{hidden} tests \u{1F3F4}\u{E0067} {scotland}")),
    );
    assert_eq!(fixture.pending_ids(&["chat-c"]).unwrap()[0].summary, format!("Run tests \u{1F3F4} {scotland}"));
}

/// ts: unknown chats are left out and malformed requests are refused
#[test]
fn unknown_chats_are_left_out_and_malformed_requests_are_refused() {
    let fixture = Fixture::new(&["chat-a"]);
    fixture.registry.begin("run-x", "chat-unlisted", HostRunOrigin::Renderer);
    fixture.registry.publish("run-x", "chat:approval", &approval("approval-x", "Run npm test"));
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);

    let chat_ids = |rows: &[ChatPendingAttention]| rows.iter().map(|row| row.chat_id.clone()).collect::<Vec<_>>();
    assert_eq!(chat_ids(&fixture.pending_ids(&["chat-unlisted", "chat-a", "chat-a"]).unwrap()), vec!["chat-a"]);
    assert!(fixture.pending_ids(&[]).unwrap().is_empty());
    assert_eq!(parse_pending_attention_ids(Some(&json!("chat-a"))).unwrap_err(), "Invalid chat identifiers.");
    assert_eq!(
        parse_pending_attention_ids(Some(&json!(["chat-a", "../etc"]))).unwrap_err(),
        "Invalid chat identifier."
    );
    assert_eq!(parse_pending_attention_ids(Some(&json!(["chat-a", 7]))).unwrap_err(), "Invalid chat identifier.");
    let many: Vec<String> = (0..=CHAT_PENDING_ATTENTION_MAX_IDS).map(|index| format!("chat-{index}")).collect();
    assert_eq!(parse_pending_attention_ids(Some(&json!(many))).unwrap_err(), "Too many chat identifiers.");
    assert_eq!(
        dismiss_detached_attention_request(Some(&json!({ "id": "chat-a" })), |id| id == "chat-a", &fixture.log)
            .unwrap_err(),
        "Invalid chat identifier."
    );
    assert!(is_local_chat_owner_id("chat-a"));
    assert!(!is_local_chat_owner_id("../etc"));
}

/// ts: only stored UUIDs can read and dismiss waits for a privacy-filtered id
#[test]
fn only_stored_uuids_can_read_and_dismiss_waits_for_a_privacy_filtered_id() {
    let saved = "d2492706-6417-42f1-974d-0c12a2fad0b4";
    let unknown = "550e8400-e29b-41d4-a716-2f612f622f63";
    let fixture = Fixture::new(&[saved]);
    let recorder = fixture.recorder();
    for (run, id) in [("run-1", saved), ("run-2", unknown)] {
        fixture.registry.begin(run, id, HostRunOrigin::Renderer);
        fixture.registry.publish(run, "chat:approval", &approval(run, "Run npm test"));
        recorder.run_detached(run);
        fixture.registry.resolve_attention(run, None);
        fixture.registry.publish(run, "chat:done", &json!({}));
    }
    let chat_ids = |rows: &[ChatPendingAttention]| rows.iter().map(|row| row.chat_id.clone()).collect::<Vec<_>>();
    assert_eq!(chat_ids(&fixture.pending_ids(&[saved, unknown]).unwrap()), vec![saved]);
    assert!(!fixture.dismiss(unknown).unwrap());
    assert_eq!(fixture.dismissals.load(Ordering::SeqCst), 0);
    assert!(fixture.dismiss(saved).unwrap());
    assert_eq!(fixture.dismissals.load(Ordering::SeqCst), 1);
    fixture.chats.lock().unwrap().push(unknown.to_owned());
    assert_eq!(chat_ids(&fixture.pending_ids(&[saved, unknown]).unwrap()), vec![unknown]);
}

/// ts: waits saved during a run a quit cut short come back as interrupted, oldest first
#[test]
fn waits_saved_during_a_run_a_quit_cut_short_come_back_as_interrupted() {
    let now = T0 + 120_000.0;
    let reads = Arc::new(AtomicUsize::new(0));
    let waits = memory_waits(move || now, Arc::clone(&reads));
    let initialize = Arc::new(Mutex::new(Ok(())));
    let initialized = Arc::new(AtomicUsize::new(0));
    let mut by_chat = HashMap::new();
    by_chat.insert("chat-a".to_owned(), vec![T0]);
    // A later run settled normally, so its older waits are not offered.
    by_chat.insert("chat-b".to_owned(), vec![T0, T0 + 50_000.0]);
    let operations = Operations { initialize, initialized: Arc::clone(&initialized), by_chat };
    waits.remember("chat-a", wait_approval("approval-1", T0 + 7_000.0, "Run npm test"));
    waits.remember("chat-a", wait_question("prompt-1", T0 + 9_000.0));
    // Asked before the interrupted run began: not part of it.
    waits.remember("chat-a", wait_approval("approval-0", T0 - 1_000.0, "Old"));
    waits.remember("chat-b", wait_approval("approval-b", T0 + 1_000.0, "Run make"));

    let mut fixture = Fixture::new(&["chat-a", "chat-b", "chat-c"]);
    // The Rust split reads the file once per request (`App::interrupted_run_waits` takes the one
    // snapshot a TS handler would take inside `readInterruptedRunWaits`).
    let snapshot = waits.snapshot();
    let found = read_interrupted_run_waits(
        &["chat-a".to_owned(), "chat-b".to_owned(), "chat-c".to_owned()],
        &snapshot,
        &operations,
        None,
    );
    // One read of the wait file however many chats hold waits.
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    fixture.interrupted = found;
    let pending = fixture.pending_ids(&["chat-a", "chat-b", "chat-c"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chat_id, "chat-a");
    assert_eq!(title(pending[0].kind), "interrupted");
    assert_eq!(pending[0].summary, "Run npm test");
    assert_eq!(pending[0].since, Some(T0 + 7_000.0));
    assert_eq!(pending[0].run_started_at, Some(T0));
    assert_eq!(pending[0].count, 2);
    assert_eq!(initialized.load(Ordering::SeqCst), 1);

    // Unreadable history hides the rows rather than failing the request, and says why.
    let failures = Arc::new(Mutex::new(Vec::new()));
    let broken_snapshot = waits.snapshot();
    let broken_operations = Operations {
        initialize: Arc::new(Mutex::new(Err("locked".to_owned()))),
        initialized: Arc::new(AtomicUsize::new(0)),
        by_chat: HashMap::new(),
    };
    let failures_for_read = Arc::clone(&failures);
    let broken = read_interrupted_run_waits(
        &["chat-a".to_owned()],
        &broken_snapshot,
        &broken_operations,
        Some(&move |error: &str| failures_for_read.lock().unwrap().push(error.to_owned())),
    );
    let mut broken_fixture = Fixture::new(&["chat-a"]);
    broken_fixture.interrupted = broken;
    assert!(broken_fixture.pending_ids(&["chat-a"]).unwrap().is_empty());
    assert_eq!(*failures.lock().unwrap(), vec!["locked".to_owned()]);
}

/// ts: a chat working again leaves the Interrupted shelf for Working
#[test]
fn a_chat_working_again_leaves_the_interrupted_shelf_for_working() {
    let mut fixture = Fixture::new(&["chat-a"]);
    fixture.interrupted.insert(
        "chat-a".to_owned(),
        InterruptedRunWaits {
            run_started_at: T0,
            waits: vec![wait_approval("approval-1", T0 + 7_000.0, "Run npm test")],
        },
    );
    assert_eq!(title(fixture.pending_ids(&["chat-a"]).unwrap()[0].kind), "interrupted");

    // The person sends again; the new run has nothing to answer yet.
    fixture.clock.set(T0 + 90_000.0);
    fixture.registry.begin("run-b", "chat-a", HostRunOrigin::Renderer);
    let pending = fixture.pending_ids(&["chat-a"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(title(pending[0].kind), "working");
    assert_eq!(pending[0].run_started_at, Some(T0 + 90_000.0));
    assert_eq!(pending[0].count, 0);
}

/// ts: a paired device reads a live run's start and oldest waiting ask, never this Mac's Unavailable rows
#[test]
fn a_paired_device_reads_a_live_runs_start_and_oldest_waiting_ask() {
    let fixture = Fixture::new(&["chat-a"]);
    let recorder = fixture.recorder();
    assert_eq!(live_run_attention("chat-a", &fixture.registry), None, "no live run reads as nothing");

    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    assert_eq!(
        live_run_attention("chat-a", &fixture.registry),
        Some(LiveRunAttention { run_started_at: Some(T0), ..LiveRunAttention::default() })
    );

    fixture.clock.set(T0 + 2_000.0);
    fixture.registry.publish("run-a", "chat:questionnaire", &questionnaire("prompt-1"));
    fixture.clock.set(T0 + 3_000.0);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run   npm\ntest"));
    assert_eq!(
        live_run_attention("chat-a", &fixture.registry),
        Some(LiveRunAttention {
            run_started_at: Some(T0),
            attention_since: Some(T0 + 3_000.0),
            summary: Some("Run npm test".to_owned()),
        })
    );

    // The window leaves: this Mac keeps an Unavailable row, a paired device sees a working run.
    recorder.run_detached("run-a");
    fixture.registry.resolve_attention("prompt-1", None);
    fixture.registry.resolve_attention("approval-1", None);
    assert_eq!(
        live_run_attention("chat-a", &fixture.registry),
        Some(LiveRunAttention { run_started_at: Some(T0), ..LiveRunAttention::default() })
    );

    fixture.registry.publish("run-a", "chat:done", &json!({}));
    assert_eq!(live_run_attention("chat-a", &fixture.registry), None);
}

/// ts: a goal at Needs you is a wait of its own, with its reason, until a round runs again
#[test]
fn a_goal_at_needs_you_is_a_wait_of_its_own() {
    let mut fixture = Fixture::new(&["chat-a", "chat-b"]);
    fixture.goals.insert(
        "chat-a".to_owned(),
        GoalNeedsYou { since: T0 - 60_000.0, reason: "Needs an API key to deploy".to_owned() },
    );
    let pending = fixture.pending_ids(&["chat-a", "chat-b"]).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].chat_id, "chat-a");
    assert_eq!(title(pending[0].kind), "goal");
    assert_eq!(pending[0].summary, "Needs an API key to deploy");
    assert_eq!(pending[0].since, Some(T0 - 60_000.0));
    assert_eq!(pending[0].count, 1);

    // A live approval in the chat outranks the goal's row.
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Headless);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run npm test"));
    assert_eq!(title(fixture.pending_ids(&["chat-a"]).unwrap()[0].kind), "approval");
}

/// The stored summary contract the Inbox rows rely on.
#[test]
fn the_summary_is_one_bounded_line() {
    assert_eq!(clip_pending_attention_summary(None, 200), "");
    assert_eq!(clip_pending_attention_summary(Some("a\n\tb"), 200), "a b");
    assert_eq!(clip_pending_attention_summary(Some("  padded  "), 200), "padded");
    let long = "z".repeat(250);
    assert_eq!(clip_pending_attention_summary(Some(&long), 200).chars().count(), 200);
}

/// The resolution the registry remembers names how a prompt settled.
#[test]
fn a_resolved_prompt_keeps_its_run_and_decision() {
    let fixture = Fixture::new(&["chat-a"]);
    fixture.registry.begin("run-a", "chat-a", HostRunOrigin::Renderer);
    fixture.registry.publish("run-a", "chat:approval", &approval("approval-1", "Run npm test"));
    fixture.registry.resolve_attention("approval-1", Some(HostRunPromptResolution::Approval { decision: "deny" }));
    assert_eq!(fixture.registry.run_for_prompt("approval-1").as_deref(), Some("run-a"));
    assert_eq!(
        fixture.registry.resolution("approval-1").map(|resolved| resolved.resolution),
        Some(HostRunPromptResolution::Approval { decision: "deny" })
    );
    assert_eq!(fixture.registry.pending_prompt("approval-1"), None);
}

/// The detached log keeps the newest ten prompts per chat and the newest 200 chats.
#[test]
fn the_detached_log_is_bounded() {
    let log = DetachedPromptLog::new();
    for index in 0..12 {
        log.record(DetachedPrompt {
            chat_id: "chat-a".to_owned(),
            prompt_id: format!("prompt-{index}"),
            kind: ChatPendingAttentionKind::Approval,
            summary: "s".to_owned(),
            since: index as f64,
            run_started_at: 0.0,
        });
    }
    assert_eq!(log.for_chat("chat-a").len(), 10);
    assert_eq!(log.for_chat("chat-a")[0].prompt_id, "prompt-2");
    assert_eq!(log.for_chat("chat-a")[9].prompt_id, "prompt-11");
}
