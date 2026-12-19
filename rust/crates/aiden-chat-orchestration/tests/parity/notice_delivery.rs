//! port-of: main/services/follow-through/notice-delivery.test.ts

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::notice_delivery::{
    AgentNoticeOutcome, AgentNoticePost, AppendResult, MAX_WAKES_PER_CHAT_PER_HOUR, NoticeDelivery, NoticeDeliveryDeps,
    NoticeRunCandidate, NoticeRunTarget, QueueIntoRunResult, RecordReason, StartTurnResult, agent_notice_run,
};
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};
use async_trait::async_trait;
use tokio::sync::oneshot;

fn post_to(text: &str, wake: bool, chat_id: &str) -> AgentNoticePost {
    let notice =
        agent_notice(AgentNoticeSource::BackgroundJob, AgentNoticeTone::Failure, "Background job ended", text, false)
            .unwrap();
    AgentNoticePost {
        chat_id: chat_id.to_owned(),
        notice: aiden_json::parse(&serde_json::to_string(&notice).unwrap()).unwrap(),
        text: text.to_owned(),
        wake,
    }
}

fn post(text: &str) -> AgentNoticePost {
    post_to(text, true, "chat-1")
}

fn quiet_post(text: &str) -> AgentNoticePost {
    post_to(text, false, "chat-1")
}

type Answer<T> = Option<Box<dyn Fn() -> Option<T> + Send>>;

#[derive(Default)]
struct Chat {
    running: bool,
    /// A scheduled task's run holds the chat: it takes no input and blocks other turns.
    scheduled_run: bool,
    /// The scheduled task's run that holds the chat; a new one gets a new id.
    holder: usize,
    ids: usize,
    transcript: Vec<(String, &'static str)>,
    calls: Vec<&'static str>,
    idle_waiters: Vec<oneshot::Sender<()>>,
    run_waiters: Vec<oneshot::Sender<()>>,
    run_end_waiters: Vec<oneshot::Sender<bool>>,
    errors: Vec<String>,
    idle_at_once: bool,
    goal_active: bool,
    rounds: Vec<String>,
    queue_answer: Answer<Result<QueueIntoRunResult, String>>,
    start_answer: Answer<StartTurnResult>,
    append_answer: Answer<AppendResult>,
}

impl Chat {
    fn next_id(&mut self) -> String {
        self.ids += 1;
        format!("m{}", self.ids)
    }
}

/// A chat that is either running a turn (which takes queued input) or idle. Transcript order is
/// what the chat would show.
#[derive(Default)]
struct FakeChat {
    chat: Mutex<Chat>,
    now: AtomicU64,
}

impl FakeChat {
    fn new(running: bool, scheduled_run: bool) -> Arc<Self> {
        let chat = Self::default();
        {
            let mut state = chat.chat.lock().unwrap();
            state.running = running;
            state.scheduled_run = scheduled_run;
            state.holder = 1;
        }
        Arc::new(chat)
    }

    fn edit<T>(&self, edit: impl FnOnce(&mut Chat) -> T) -> T {
        edit(&mut self.chat.lock().unwrap())
    }

    fn calls(&self) -> Vec<&'static str> {
        self.edit(|chat| chat.calls.clone())
    }

    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|made| **made == call).count()
    }

    fn transcript(&self) -> Vec<(String, &'static str)> {
        self.edit(|chat| chat.transcript.clone())
    }

    fn finish_turn(&self) {
        self.edit(|chat| {
            chat.running = false;
            chat.idle_waiters.drain(..).for_each(|waiter| {
                waiter.send(()).ok();
            });
        });
    }

    fn finish_scheduled_run(&self) {
        self.edit(|chat| {
            chat.scheduled_run = false;
            chat.run_waiters.drain(..).for_each(|waiter| {
                waiter.send(()).ok();
            });
            chat.run_end_waiters.drain(..).for_each(|waiter| {
                waiter.send(true).ok();
            });
        });
    }

    /// The long wait ran out with the scheduled run still holding the chat.
    fn run_wait_timed_out(&self) {
        self.edit(|chat| {
            chat.run_waiters.drain(..).for_each(|waiter| {
                waiter.send(()).ok();
            })
        });
    }

    /// The day-long wait ran out too, the scheduled run still holding the chat.
    fn run_end_wait_timed_out(&self) {
        self.edit(|chat| {
            chat.run_end_waiters.drain(..).for_each(|waiter| {
                waiter.send(false).ok();
            })
        });
    }

    /// Another scheduled task's run takes the chat.
    fn start_scheduled_run(&self) {
        self.edit(|chat| {
            chat.scheduled_run = true;
            chat.holder += 1;
        });
    }
}

