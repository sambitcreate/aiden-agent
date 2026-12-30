//! port-of: main/services/chat-orchestration/child-chats.test.ts
//!
//! A started chat whose turn left work running: its lead hears of the end once that work is over.
//! Real notices, deliveries and run registry; the jobs and the turns are fakes.

use aiden_chat_orchestration::child_chats::work_ledger::{
    ChildChatHelper, ChildChatWorkChange, ChildChatWorkLedger, ChildChatWorkPorts, WorkTask,
};
use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunRegistry, HostRunState, HostRunSummary};
use aiden_chat_orchestration::notice_delivery::{
    AgentNoticeOutcome, AgentNoticePost, AppendResult, MAX_WAKES_PER_CHAT_PER_HOUR, NoticeDelivery, NoticeDeliveryDeps,
    NoticesOnTheWay, QueueIntoRunResult, StartTurnResult,
};
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};
use aiden_subagents::background_runtime::{
    BackgroundLifecycleHooks, BackgroundManagementAction, BackgroundManagementRequest, BackgroundSubagentLifecycleV2,
    BackgroundSubagentNotices, BoxFuture, MemoryBackgroundSubagentStore, NoticePostOutcome, NoticePoster,
    SubagentNoticePayload,
};
use aiden_subagents::control_v2::SubagentControlChatScope;
use aiden_subagents::wire::SubagentRunStateV2;

use super::*;

#[path = "helper_run.rs"]
mod helper_run;

type WorkListener = Arc<dyn Fn(ChildChatWorkChange) + Send + Sync>;

#[derive(Clone)]
struct FakeJob {
    id: String,
    running: bool,
    stops_when_settled: bool,
}

/// Turns Aiden wakes: `followup-1`, `followup-2` … in the run registry.
struct Turns {
    runs: Arc<HostRunRegistry>,
    ids: AtomicUsize,
    down: bool,
}

#[async_trait]
impl NoticeDeliveryDeps for Turns {
    async fn queue_into_run(&self, _post: &AgentNoticePost) -> Result<QueueIntoRunResult, String> {
        Ok(QueueIntoRunResult::NoRun)
    }

    async fn start_turn(&self, chat_id: &str, _post: Option<&AgentNoticePost>) -> Result<StartTurnResult, String> {
        if self.down {
            return Ok(StartTurnResult::Unavailable { reason: "transient".to_owned(), message_id: None });
        }
        let id = self.ids.fetch_add(1, Ordering::SeqCst) + 1;
        let stream_id = format!("followup-{id}");
        self.runs.begin(&stream_id, chat_id, HostRunOrigin::Headless);
        Ok(StartTurnResult::Started { stream_id, message_id: Some(format!("msg-{id}")) })
    }

    async fn append(&self, _post: &AgentNoticePost) -> Result<AppendResult, String> {
        if self.down {
            return Ok(AppendResult::Failed { reason: "transient".to_owned() });
        }
        Ok(AppendResult::Appended { message_id: format!("rec-{}", self.ids.fetch_add(1, Ordering::SeqCst) + 1) })
    }

    async fn wait_for_idle(&self, _chat_id: &str) {}
    async fn wait_for_run_to_settle(&self, _chat_id: &str) {}
    async fn wait_for_run_to_end(&self, _chat_id: &str) -> bool {
        true
    }
    fn now(&self) -> u64 {
        1_000
    }
}

/// How a notice reaches a chat, and what counts as on its way.
struct Post {
    delivery: NoticeDelivery,
    on_the_way: Arc<NoticesOnTheWay>,
}

impl Post {
    async fn post(&self, chat_id: &str, text: &str) -> AgentNoticeOutcome {
        let _on_the_way = self.on_the_way.begin(chat_id);
        let notice =
            agent_notice(AgentNoticeSource::BackgroundJob, AgentNoticeTone::Success, "Done", "", false).unwrap();
        self.delivery
            .post(AgentNoticePost {
                chat_id: chat_id.to_owned(),
                notice: aiden_json::parse(&serde_json::to_string(&notice).unwrap()).unwrap(),
                text: text.to_owned(),
                wake: true,
            })
            .await
    }
}

