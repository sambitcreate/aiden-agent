//! port-of: main/services/chat-orchestration/run-core.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::child_chats::run_core::{
    ChatRunCore, ChatRunCoreServices, ChatRunDoneOutcome, ChatRunFailureReason, ChatRunMessage, ChatRunPendingRequests,
    ChatRunSnapshot, ChatRunWaitOutcome, PendingApprovalSummary, RunCoreError, RunMessageProjection, StreamState,
    StreamStatus, WatchEvent, WatchGuard,
};
use async_trait::async_trait;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

struct FakeRun {
    owner: String,
    chat_id: String,
    state: StreamState,
    question: bool,
    approval: Option<PendingApprovalSummary>,
}

type Watchers = Arc<Mutex<HashMap<String, Vec<(usize, Arc<dyn Fn(WatchEvent) + Send + Sync>)>>>>;

struct FakeServices {
    replies: HashMap<String, String>,
    runs: Mutex<HashMap<String, FakeRun>>,
    watchers: Watchers,
    next_watcher: AtomicUsize,
}

impl FakeServices {
    fn new(replies: HashMap<String, String>) -> Arc<Self> {
        Arc::new(Self {
            replies,
            runs: Mutex::new(HashMap::new()),
            watchers: Arc::new(Mutex::new(HashMap::new())),
            next_watcher: AtomicUsize::new(1),
        })
    }

    fn add(&self, owner: &str, chat_id: &str, run_id: &str, state: StreamState) {
        self.runs.lock().unwrap().insert(
            run_id.to_owned(),
            FakeRun { owner: owner.to_owned(), chat_id: chat_id.to_owned(), state, question: false, approval: None },
        );
    }

    fn set_state(&self, run_id: &str, state: StreamState) {
        self.runs.lock().unwrap().get_mut(run_id).unwrap().state = state;
        self.notify(run_id);
    }

    fn set_approval(&self, run_id: &str, approval: PendingApprovalSummary) {
        self.runs.lock().unwrap().get_mut(run_id).unwrap().approval = Some(approval);
        self.notify(run_id);
    }

    fn set_question(&self, run_id: &str, question: bool) {
        self.runs.lock().unwrap().get_mut(run_id).unwrap().question = question;
        self.notify(run_id);
    }

    fn notify(&self, run_id: &str) {
        let callbacks: Vec<_> = self
            .watchers
            .lock()
            .unwrap()
            .get(run_id)
            .map(|list| list.iter().map(|(_, cb)| cb.clone()).collect())
            .unwrap_or_default();
        for cb in callbacks {
            cb(WatchEvent::Change);
        }
    }

    fn watching(&self, run_id: &str) -> usize {
        self.watchers.lock().unwrap().get(run_id).map_or(0, Vec::len)
    }
}

#[async_trait]
impl ChatRunCoreServices for FakeServices {
    async fn messages_window(&self, chat_id: &str, _limit: usize) -> Result<Vec<RunMessageProjection>, RunCoreError> {
        Ok(match self.replies.get(chat_id) {
            Some(text) => vec![RunMessageProjection {
                id: format!("{chat_id}-reply"),
                role: "assistant".to_owned(),
                text: text.clone(),
                created_at: "2026-11-22T10:00:00.000Z".to_owned(),
                outcome_status: None,
            }],
            None => Vec::new(),
        })
    }

    fn stream_status(&self, owner: &str, run_id: &str) -> Result<StreamStatus, RunCoreError> {
        let map = self.runs.lock().unwrap();
        let run = map.get(run_id).filter(|r| r.owner == owner).ok_or_else(|| RunCoreError::new("unknown stream"))?;
        Ok(StreamStatus { chat_id: run.chat_id.clone(), state: run.state })
    }

    fn pending_approval(&self, owner: &str, run_id: &str) -> Option<PendingApprovalSummary> {
        let map = self.runs.lock().unwrap();
        map.get(run_id).filter(|r| r.owner == owner)?.approval.clone()
    }