#[async_trait]
impl NoticeDeliveryDeps for FakeChat {
    async fn queue_into_run(&self, post: &AgentNoticePost) -> Result<QueueIntoRunResult, String> {
        self.edit(|chat| {
            chat.calls.push("queue");
            if let Some(forced) = chat.queue_answer.as_ref().and_then(|answer| answer()) {
                return forced;
            }
            if chat.scheduled_run {
                return Ok(QueueIntoRunResult::Busy { holder: Some(format!("s-task-{}", chat.holder)) });
            }
            if !chat.running {
                return Ok(QueueIntoRunResult::NoRun);
            }
            chat.transcript.push((post.text.clone(), "queued"));
            Ok(QueueIntoRunResult::Queued { message_id: chat.next_id(), stream_id: None })
        })
    }

    async fn start_turn(&self, chat_id: &str, post: Option<&AgentNoticePost>) -> Result<StartTurnResult, String> {
        self.edit(|chat| {
            chat.calls.push(if post.is_some() { "start-with-notice" } else { "start" });
            if let Some(forced) = chat.start_answer.as_ref().and_then(|answer| answer()) {
                return Ok(forced);
            }
            if chat.running || chat.scheduled_run {
                return Ok(StartTurnResult::Busy);
            }
            chat.running = true;
            let stream_id = format!("s-{chat_id}-{}", chat.ids);
            let message_id = post.map(|post| {
                chat.transcript.push((post.text.clone(), "woke"));
                chat.next_id()
            });
            Ok(StartTurnResult::Started { stream_id, message_id })
        })
    }

    async fn start_goal_round(
        &self,
        chat_id: &str,
        post: Option<&AgentNoticePost>,
    ) -> Result<Option<StartTurnResult>, String> {
        Ok(self.edit(|chat| {
            chat.goal_active.then(|| {
                chat.rounds.push(post.map_or_else(|| "(saved)".to_owned(), |post| post.text.clone()));
                let round = chat.rounds.len();
                StartTurnResult::Started {
                    stream_id: format!("goal-{chat_id}-{round}"),
                    message_id: post.map(|_| format!("g{round}")),
                }
            })
        }))
    }

    async fn append(&self, post: &AgentNoticePost) -> Result<AppendResult, String> {
        Ok(self.edit(|chat| {
            chat.calls.push("append");
            if let Some(forced) = chat.append_answer.as_ref().and_then(|answer| answer()) {
                return forced;
            }
            if chat.running || chat.scheduled_run {
                return AppendResult::Busy;
            }
            chat.transcript.push((post.text.clone(), "recorded"));
            AppendResult::Appended { message_id: chat.next_id() }
        }))
    }

    async fn wait_for_idle(&self, _chat_id: &str) {
        let wait = self.edit(|chat| {
            chat.calls.push("wait");
            if chat.idle_at_once {
                return None;
            }
            let (done, wait) = oneshot::channel();
            chat.idle_waiters.push(done);
            Some(wait)
        });
        if let Some(wait) = wait {
            wait.await.unwrap();
        }
    }