impl NoticePoster for Post {
    fn post<'a>(&'a self, payload: SubagentNoticePayload) -> BoxFuture<'a, NoticePostOutcome> {
        Box::pin(async move {
            match Post::post(self, &payload.chat_id, &payload.text).await {
                AgentNoticeOutcome::Woke { .. } | AgentNoticeOutcome::Queued { .. } => NoticePostOutcome::Woke,
                AgentNoticeOutcome::Recorded { .. } => NoticePostOutcome::Recorded,
                AgentNoticeOutcome::Dropped { .. } => NoticePostOutcome::Dropped,
            }
        })
    }
}

struct Work {
    runs: Arc<HostRunRegistry>,
    helpers: Arc<BackgroundSubagentLifecycleV2>,
    notices: Arc<BackgroundSubagentNotices>,
    post: Arc<Post>,
    jobs: Mutex<HashMap<String, Vec<FakeJob>>>,
    listeners: Mutex<Vec<WorkListener>>,
    /// Every stop, in order.
    stops: Mutex<Vec<String>>,
}

impl Work {
    fn changed(&self, chat_id: &str) {
        for listener in self.listeners.lock().unwrap().clone() {
            listener(ChildChatWorkChange::Work { chat_id: chat_id.to_owned() });
        }
    }

    fn stopped(&self, what: &str, id: &str) {
        self.stops.lock().unwrap().push(format!("{what} {id}"));
    }

    fn stops(&self) -> Vec<String> {
        self.stops.lock().unwrap().clone()
    }

    async fn request(&self, run_id: &str, action: BackgroundManagementAction) -> BackgroundManagementRequest {
        let run = self.helpers.get(run_id).await.unwrap().unwrap();
        BackgroundManagementRequest {
            action,
            run_id: run_id.to_owned(),
            chat_id: run.snapshot.chat_id,
            workspace_id: run.snapshot.workspace_id,
            owner_document_id: None,
            authority_revision: 1,
            expected_revision: run.snapshot.revision,
            timeout_ms: None,
            instruction: None,
        }
    }

    async fn add_helper(&self, chat_id: &str, run_id: &str) {
        self.helpers.accept(helper_run::helper_run(run_id, chat_id)).await.unwrap();
        for state in [SubagentRunStateV2::Starting, SubagentRunStateV2::Running] {
            let request = self.request(run_id, BackgroundManagementAction::Status).await;
            self.helpers.transition(&request, state, "Working").await.unwrap();
        }
        self.changed(chat_id);
    }

    /// The helper completed; its notice waits for the coalescing timer, `flush` here.
    async fn finish_helper(&self, run_id: &str) {
        let request = self.request(run_id, BackgroundManagementAction::Status).await;
        self.helpers.complete(&request, SubagentRunStateV2::Completed, Some("Findings")).await.unwrap();
        assert!(self.notices.on_terminal(&self.helpers.get(run_id).await.unwrap().unwrap()));
        self.changed(&request.chat_id);
    }

    async fn flush(&self, chat_id: &str) {
        self.notices.flush_group(chat_id, &format!("group-{chat_id}")).await.unwrap();
        settled().await;
    }

    fn add_job(&self, chat_id: &str, id: &str, stops_when_settled: bool) {
        let job = FakeJob { id: id.to_owned(), running: true, stops_when_settled };
        self.jobs.lock().unwrap().entry(chat_id.to_owned()).or_default().push(job);
        self.changed(chat_id);
    }

    /// The job exited, and its notice is on its way before anyone hears of the exit.
    async fn finish_job(&self, chat_id: &str, id: &str) {
        let on_the_way = self.post.on_the_way.begin(chat_id);
        for job in self.jobs.lock().unwrap().get_mut(chat_id).unwrap() {
            job.running &= job.id != id;
        }
        self.changed(chat_id);
        settled().await;
        self.post.post(chat_id, "Tests passed.").await;
        drop(on_the_way);
        settled().await;
    }

    fn finish_run(&self, run_id: &str, channel: &str) {
        self.runs.publish(run_id, channel, &aiden_json::json!({ "streamId": run_id }));
    }

    fn any_job(&self, chat_id: &str, test: impl Fn(&FakeJob) -> bool) -> bool {
        self.jobs.lock().unwrap().get(chat_id).is_some_and(|jobs| jobs.iter().any(test))
    }
}