    fn pending_question(&self, owner: &str, run_id: &str) -> bool {
        let map = self.runs.lock().unwrap();
        map.get(run_id).filter(|r| r.owner == owner).is_some_and(|r| r.question)
    }

    fn watch_stream(
        &self,
        owner: &str,
        run_id: &str,
        on_event: Arc<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<WatchGuard, RunCoreError> {
        let _ = self.stream_status(owner, run_id)?;
        let id = self.next_watcher.fetch_add(1, Ordering::SeqCst);
        self.watchers.lock().unwrap().entry(run_id.to_owned()).or_default().push((id, on_event));
        let watchers = self.watchers.clone();
        let run_key = run_id.to_owned();
        Ok(WatchGuard::new(move || {
            if let Some(list) = watchers.lock().unwrap().get_mut(&run_key) {
                list.retain(|(wid, _)| *wid != id);
            }
        }))
    }
}

fn core() -> Arc<ChatRunCore> {
    Arc::new(ChatRunCore::new(
        Arc::new(|| Box::pin(async { "Aiden on Studio".to_owned() })),
        Arc::new(|| "untracked".to_owned()),
    ))
}

/// ts: a run reaching a terminal state answers the wait with its reply
#[tokio::test]
async fn a_run_reaching_a_terminal_state_answers_the_wait_with_its_reply() {
    let mut replies = HashMap::new();
    replies.insert("chat-1".to_owned(), "All done.".to_owned());
    let fake = FakeServices::new(replies);
    fake.add("app-a", "chat-1", "run-1", StreamState::Streaming);
    let runs = core();

    let runs_c = runs.clone();
    let fake_c = fake.clone();
    let waiting = tokio::spawn(async move {
        runs_c
            .wait(fake_c.as_ref(), "app-a", "chat-1", "run-1", Duration::from_secs(60), CancellationToken::new())
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(fake.watching("run-1"), 1);
    fake.set_state("run-1", StreamState::Done);
    let outcome = waiting.await.unwrap();
    assert_eq!(
        outcome,
        ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::Done {
            chat_id: "chat-1".to_owned(),
            run_id: "run-1".to_owned(),
            outcome: ChatRunDoneOutcome::Completed,
            reply: Some(ChatRunMessage {
                id: "chat-1-reply".to_owned(),
                role: "assistant".to_owned(),
                text: "All done.".to_owned(),
                truncated: false,
                created_at: "2026-11-22T10:00:00.000Z".to_owned(),
                outcome: None,
            }),
        })
    );
    assert_eq!(fake.watching("run-1"), 0);
}

/// ts: waiting for the person answers the wait; text events alone do not
#[tokio::test]
async fn waiting_for_the_person_answers_the_wait_text_events_alone_do_not() {
    let fake = FakeServices::new(HashMap::new());
    fake.add("app-a", "chat-1", "run-1", StreamState::Streaming);
    let runs = core();

    let runs_c = runs.clone();
    let fake_c = fake.clone();
    let waiting = tokio::spawn(async move {
        runs_c
            .wait(fake_c.as_ref(), "app-a", "chat-1", "run-1", Duration::from_secs(60), CancellationToken::new())
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    fake.notify("run-1");
    tokio::time::sleep(Duration::from_millis(10)).await;
    fake.set_approval(
        "run-1",
        PendingApprovalSummary {
            tool_name: "bash".to_owned(),
            summary: "Run tests".to_owned(),
            expires_at: "2026-11-22T10:05:00.000Z".to_owned(),
        },
    );
    let outcome = waiting.await.unwrap();
    assert_eq!(
        outcome,
        ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::WaitingForApproval {
            chat_id: "chat-1".to_owned(),
            run_id: "run-1".to_owned(),
            approve_in: "Aiden on Studio".to_owned(),
            approval: Some(PendingApprovalSummary {
                tool_name: "bash".to_owned(),
                summary: "Run tests".to_owned(),
                expires_at: "2026-11-22T10:05:00.000Z".to_owned(),
            }),
        })
    );
}

/// ts: a timeout answers running and leaves the run running
#[tokio::test]
async fn a_timeout_answers_running_and_leaves_the_run_running() {
    let fake = FakeServices::new(HashMap::new());
    fake.add("app-a", "chat-1", "run-1", StreamState::Streaming);
    let runs = core();
    runs.track("app-a", "run-1");
    let outcome = runs
        .wait(fake.as_ref(), "app-a", "chat-1", "run-1", Duration::from_millis(20), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::Running {
            chat_id: "chat-1".to_owned(),
            run_id: "run-1".to_owned(),
        })
    );
    assert_eq!(fake.stream_status("app-a", "run-1").unwrap().state, StreamState::Streaming);
    assert_eq!(runs.live_runs(fake.as_ref(), "app-a"), 1);
    assert_eq!(fake.watching("run-1"), 0);
}

/// ts: aborting the caller's signal ends the wait; forgetting the owner closes it
#[tokio::test]
async fn aborting_the_callers_signal_ends_the_wait_forgetting_the_owner_closes_it() {
    let fake = FakeServices::new(HashMap::new());
    fake.add("app-a", "chat-1", "run-1", StreamState::Streaming);
    fake.add("app-a", "chat-1", "run-2", StreamState::Streaming);
    let runs = core();

    let token = CancellationToken::new();
    let t_abort = token.clone();
    let runs1 = runs.clone();
    let fake1 = fake.clone();
    let aborted = tokio::spawn(async move {
        runs1.wait(fake1.as_ref(), "app-a", "chat-1", "run-1", Duration::from_secs(60), t_abort).await.unwrap()
    });
    let runs2 = runs.clone();
    let fake2 = fake.clone();
    let closed = tokio::spawn(async move {
        runs2
            .wait(fake2.as_ref(), "app-a", "chat-1", "run-2", Duration::from_secs(60), CancellationToken::new())
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    token.cancel();
    assert_eq!(aborted.await.unwrap(), ChatRunWaitOutcome::Aborted);
    runs.forget("app-a");
    assert_eq!(closed.await.unwrap(), ChatRunWaitOutcome::Closed);
    assert_eq!(fake.watching("run-1") + fake.watching("run-2"), 0);
}

/// ts: a run in another chat or of another owner is untracked
#[tokio::test]
async fn a_run_in_another_chat_or_of_another_owner_is_untracked() {
    let fake = FakeServices::new(HashMap::new());
    fake.add("app-a", "chat-1", "run-1", StreamState::Streaming);
    let runs = core();
    assert_eq!(runs.snapshot(fake.as_ref(), "app-a", "chat-2", "run-1", true).await.unwrap_err().message, "untracked");
    assert_eq!(runs.snapshot(fake.as_ref(), "app-b", "chat-1", "run-1", true).await.unwrap_err().message, "untracked");
}

/// ts: more than two runs go at once, each wait answering its own run
#[tokio::test]
async fn more_than_two_runs_go_at_once_each_wait_answering_its_own_run() {
    let fake = FakeServices::new(HashMap::new());
    let runs = core();
    let ids = ["run-1", "run-2", "run-3", "run-4"];
    for id in ids {
        fake.add("chat:lead", &format!("chat-{id}"), id, StreamState::Streaming);
        runs.track("chat:lead", id);
    }
    assert_eq!(runs.live_runs(fake.as_ref(), "chat:lead"), 4);

    let handles: Vec<_> = ids
        .iter()
        .map(|&id| {
            let runs = runs.clone();
            let fake = fake.clone();
            tokio::spawn(async move {
                runs.wait(
                    fake.as_ref(),
                    "chat:lead",
                    &format!("chat-{id}"),
                    id,
                    Duration::from_secs(60),
                    CancellationToken::new(),
                )
                .await
                .unwrap()
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(10)).await;
    fake.set_state("run-3", StreamState::Error);
    fake.set_state("run-1", StreamState::Cancelled);
    fake.set_state("run-4", StreamState::Interrupted);
    fake.set_question("run-2", true);

    let mut outcomes = Vec::new();
    for h in handles {
        outcomes.push(h.await.unwrap());
    }
    assert_eq!(
        outcomes,
        vec![
            ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::Done {
                chat_id: "chat-run-1".to_owned(),
                run_id: "run-1".to_owned(),
                outcome: ChatRunDoneOutcome::Stopped,
                reply: None,
            }),
            ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::WaitingForInput {
                chat_id: "chat-run-2".to_owned(),
                run_id: "run-2".to_owned(),
                answer_in: "Aiden on Studio".to_owned(),
            }),
            ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::Failed {
                chat_id: "chat-run-3".to_owned(),
                run_id: "run-3".to_owned(),
                reason: ChatRunFailureReason::Error,
            }),
            ChatRunWaitOutcome::Snapshot(ChatRunSnapshot::Failed {
                chat_id: "chat-run-4".to_owned(),
                run_id: "run-4".to_owned(),
                reason: ChatRunFailureReason::Interrupted,
            }),
        ]
    );
    assert_eq!(runs.live_runs(fake.as_ref(), "chat:lead"), 1);
}

/// ts: a retried request joins the first; a failed one is not remembered
#[tokio::test]
async fn a_retried_request_joins_the_first_a_failed_one_is_not_remembered() {
    let runs = core();
    let started = Arc::new(AtomicUsize::new(0));
    let admitted = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = oneshot::channel::<String>();
    let rx = Arc::new(tokio::sync::Mutex::new(Some(rx)));

    let runs1 = runs.clone();
    let started1 = started.clone();
    let admitted1 = admitted.clone();
    let rx1 = rx.clone();
    let first = tokio::spawn(async move {
        runs1
            .request(
                "app-a",
                "req-1",
                || {
                    admitted1.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
                || async move {
                    started1.fetch_add(1, Ordering::SeqCst);
                    let receiver = rx1.lock().await.take().unwrap();
                    Ok(receiver.await.unwrap())
                },
            )
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(10)).await;

    let runs2 = runs.clone();
    let started2 = started.clone();
    let admitted2 = admitted.clone();
    let retry = tokio::spawn(async move {
        runs2
            .request(
                "app-a",
                "req-1",
                || {
                    admitted2.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
                || async move {
                    started2.fetch_add(1, Ordering::SeqCst);
                    Ok("unexpected".to_owned())
                },
            )
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(runs.pending_requests("app-a"), ChatRunPendingRequests { owner: 1, total: 1 });
    assert_eq!(runs.pending_requests("app-b"), ChatRunPendingRequests { owner: 0, total: 1 });

    tx.send("answer".to_owned()).unwrap();
    assert_eq!(first.await.unwrap(), "answer");
    assert_eq!(retry.await.unwrap(), "answer");
    assert_eq!(started.load(Ordering::SeqCst), 1);
    assert_eq!(admitted.load(Ordering::SeqCst), 1);

    let replayed = runs.request("app-a", "req-1", || Ok(()), || async { Ok("other".to_owned()) }).await.unwrap();
    assert_eq!(replayed, "answer");
    assert_eq!(runs.pending_requests("app-a"), ChatRunPendingRequests { owner: 0, total: 0 });

    assert!(
        runs.request::<String, _, _>("app-a", "req-2", || Ok(()), || async { Err("refused".to_owned()) })
            .await
            .unwrap_err()
            .contains("refused")
    );
    assert_eq!(
        runs.request("app-a", "req-2", || Ok(()), || async { Ok("second try".to_owned()) }).await.unwrap(),
        "second try"
    );

    assert!(
        runs.request::<String, _, _>(
            "app-a",
            "req-3",
            || Err("over the cap".to_owned()),
            || async {
                started.fetch_add(1, Ordering::SeqCst);
                Ok("no".to_owned())
            }
        )
        .await
        .unwrap_err()
        .contains("over the cap")
    );
    assert_eq!(started.load(Ordering::SeqCst), 1);

    runs.forget("app-a");
    assert_eq!(runs.request("app-a", "req-1", || Ok(()), || async { Ok("fresh".to_owned()) }).await.unwrap(), "fresh");
}