    async fn wait_for_run_to_settle(&self, _chat_id: &str) {
        let wait = self.edit(|chat| {
            chat.calls.push("wait-run");
            let (done, wait) = oneshot::channel();
            chat.run_waiters.push(done);
            wait
        });
        wait.await.unwrap();
    }

    async fn wait_for_run_to_end(&self, _chat_id: &str) -> bool {
        let wait = self.edit(|chat| {
            chat.calls.push("wait-run-end");
            let (done, wait) = oneshot::channel();
            chat.run_end_waiters.push(done);
            wait
        });
        wait.await.unwrap()
    }

    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn on_error(&self, message: &str) {
        self.edit(|chat| chat.errors.push(message.to_owned()));
    }
}

fn delivery(chat: &Arc<FakeChat>) -> Arc<NoticeDelivery> {
    Arc::new(NoticeDelivery::new(Arc::clone(chat) as Arc<dyn NoticeDeliveryDeps>))
}

fn spawn(delivery: &Arc<NoticeDelivery>, post: AgentNoticePost) -> tokio::task::JoinHandle<AgentNoticeOutcome> {
    let delivery = Arc::clone(delivery);
    tokio::spawn(async move { delivery.post(post).await })
}

/// Lets every ready task run until it waits (`setImmediate`).
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

fn recorded(message_id: &str, reason: RecordReason) -> AgentNoticeOutcome {
    AgentNoticeOutcome::Recorded { message_id: message_id.to_owned(), reason }
}

fn entry(text: &str, via: &'static str) -> (String, &'static str) {
    (text.to_owned(), via)
}

/// ts: a running turn takes the notice as queued input instead of starting another turn
#[tokio::test]
async fn a_running_turn_takes_the_notice_as_queued_input() {
    let chat = FakeChat::new(true, false);
    let delivery = delivery(&chat);
    let outcome = delivery.post(post("npm test exited with code 1")).await;
    assert!(matches!(outcome, AgentNoticeOutcome::Queued { .. }), "{outcome:?}");
    assert_eq!(chat.transcript(), [entry("npm test exited with code 1", "queued")]);
    assert_eq!(delivery.wakes_left("chat-1"), MAX_WAKES_PER_CHAT_PER_HOUR, "queueing spends no wake");
}

/// ts: an idle chat is woken for news the agent must act on, and only recorded otherwise
#[tokio::test]
async fn an_idle_chat_is_woken_only_for_news_to_act_on() {
    let woke = FakeChat::new(false, false);
    let outcome = delivery(&woke).post(post("checks failed")).await;
    assert!(matches!(outcome, AgentNoticeOutcome::Woke { .. }), "{outcome:?}");
    assert_eq!(woke.transcript(), [entry("checks failed", "woke")]);
    assert!(woke.edit(|chat| chat.running));

    let quiet = FakeChat::new(false, false);
    assert_eq!(delivery(&quiet).post(quiet_post("checks passed")).await, recorded("m1", RecordReason::NotWaking));
    assert!(!quiet.edit(|chat| chat.running), "a notice that needs nothing never starts a turn");
}

/// ts: one chat may start six unattended turns an hour; later news is only recorded until the hour passes
#[tokio::test]
async fn a_chat_may_start_six_unattended_turns_an_hour() {
    let chat = FakeChat::new(false, false);
    chat.now.store(1_000, Ordering::SeqCst);
    let delivery = delivery(&chat);
    for index in 0..MAX_WAKES_PER_CHAT_PER_HOUR {
        let outcome = delivery.post(post(&format!("failure {index}"))).await;
        assert!(matches!(outcome, AgentNoticeOutcome::Woke { .. }), "{outcome:?}");
        chat.finish_turn();
        chat.now.fetch_add(60_000, Ordering::SeqCst);
    }
    let over_budget = delivery.post(post("one more failure")).await;
    assert!(
        matches!(over_budget, AgentNoticeOutcome::Recorded { reason: RecordReason::WakeBudget, .. }),
        "{over_budget:?}"
    );
    assert_eq!(chat.transcript().last().unwrap().1, "recorded");

    let other = delivery.post(post_to("another chat", true, "chat-2")).await;
    assert!(matches!(other, AgentNoticeOutcome::Woke { .. }), "the budget is per chat: {other:?}");
    chat.finish_turn();

    chat.now.fetch_add(60 * 60_000, Ordering::SeqCst);
    assert_eq!(delivery.wakes_left("chat-1"), MAX_WAKES_PER_CHAT_PER_HOUR);
    assert!(matches!(delivery.post(post("next hour")).await, AgentNoticeOutcome::Woke { .. }));
}