#[async_trait]
impl ChildChatWorkPorts for Work {
    fn has_blocking_job(&self, chat_id: &str) -> bool {
        self.any_job(chat_id, |job| job.running && !job.stops_when_settled)
    }

    fn has_running_job(&self, chat_id: &str) -> bool {
        self.any_job(chat_id, |job| job.running)
    }

    async fn helpers(&self, chat_id: &str) -> Vec<ChildChatHelper> {
        let runs = self.helpers.list().await.unwrap();
        runs.into_iter()
            .filter(|run| run.snapshot.chat_id == chat_id)
            .map(|run| ChildChatHelper {
                run_id: run.snapshot.run_id,
                workspace_id: run.snapshot.workspace_id,
                active: !run.snapshot.state.is_terminal(),
                told: run.notice_delivered == Some(true),
            })
            .collect()
    }

    fn has_pending_helper_notice(&self, chat_id: &str) -> bool {
        self.notices.has_pending(chat_id)
    }

    fn has_pending_notice(&self, chat_id: &str) -> bool {
        self.post.on_the_way.has_pending(chat_id)
    }

    fn current_run(&self, chat_id: &str) -> Option<HostRunSummary> {
        self.runs.current_run_for_chat(chat_id)
    }

    fn run_summary(&self, run_id: &str) -> Option<HostRunSummary> {
        self.runs.summary(run_id)
    }

    fn subscribe(&self, listener: WorkListener) {
        self.listeners.lock().unwrap().push(listener.clone());
        let work = listener.clone();
        let tell = move |chat_id: &str| work(ChildChatWorkChange::Work { chat_id: chat_id.to_owned() });
        self.notices.on_change(Arc::new(tell.clone()));
        self.post.on_the_way.on_change(Arc::new(tell));
        drop(self.runs.on_change(Arc::new(move |run, _| listener(ChildChatWorkChange::Run(run.clone())))));
    }

    fn spawn(&self, task: WorkTask) {
        tokio::spawn(task);
    }

    async fn cancel_run(&self, _chat_id: &str, run_id: &str) -> bool {
        self.stopped("run", run_id);
        self.runs.publish(run_id, "chat:done", &aiden_json::json!({ "streamId": run_id, "cancelled": true }));
        true
    }

    async fn mark_helper_stopped_by_caller(&self, chat_id: &str, helper: &ChildChatHelper) {
        self.stopped("told", &helper.run_id);
        let scope = SubagentControlChatScope { chat_id: chat_id.to_owned(), workspace_id: helper.workspace_id.clone() };
        self.notices.mark_stopped_by_caller(&scope, &helper.run_id).await.unwrap();
    }

    async fn stop_helper(&self, chat_id: &str, helper: &ChildChatHelper) -> bool {
        self.stopped("helper", &helper.run_id);
        let request = self.request(&helper.run_id, BackgroundManagementAction::Stop).await;
        self.helpers.manage(&request).await.unwrap();
        self.changed(chat_id);
        true
    }

    fn abort_helpers(&self, chat_id: &str) {
        self.stopped("helpers of", chat_id);
    }

    async fn stop_jobs(&self, chat_id: &str) {
        self.stopped("jobs of", chat_id);
        for job in self.jobs.lock().unwrap().get_mut(chat_id).into_iter().flatten() {
            job.running = false;
        }
        self.changed(chat_id);
    }
}

struct Env {
    h: Harness,
    work: Arc<Work>,
}

impl Env {
    fn new(delivery_down: bool) -> Self {
        let runs = Arc::new(HostRunRegistry::new(Arc::new(|| 1_000.0)));
        let helpers = Arc::new(BackgroundSubagentLifecycleV2::new(
            Arc::new(MemoryBackgroundSubagentStore::new()),
            BackgroundLifecycleHooks::default(),
            None,
        ));
        let turns = Turns { runs: runs.clone(), ids: AtomicUsize::new(0), down: delivery_down };
        let post = Arc::new(Post { delivery: NoticeDelivery::new(Arc::new(turns)), on_the_way: Arc::default() });
        let work = Arc::new(Work {
            notices: Arc::new(BackgroundSubagentNotices::new(helpers.clone(), post.clone())),
            runs,
            helpers,
            post,
            jobs: Mutex::default(),
            listeners: Mutex::default(),
            stops: Mutex::default(),
        });
        let h = setup_with(Some(ChildChatWorkLedger::new(work.clone())));
        Self { h, work }
    }

    /// Starts one chat per title: its chat and run.
    async fn start(&self, requests: &[ChildChatStartRequest]) -> Vec<(String, String)> {
        let started =
            self.h.child_chats.start(LEAD, "call-1", requests, ChildChatSendOptions::default()).await.unwrap();
        started.iter().map(unwrap_started).map(|(chat, run)| (chat.to_owned(), run.to_owned())).collect()
    }

    async fn start_one(&self) -> (String, String) {
        self.start(&[req("Investigate", "Run helpers")]).await.remove(0)
    }

    async fn finish_turn(&self, run_id: &str, reply: &str) {
        self.h.remote.finish(run_id, reply, StreamState::Done);
        settled().await;
    }

    /// A turn Aiden woke replies and ends.
    async fn finish_woken(&self, chat_id: &str, run_id: &str, reply: &str) {
        let reply = ("assistant".to_owned(), reply.to_owned());
        self.h.remote.inner.lock().unwrap().chats.get_mut(chat_id).unwrap().messages.push(reply);
        self.work.finish_run(run_id, "chat:done");
        settled().await;
    }

    fn wait(&self, chat_id: &str) -> tokio::task::JoinHandle<Vec<ChildChatView>> {
        let (child_chats, ids) = (self.h.child_chats.clone(), [chat_id.to_owned()]);
        tokio::spawn(async move {
            let never = CancellationToken::new();
            child_chats.wait(LEAD, &ids, Duration::from_secs(5), ChildChatWaitUntil::All, never).await.unwrap()
        })
    }

    async fn view(&self, chat_id: &str) -> ChildChatView {
        let views = self.h.child_chats.list(LEAD).await.unwrap();
        views.into_iter().find(|view| view.chat_id == chat_id).unwrap()
    }

    fn ended(&self) -> Vec<(String, String, ChatLinkRunEnd)> {
        let ended = self.h.ended.lock().unwrap();
        ended.iter().map(|ended| (ended.chat_id.clone(), ended.run_id.clone(), ended.end)).collect()
    }

    fn linked_run(&self, chat_id: &str) -> Option<String> {
        self.h.links.get(chat_id).unwrap().run_id
    }
}

/// Lets every ready task run until it waits (`flushMicrotasks`).
async fn settled() {
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}

fn end(chat_id: &str, run_id: &str, end: ChatLinkRunEnd) -> (String, String, ChatLinkRunEnd) {
    (chat_id.to_owned(), run_id.to_owned(), end)
}

/// rust-only: v0.75.0 "child chat with background subagent holds wait, view, and onRunEnded until wake-up turn finishes"
#[tokio::test]
async fn a_background_helper_holds_the_end_until_the_turn_it_woke_finished() {
    let env = Env::new(false);
    let request = ChildChatStartRequest { result_schema: Some(result_schema()), ..req("Investigate", "Run helpers") };
    let (chat, run) = env.start(&[request]).await.remove(0);
    let wait = env.wait(&chat);
    settled().await;

    env.work.add_helper(&chat, "sub-1").await;
    env.finish_turn(&run, "Launched helper sub-1.").await;
    assert_eq!(env.ended(), []);
    assert!(!wait.is_finished(), "wait stays pending while the helper runs");
    let view = env.view(&chat).await;
    assert_eq!((view.state, view.run_id.as_ref()), (StartedChatState::Running, Some(&run)));

    env.work.finish_helper("sub-1").await;
    settled().await;
    assert_eq!(env.ended(), [], "still held while the helper's notice coalesces");
    assert!(!wait.is_finished());

    env.work.flush(&chat).await;
    assert_eq!(env.linked_run(&chat).as_deref(), Some("followup-1"), "the link follows the woken turn");
    assert_eq!(env.ended(), []);
    assert!(!wait.is_finished());
    let view = env.view(&chat).await;
    assert_eq!((view.state, view.run_id.as_deref()), (StartedChatState::Running, Some("followup-1")));

    let result = aiden_json::json!({ "summary": "synthesized", "filesChanged": 0 });
    env.h.child_chats.submit_result(&chat, Some(&result)).await.unwrap();
    env.finish_woken(&chat, "followup-1", "Final synthesis complete.").await;
    let view = wait.await.unwrap().remove(0);
    assert_eq!(env.ended(), [end(&chat, "followup-1", ChatLinkRunEnd::Done)]);
    assert_eq!((view.state, view.run_id.as_deref()), (StartedChatState::Done, Some("followup-1")));
    assert_eq!(view.result, Some(result));
    assert!(view.reply.unwrap().contains("Final synthesis complete."));
}