/// ts: notices for one chat are delivered in the order they were posted
#[tokio::test]
async fn notices_for_one_chat_are_delivered_in_order() {
    let chat = FakeChat::new(false, false);
    let delivery = delivery(&chat);
    let (first, second, third) = tokio::join!(
        biased;
        delivery.post(post("first")),
        delivery.post(post("second")),
        delivery.post(quiet_post("third")),
    );
    assert!(matches!(first, AgentNoticeOutcome::Woke { .. }), "{first:?}");
    // The woken turn is running now, so the next notices join it in order.
    assert!(matches!(second, AgentNoticeOutcome::Queued { .. }), "{second:?}");
    assert!(matches!(third, AgentNoticeOutcome::Queued { .. }), "{third:?}");
    let texts: Vec<String> = chat.transcript().into_iter().map(|(text, _)| text).collect();
    assert_eq!(texts, ["first", "second", "third"]);
}

/// ts: a turn that ended just as the notice was saved is followed by a turn of its own
#[tokio::test]
async fn a_notice_saved_as_its_turn_ended_gets_its_own_turn() {
    let chat = FakeChat::new(false, false);
    chat.edit(|state| {
        state.queue_answer =
            Some(Box::new(|| Some(Ok(QueueIntoRunResult::Saved { message_id: "saved-1".to_owned() }))));
    });
    let outcome = delivery(&chat).post(post("dev server crashed")).await;
    assert!(matches!(&outcome, AgentNoticeOutcome::Woke { message_id, .. } if message_id == "saved-1"), "{outcome:?}");
    assert_eq!(chat.count("start"), 1, "the saved notice is answered without appending it again");
    assert_eq!(chat.count("start-with-notice"), 0);
    assert_eq!(chat.count("append"), 0);
}

/// ts: a saved notice that needs no answer is not woken
#[tokio::test]
async fn a_saved_notice_that_needs_no_answer_is_not_woken() {
    let chat = FakeChat::new(false, false);
    chat.edit(|state| {
        state.queue_answer =
            Some(Box::new(|| Some(Ok(QueueIntoRunResult::Saved { message_id: "saved-1".to_owned() }))));
    });
    let outcome = delivery(&chat).post(quiet_post("checks passed")).await;
    assert_eq!(outcome, recorded("saved-1", RecordReason::NotWaking));
    assert!(!chat.calls().iter().any(|call| call.starts_with("start")));
}

/// ts: when another turn holds the chat, delivery waits for it and then joins or wakes
#[tokio::test]
async fn delivery_waits_for_another_turn_then_wakes() {
    let chat = FakeChat::new(false, false);
    chat.edit(|state| state.start_answer = Some(Box::new(|| Some(StartTurnResult::Busy))));
    let pending = spawn(&delivery(&chat), post("failure"));
    settle().await;
    assert_eq!(chat.calls(), ["queue", "start-with-notice", "wait"]);
    chat.edit(|state| state.start_answer = None);
    chat.finish_turn();
    let outcome = pending.await.unwrap();
    assert!(matches!(outcome, AgentNoticeOutcome::Woke { .. }), "{outcome:?}");
    assert_eq!(chat.transcript(), [entry("failure", "woke")]);
}