/// rust-only: v0.75.0 "finite background_job holds completion until wake-up settles, while stopWhenChatSettles job does not block"
#[tokio::test]
async fn a_job_that_ends_by_itself_holds_the_end_and_one_that_stops_with_the_chat_does_not() {
    let env = Env::new(false);
    let started = env.start(&[req("Run tests", "run suite"), req("Dev server", "start server")]).await;
    let [(tests, tests_run), (server, server_run)] = started.as_slice() else { panic!("{started:?}") };

    env.work.add_job(server, "job_11111111", true);
    env.finish_turn(server_run, "Dev server running.").await;
    assert_eq!(env.ended(), [end(server, server_run, ChatLinkRunEnd::Done)]);

    env.work.add_job(tests, "job_22222222", false);
    env.finish_turn(tests_run, "Started test suite.").await;
    assert_eq!(env.ended().len(), 1, "the job holds the end");
    let wait = env.wait(tests);
    settled().await;
    assert!(!wait.is_finished());

    env.work.finish_job(tests, "job_22222222").await;
    assert_eq!(env.linked_run(tests).as_deref(), Some("followup-1"));
    assert_eq!(env.ended().len(), 1);
    assert!(!wait.is_finished());

    env.finish_woken(tests, "followup-1", "All 42 tests passed.").await;
    let view = wait.await.unwrap().remove(0);
    assert_eq!((view.state, view.run_id.as_deref()), (StartedChatState::Done, Some("followup-1")));
    assert_eq!(env.ended()[1..], [end(tests, "followup-1", ChatLinkRunEnd::Done)]);
}

/// rust-only: v0.75.0 "exhausted wake budget releases settlement hold cleanly without deadlocking"
#[tokio::test]
async fn an_exhausted_wake_budget_still_lets_the_end_through() {
    let env = Env::new(false);
    let (chat, run) = env.start_one().await;
    for index in 0..MAX_WAKES_PER_CHAT_PER_HOUR {
        let outcome = env.work.post.post(&chat, &format!("wake {index}")).await;
        let AgentNoticeOutcome::Woke { stream_id, .. } = outcome else { panic!("{outcome:?}") };
        env.finish_woken(&chat, &stream_id, "handled").await;
    }

    env.work.add_helper(&chat, "sub-budget").await;
    env.finish_turn(&run, "Waiting for helper.").await;
    assert_eq!(env.ended(), []);
    let wait = env.wait(&chat);
    env.work.finish_helper("sub-budget").await;
    env.work.flush(&chat).await;
    assert_eq!(wait.await.unwrap()[0].state, StartedChatState::Done);
    assert_eq!(env.ended(), [end(&chat, &run, ChatLinkRunEnd::Done)]);
}

/// rust-only: v0.75.0 "transient dropped subagent notice delivery releases settlement hold without deadlocking"
#[tokio::test]
async fn a_helper_notice_that_could_not_be_delivered_still_lets_the_end_through() {
    let env = Env::new(true);
    let (chat, run) = env.start_one().await;
    env.work.add_helper(&chat, "sub-drop").await;
    env.finish_turn(&run, "Waiting for helper.").await;
    assert_eq!(env.ended(), []);
    let wait = env.wait(&chat);

    env.work.finish_helper("sub-drop").await;
    env.work.flush(&chat).await;
    let helper = env.work.helpers.get("sub-drop").await.unwrap().unwrap();
    assert_ne!(helper.notice_delivered, Some(true));
    assert_eq!(wait.await.unwrap()[0].state, StartedChatState::Done);
    assert_eq!(env.ended(), [end(&chat, &run, ChatLinkRunEnd::Done)]);
}

/// rust-only: v0.75.0 "non-done endings on initial or wake-up turns release hold immediately without blocking"
#[tokio::test]
async fn a_failed_turn_is_told_at_once_whatever_still_runs() {
    let env = Env::new(false);
    let started = env.start(&[req("Initial error", "a"), req("Wake error", "b")]).await;
    let [(first, first_run), (second, second_run)] = started.as_slice() else { panic!("{started:?}") };

    env.work.add_helper(first, "sub-err-1").await;
    env.h.remote.set_state(first_run, StreamState::Error);
    settled().await;
    assert_eq!(env.ended(), [end(first, first_run, ChatLinkRunEnd::Failed)]);

    env.work.add_helper(second, "sub-err-2").await;
    env.finish_turn(second_run, "Started helpers.").await;
    env.work.add_helper(second, "sub-err-3").await;
    env.work.finish_helper("sub-err-2").await;
    env.work.flush(second).await;
    assert_eq!(env.linked_run(second).as_deref(), Some("followup-1"));
    assert_eq!(env.ended().len(), 1);

    env.work.finish_run("followup-1", "chat:error");
    settled().await;
    assert_eq!(env.ended()[1..], [end(second, "followup-1", ChatLinkRunEnd::Failed)]);
}

/// rust-only: v0.75.0 "person takeover during background work releases the hold and prevents lead stop from interrupting"
#[tokio::test]
async fn a_chat_the_person_writes_in_ends_for_its_lead_and_keeps_its_work() {
    let env = Env::new(false);
    let (chat, run) = env.start_one().await;
    env.work.add_helper(&chat, "sub-takeover").await;
    env.finish_turn(&run, "Helper running.").await;
    assert_eq!(env.ended(), []);
    let wait = env.wait(&chat);
    settled().await;

    env.h.links.update(&chat, |link| link.took_over_at = Some(5_000)).await.unwrap();
    env.h.child_chats.person_took_over(&chat);
    let view = wait.await.unwrap().remove(0);
    assert!(view.took_over);
    assert_eq!(view.state, StartedChatState::Done);
    assert_eq!(env.ended(), [end(&chat, &run, ChatLinkRunEnd::Done)]);

    let refused = env.h.child_chats.stop(LEAD, &chat).await.unwrap_err();
    assert!(
        matches!(&refused, ChildChatError::Refusal(text)
        if text.starts_with("The person has written in “Investigate” since your last message")),
        "{refused:?}"
    );
    assert_eq!(env.h.child_chats.stop_all(LEAD, false).await.unwrap(), Vec::<String>::new());
    assert_eq!(env.work.stops(), Vec::<String>::new());
}

/// rust-only: v0.75.0 "stop and stopAll tear down active wake-up turns, background subagents, and background jobs without delayed notices"
#[tokio::test]
async fn stop_ends_the_woken_turn_then_helpers_then_jobs_and_no_notice_follows() {
    let env = Env::new(false);
    let started = env.start(&[req("With wake-up", "a"), req("With bg work", "b")]).await;
    let [(first, first_run), (second, second_run)] = started.as_slice() else { panic!("{started:?}") };

    env.work.add_helper(first, "sub-stop-1").await;
    env.work.add_job(first, "job_aaaaaaaa", false);
    env.finish_turn(first_run, "Running work.").await;
    env.work.runs.begin("followup-active-1", first, HostRunOrigin::Headless);
    settled().await;
    assert_eq!(env.linked_run(first).as_deref(), Some("followup-active-1"));

    let stopped = env.h.child_chats.stop(LEAD, first).await.unwrap();
    settled().await;
    assert_eq!(stopped, ChildChatStopOutcome { chat_id: first.clone(), stopped: true });
    let order = ["run followup-active-1", "told sub-stop-1", "helper sub-stop-1", "told sub-stop-1"].map(str::to_owned);
    let rest = [format!("helpers of {first}"), format!("jobs of {first}")];
    assert_eq!(env.work.stops(), [order.as_slice(), rest.as_slice()].concat());
    assert_eq!(env.ended(), [], "no notice follows the stop");
    let helper = env.work.helpers.get("sub-stop-1").await.unwrap().unwrap();
    assert_eq!(helper.notice_delivered, Some(true), "nor at the next launch");
    assert!(env.h.links.get(first).unwrap().delivered.contains(&"followup-active-1".to_owned()));

    env.work.add_helper(second, "sub-stop-2").await;
    env.work.add_job(second, "job_bbbbbbbb", true);
    env.finish_turn(second_run, "Running work 2.").await;
    env.work.stops.lock().unwrap().clear();
    assert_eq!(env.h.child_chats.stop_all(LEAD, false).await.unwrap(), std::slice::from_ref(second));
    settled().await;
    // The first has nothing left to stop.
    let nothing = [format!("helpers of {first}"), format!("jobs of {first}")];
    let order = ["told sub-stop-2", "helper sub-stop-2", "told sub-stop-2"].map(str::to_owned);
    let rest = [format!("helpers of {second}"), format!("jobs of {second}")];
    assert_eq!(env.work.stops(), [nothing.as_slice(), order.as_slice(), rest.as_slice()].concat());
    assert_eq!(env.ended(), []);
    assert_eq!(env.view(second).await.state, StartedChatState::Done);
}