/// ts: a scheduled task's run in the chat never takes a notice; once it settles the chat's own turn answers it
#[tokio::test]
async fn a_scheduled_run_never_takes_a_notice() {
    let chat = FakeChat::new(false, true);
    let pending = spawn(&delivery(&chat), post("“Run tests” finished"));
    settle().await;
    assert!(chat.transcript().is_empty(), "nothing lands in the scheduled run");
    assert_eq!(chat.calls(), ["queue", "wait-run"]);
    chat.finish_scheduled_run();
    let outcome = pending.await.unwrap();
    assert!(matches!(outcome, AgentNoticeOutcome::Woke { .. }), "{outcome:?}");
    assert_eq!(chat.transcript(), [entry("“Run tests” finished", "woke")]);

    let quiet = FakeChat::new(false, true);
    let pending = spawn(&delivery(&quiet), quiet_post("checks passed"));
    settle().await;
    assert!(quiet.transcript().is_empty());
    quiet.finish_scheduled_run();
    assert!(matches!(pending.await.unwrap(), AgentNoticeOutcome::Recorded { .. }));
    assert_eq!(quiet.transcript(), [entry("checks passed", "recorded")]);
}

/// ts: a notice outlasts another feature's run that holds the chat past the long wait, and is recorded once that run settles
#[tokio::test]
async fn a_notice_outlasts_a_long_run_and_is_recorded_when_it_settles() {
    let chat = FakeChat::new(false, true);
    let delivery = delivery(&chat);
    let pending = spawn(&delivery, post("checks failed"));
    settle().await;
    assert!(!delivery.has_pending("chat-1"), "a goal is not held back while the other run keeps the chat busy");
    // The long wait ends with the scheduled run still holding the chat.
    chat.run_wait_timed_out();
    settle().await;
    assert!(!pending.is_finished(), "the notice is neither dropped nor recorded while that run holds the chat");
    assert!(chat.transcript().is_empty());
    assert!(!delivery.has_pending("chat-1"), "and still doesn't hold a goal back");
    assert_eq!(chat.count("append"), 0, "nothing tries to save into the held chat");
    chat.finish_scheduled_run();
    let outcome = pending.await.unwrap();
    assert!(
        matches!(outcome, AgentNoticeOutcome::Recorded { reason: RecordReason::WakeUnavailable, .. }),
        "{outcome:?}"
    );
    assert_eq!(chat.transcript(), [entry("checks failed", "recorded")], "recorded, not woken: the news is hours old");
    assert_eq!(chat.count("wait-run"), 1, "the long wait runs once");
    assert!(!delivery.has_pending("chat-1"));
}

/// ts: behind a run that never ends, only the first notice waits the day out; later ones are dropped at once, and a new run is waited on again
#[tokio::test]
async fn behind_an_endless_run_only_the_first_notice_waits() {
    let chat = FakeChat::new(false, true);
    // Recording's own short waits for the chat return at once: the run never ends.
    chat.edit(|state| state.idle_at_once = true);
    let delivery = delivery(&chat);
    let first = spawn(&delivery, post("checks failed"));
    settle().await;
    let later = [spawn(&delivery, quiet_post("checks passed")), spawn(&delivery, post("review requested"))];
    settle().await;
    chat.run_wait_timed_out();
    settle().await;
    chat.run_end_wait_timed_out();
    let outcome = first.await.unwrap();
    assert!(
        matches!(outcome, AgentNoticeOutcome::Dropped { gone: false, .. }),
        "not gone: the chat is still there: {outcome:?}"
    );
    // No further waits: each later notice is settled without anyone finishing a wait.
    for notice in later {
        assert!(matches!(notice.await.unwrap(), AgentNoticeOutcome::Dropped { .. }));
    }
    assert_eq!(chat.count("wait-run"), 1, "the 30-minute wait ran once for that run");
    assert_eq!(chat.count("wait-run-end"), 1, "and the day-long wait once");
    assert_eq!(chat.edit(|state| state.errors.len()), 1, "reported once for that run");
    assert!(chat.transcript().is_empty());

    // That run ends and another takes the chat: a notice waits on the new one again.
    chat.finish_scheduled_run();
    chat.start_scheduled_run();
    let fresh = spawn(&delivery, post("checks failed again"));
    settle().await;
    assert_eq!(chat.count("wait-run"), 2);
    chat.finish_scheduled_run();
    assert!(matches!(fresh.await.unwrap(), AgentNoticeOutcome::Woke { .. }));
}

/// ts: a notice that waited out another run and then can't be saved is dropped and reported, not taken for a deleted chat
#[tokio::test]
async fn a_notice_that_cannot_be_saved_after_its_wait_is_reported() {
    let chat = FakeChat::new(false, true);
    chat.edit(|state| {
        state.append_answer = Some(Box::new(|| Some(AppendResult::Failed { reason: "disk full".to_owned() })));
    });
    let pending = spawn(&delivery(&chat), post("checks failed"));
    settle().await;
    chat.run_wait_timed_out();
    settle().await;
    // The run ends within the day; saving the notice then fails.
    chat.finish_scheduled_run();
    assert_eq!(pending.await.unwrap(), AgentNoticeOutcome::Dropped { reason: "disk full".to_owned(), gone: false });
    let errors = chat.edit(|state| state.errors.clone());
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("disk full"), "{errors:?}");
}

/// ts: a notice joins only the chat's own running turn, never a run another feature owns
#[test]
fn a_notice_joins_only_the_chats_own_running_turn() {
    let own = NoticeRunCandidate { chat_id: "chat-1".to_owned(), cancel_requested: false, chat_turn: true };
    let scheduled = NoticeRunCandidate { chat_turn: false, ..own.clone() };
    let stream = |id: &str| Some(NoticeRunTarget::Stream(id.to_owned()));
    assert_eq!(agent_notice_run([("s-own", &own)], "chat-1"), stream("s-own"));
    assert_eq!(
        agent_notice_run([("s-task", &scheduled)], "chat-1"),
        Some(NoticeRunTarget::BusyWith("s-task".to_owned()))
    );
    assert_eq!(agent_notice_run([("s-task", &scheduled), ("s-own", &own)], "chat-1"), stream("s-own"));
    let stopping = NoticeRunCandidate { cancel_requested: true, ..own.clone() };
    assert_eq!(agent_notice_run([("s-own", &stopping)], "chat-1"), None, "a stopping run takes nothing");
    let elsewhere = NoticeRunCandidate { chat_id: "chat-2".to_owned(), ..own };
    assert_eq!(agent_notice_run([("s-own", &elsewhere)], "chat-1"), None);
    assert_eq!(agent_notice_run([], "chat-1"), None);
}

/// ts: a chat that cannot take a follow-up turn still shows the notice
#[tokio::test]
async fn a_chat_that_cannot_take_a_turn_still_shows_the_notice() {
    let chat = FakeChat::new(false, false);
    chat.edit(|state| {
        state.start_answer = Some(Box::new(|| {
            Some(StartTurnResult::Unavailable { reason: "The chat has no model yet.".to_owned(), message_id: None })
        }));
    });
    let outcome = delivery(&chat).post(post("failure")).await;
    assert!(
        matches!(outcome, AgentNoticeOutcome::Recorded { reason: RecordReason::WakeUnavailable, .. }),
        "{outcome:?}"
    );
    assert_eq!(chat.transcript(), [entry("failure", "recorded")]);
}

/// ts: a turn that saved the notice before failing to start is not saved twice
#[tokio::test]
async fn a_notice_saved_before_a_failed_start_is_not_saved_twice() {
    let chat = FakeChat::new(false, false);
    chat.edit(|state| {
        state.start_answer = Some(Box::new(|| {
            Some(StartTurnResult::Unavailable { reason: "stopped".to_owned(), message_id: Some("m-saved".to_owned()) })
        }));
    });
    assert_eq!(delivery(&chat).post(post("failure")).await, recorded("m-saved", RecordReason::WakeUnavailable));
    assert_eq!(chat.count("append"), 0);
}