/// A helper that ended and still has to be told is stopped too: its notice never comes.
#[tokio::test]
async fn stop_also_takes_back_a_helper_notice_that_was_not_delivered() {
    let env = Env::new(false);
    let (chat, run) = env.start_one().await;
    env.work.add_helper(&chat, "sub-1").await;
    env.finish_turn(&run, "Helper running.").await;
    env.work.finish_helper("sub-1").await;

    assert!(env.h.child_chats.stop(LEAD, &chat).await.unwrap().stopped);
    env.work.flush(&chat).await;
    assert!(env.work.runs.current_run_for_chat(&chat).is_none(), "the notice woke the stopped chat");
    assert_eq!(env.ended(), []);
}

/// A Stop or a message that fails leaves the lead waiting for the same end.
#[tokio::test]
async fn a_send_that_fails_keeps_the_end_owed() {
    let env = Env::new(false);
    let (chat, run) = env.start_one().await;
    env.work.add_job(&chat, "job_1", false);
    env.finish_turn(&run, "Tests started.").await;

    env.h.remote.inner.lock().unwrap().fail_next_start_turn = Some(RunCoreError::new("The app is closing."));
    let sent = env
        .h
        .child_chats
        .send(LEAD, "call-2", &chat, "And now?", ChildChatsSendMode::Queue, ChildChatSendOptions::default())
        .await;
    sent.unwrap_err();
    settled().await;
    assert_eq!(env.view(&chat).await.state, StartedChatState::Running);
    assert_eq!(env.ended(), []);

    env.work.finish_job(&chat, "job_1").await;
    env.finish_woken(&chat, "followup-1", "Passed.").await;
    assert_eq!(env.ended(), [end(&chat, "followup-1", ChatLinkRunEnd::Done)]);
}

/// The person has to answer a turn Aiden woke: the lead sees that instead of `running`.
#[tokio::test]
async fn a_woken_turn_that_waits_for_the_person_says_so() {
    let env = Env::new(false);
    let (chat, run) = env.start_one().await;
    env.work.add_job(&chat, "job_1", false);
    env.finish_turn(&run, "Tests started.").await;
    env.work.finish_job(&chat, "job_1").await;
    let changes = env.h.changed.lock().unwrap().len();

    let approval = aiden_json::json!({ "approvalId": "a1", "toolName": "bash", "summary": "Push" });
    env.work.runs.publish("followup-1", "chat:approval", &approval);
    settled().await;
    let view = env.view(&chat).await;
    assert_eq!(view.state, StartedChatState::WaitingForApproval);
    assert_eq!(view.answer_in.as_deref(), Some("Aiden on Studio"));
    assert_eq!(env.work.runs.summary("followup-1").unwrap().state, HostRunState::NeedsApproval);
    assert!(env.h.changed.lock().unwrap().len() > changes, "the lead's window hears of it");
    assert_eq!(env.ended(), []);
}