/// ts: a deleted chat drops the notice, and a throwing dependency never rejects the post
#[tokio::test]
async fn a_deleted_chat_drops_the_notice_and_a_failure_never_escapes() {
    let gone = FakeChat::new(false, false);
    gone.edit(|state| {
        state.append_answer =
            Some(Box::new(|| Some(AppendResult::Gone { reason: "The chat no longer exists.".to_owned() })));
    });
    // Marked gone: a retry never could deliver it, unlike a chat that stayed busy.
    assert_eq!(
        delivery(&gone).post(quiet_post("x")).await,
        AgentNoticeOutcome::Dropped { reason: "The chat no longer exists.".to_owned(), gone: true }
    );

    let broken = FakeChat::new(false, false);
    broken.edit(|state| state.queue_answer = Some(Box::new(|| Some(Err("store offline".to_owned())))));
    let delivery = delivery(&broken);
    assert_eq!(
        delivery.post(post("x")).await,
        AgentNoticeOutcome::Dropped { reason: "store offline".to_owned(), gone: false }
    );
    assert_eq!(broken.edit(|state| state.errors.len()), 1);
    // The chain recovers for the next notice.
    broken.edit(|state| state.queue_answer = None);
    assert!(matches!(delivery.post(post("y")).await, AgentNoticeOutcome::Woke { .. }));
}

/// ts: while the chat has an active goal, waking news starts a goal round that spends no wake budget
#[tokio::test]
async fn an_active_goal_answers_waking_news_without_spending_wakes() {
    let chat = FakeChat::new(false, false);
    chat.now.store(1_000, Ordering::SeqCst);
    chat.edit(|state| state.goal_active = true);
    let delivery = delivery(&chat);
    for index in 0..MAX_WAKES_PER_CHAT_PER_HOUR + 2 {
        let outcome = delivery.post(post(&format!("job {index} finished"))).await;
        assert!(matches!(outcome, AgentNoticeOutcome::Woke { .. }), "notice {index}: {outcome:?}");
        chat.now.fetch_add(60_000, Ordering::SeqCst);
    }
    let rounds = || chat.edit(|state| state.rounds.clone());
    assert_eq!(rounds().len(), MAX_WAKES_PER_CHAT_PER_HOUR + 2, "no hourly limit on rounds the goal owns");
    assert_eq!(delivery.wakes_left("chat-1"), MAX_WAKES_PER_CHAT_PER_HOUR);
    assert_eq!(chat.count("start-with-notice"), 0, "no unattended turn while the goal is active");

    // A notice that needs no answer is only recorded, goal or not.
    assert!(matches!(delivery.post(quiet_post("checks passed")).await, AgentNoticeOutcome::Recorded { .. }));
    assert_eq!(rounds().len(), MAX_WAKES_PER_CHAT_PER_HOUR + 2);

    // A notice saved as a run ended is answered by a goal round too.
    chat.edit(|state| {
        state.queue_answer =
            Some(Box::new(|| Some(Ok(QueueIntoRunResult::Saved { message_id: "saved-1".to_owned() }))));
    });
    let saved = delivery.post(post("dev server crashed")).await;
    assert_eq!(
        saved,
        AgentNoticeOutcome::Woke {
            message_id: "saved-1".to_owned(),
            stream_id: format!("goal-chat-1-{}", rounds().len())
        }
    );
    assert_eq!(rounds().last().unwrap(), "(saved)");
    chat.edit(|state| state.queue_answer = None);

    // Without a goal, the unattended wake and its budget apply again.
    chat.edit(|state| state.goal_active = false);
    assert!(matches!(delivery.post(post("after the goal")).await, AgentNoticeOutcome::Woke { .. }));
    assert_eq!(delivery.wakes_left("chat-1"), MAX_WAKES_PER_CHAT_PER_HOUR - 1);
}
