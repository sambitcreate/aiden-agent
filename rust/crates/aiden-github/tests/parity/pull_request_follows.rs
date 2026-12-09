//! port-of: main/services/follow-through/pull-request-follows.test.ts

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_github::api::{
    CancelToken, GitHubApi, GitHubApiError, GitHubApiOptions, GitHubApiResult, GitHubGraphQlRequest, GitHubRestRequest,
    GitHubTransport, HttpRequest, HttpResponse, TransportError,
};
use aiden_github::chat_pull_requests::{ChatPullRequestChecksState, ChatPullRequestState};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialProvider, GitHubCredentialResult, GitHubCredentialSourceKind,
};
use aiden_github::follow_through::check_backs::{CheckBackTimers, TimerCallback};
use aiden_github::follow_through::pull_request_follow::{
    FollowNotice, FollowedCheck, FollowedComment, FollowedCommentKind, NewFollowInput, PullRequestObservation,
    new_follow_record,
};
use aiden_github::follow_through::pull_request_follow_github::{
    FollowGitHubApi, FollowProbe, FollowReadResult, FollowReader, FollowTarget, PullRequestFollowReader,
};
use aiden_github::follow_through::pull_request_follows::{
    FollowNudgeKind, MAX_CONCURRENT_FOLLOW_POLLS, PullRequestFollows, PullRequestFollowsDeps, StartFollowInput,
};
use aiden_github::follow_through::{
    FollowStartedBy, MAX_PULL_REQUEST_FOLLOWS_PER_CHAT, PullRequestFollowEndReason, PullRequestFollowState,
};
use aiden_github::pr_parse::GitHubPullRequestCheckStatus;
use aiden_github::request_gate::GitHubRateLimitGate;
use serde_json::json;

const T0: i64 = 1_793_016_000_000;
const MINUTE: i64 = 60_000;
const PR_PATH: &str = "/repos/acme/app/pulls/42";

fn start_input(number: u64, chat_id: &str) -> StartFollowInput {
    StartFollowInput {
        chat_id: chat_id.into(),
        host: "github.com".into(),
        repository: "acme/app".into(),
        number,
        url: format!("https://github.com/acme/app/pull/{number}"),
        title: None,
        started_by: FollowStartedBy::Agent,
    }
}

fn open_obs() -> PullRequestObservation {
    PullRequestObservation {
        title: "Add export".into(),
        url: "https://github.com/acme/app/pull/42".into(),
        state: ChatPullRequestState::Open,
        head_sha: Some("a".repeat(40)),
        mergeable: Some(true),
        checks_state: Some(ChatPullRequestChecksState::Failing),
        checks: vec![FollowedCheck {
            name: "unit".into(),
            status: GitHubPullRequestCheckStatus::Failure,
            url: Some("https://github.com/acme/app/actions/runs/1/job/2".into()),
        }],
        comments: vec![],
    }
}

fn quiet_obs() -> PullRequestObservation {
    let mut o = open_obs();
    o.checks_state = Some(ChatPullRequestChecksState::Passing);
    o.checks = vec![FollowedCheck { name: "unit".into(), status: GitHubPullRequestCheckStatus::Success, url: None }];
    o
}

struct FakeTimer {
    id: u64,
    at: i64,
    live: bool,
    cb: Option<TimerCallback>,
}

struct FakeTimers {
    now: Arc<AtomicI64>,
    next_id: AtomicUsize,
    entries: Mutex<Vec<FakeTimer>>,
}

impl FakeTimers {
    fn new(now: Arc<AtomicI64>) -> Self {
        Self { now, next_id: AtomicUsize::new(1), entries: Mutex::new(Vec::new()) }
    }

    fn live_count(&self) -> usize {
        self.entries.lock().unwrap().iter().filter(|e| e.live).count()
    }

    fn fire_due(&self, now: i64) -> bool {
        let mut due = Vec::new();
        {
            let mut g = self.entries.lock().unwrap();
            for e in g.iter_mut() {
                if e.live && e.at <= now {
                    e.live = false;
                    if let Some(cb) = e.cb.take() {
                        due.push(cb);
                    }
                }
            }
        }
        let fired = !due.is_empty();
        for cb in due {
            cb();
        }
        fired
    }
}

impl CheckBackTimers for FakeTimers {
    fn set(&self, callback: TimerCallback, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        let at = self.now.load(Ordering::SeqCst) + ms as i64;
        self.entries.lock().unwrap().push(FakeTimer { id, at, live: true, cb: Some(callback) });
        id
    }

    fn clear(&self, handle: u64) {
        for e in self.entries.lock().unwrap().iter_mut() {
            if e.id == handle {
                e.live = false;
                e.cb = None;
            }
        }
    }
}

type AnswerFn = Arc<dyn Fn(&FollowTarget) -> Result<FollowReadResult, GitHubApiError> + Send + Sync>;

#[derive(Debug, Clone)]
struct RecordedRead {
    number: u64,
    at: i64,
    probe: Option<FollowProbe>,
}

struct MockReader {
    now: Arc<AtomicI64>,
    answer: Mutex<AnswerFn>,
    reads: Mutex<Vec<RecordedRead>>,
    log_reads: Mutex<Vec<String>>,
}

impl FollowReader for MockReader {
    fn read(
        &self,
        target: &FollowTarget,
        _cancel: Option<&CancelToken>,
        probe: Option<&FollowProbe>,
    ) -> Result<FollowReadResult, GitHubApiError> {
        self.reads.lock().unwrap().push(RecordedRead {
            number: target.number,
            at: self.now.load(Ordering::SeqCst),
            probe: probe.cloned(),
        });
        let f = Arc::clone(&self.answer.lock().unwrap());
        f(target)
    }

    fn job_log_tail(
        &self,
        _host: &str,
        _repository: &str,
        check: &FollowedCheck,
        _cancel: Option<&CancelToken>,
    ) -> Option<String> {
        self.log_reads.lock().unwrap().push(check.name.clone());
        Some("Error: expected 2, got 3".into())
    }
}

struct Harness {
    follows: PullRequestFollows,
    now: Arc<AtomicI64>,
    posted: Arc<Mutex<Vec<(String, FollowNotice)>>>,
    persisted: Arc<Mutex<Vec<usize>>>,
    reader: Arc<MockReader>,
    timers: Arc<FakeTimers>,
}

impl Harness {
    fn new(answering: Option<Arc<dyn Fn(&str, i64) -> bool + Send + Sync>>) -> Self {
        let now = Arc::new(AtomicI64::new(T0));
        let posted = Arc::new(Mutex::new(Vec::new()));
        let persisted = Arc::new(Mutex::new(Vec::new()));
        let timers = Arc::new(FakeTimers::new(Arc::clone(&now)));
        let reader = Arc::new(MockReader {
            now: Arc::clone(&now),
            answer: Mutex::new(Arc::new(|_| {
                Ok(FollowReadResult::Ok { observation: open_obs(), viewer: None, etags: None, probed_unchanged: false })
            })),
            reads: Mutex::new(Vec::new()),
            log_reads: Mutex::new(Vec::new()),
        });
        let posted_c = Arc::clone(&posted);
        let persisted_c = Arc::clone(&persisted);
        let now_c = Arc::clone(&now);
        let follows = PullRequestFollows::new(PullRequestFollowsDeps {
            reader: Arc::clone(&reader) as Arc<dyn FollowReader>,
            post: Arc::new(move |chat, notice| posted_c.lock().unwrap().push((chat.to_owned(), notice))),
            persist: Arc::new(move |recs| persisted_c.lock().unwrap().push(recs.len())),
            on_change: None,
            chat_was_answering: answering.unwrap_or_else(|| Arc::new(|_, _| false)),
            now: Arc::new(move || now_c.load(Ordering::SeqCst)),
            log: None,
            timers: Arc::clone(&timers) as Arc<dyn CheckBackTimers>,
        });
        Self { follows, now, posted, persisted, reader, timers }
    }

    fn set_answer(
        &self,
        f: impl Fn(&FollowTarget) -> Result<FollowReadResult, GitHubApiError> + Send + Sync + 'static,
    ) {
        *self.reader.answer.lock().unwrap() = Arc::new(f);
    }

    fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn elapse(&self, ms: i64) {
        let t = self.now.fetch_add(ms, Ordering::SeqCst) + ms;
        if self.timers.fire_due(t) {
            // Wait for background kick to finish.
            self.follows.kick();
        }
    }

    fn next_check_in(&self) -> i64 {
        self.follows.all()[0].next_check_at - self.now.load(Ordering::SeqCst)
    }

    fn reads_len(&self) -> usize {
        self.reader.reads.lock().unwrap().len()
    }
}

fn wait_until(pred: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !pred() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "timed out waiting");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// ts: following a pull request reads it at once and posts its failures with their logs
#[test]
fn following_reads_and_posts_failures_with_logs() {
    let h = Harness::new(None);
    let view = h.follows.follow(start_input(42, "chat-1")).expect("follow");
    assert_eq!(view.state, PullRequestFollowState::Following);
    h.follows.kick();
    assert_eq!(h.reader.log_reads.lock().unwrap().as_slice(), &["unit"]);
    let posted = h.posted.lock().unwrap();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].0, "chat-1");
    assert!(posted[0].1.wake);
    assert!(posted[0].1.text.contains("Error: expected 2, got 3"));
    drop(posted);
    let listed = h.follows.list("chat-1");
    assert_eq!(listed[0].status.as_deref(), Some("1 check failing"));
    assert_eq!(listed[0].notices_sent, 1);

    h.follows.kick();
    assert_eq!(h.reader.log_reads.lock().unwrap().as_slice(), &["unit"]);
}

/// ts: following the same pull request twice keeps one follow; each chat may follow three
#[test]
fn follow_dedupes_and_enforces_per_chat_limit() {
    let h = Harness::new(None);
    h.follows.follow(start_input(1, "chat-1")).expect("f1");
    h.follows.follow(start_input(1, "chat-1")).expect("f1 dup");
    assert_eq!(h.follows.list("chat-1").len(), 1);
    for n in 2..=(MAX_PULL_REQUEST_FOLLOWS_PER_CHAT as u64) {
        h.follows.follow(start_input(n, "chat-1")).expect("f");
    }
    let err = h.follows.follow(start_input(99, "chat-1")).expect_err("limit");
    assert!(err.contains("already follows 3 pull requests"));
    assert!(h.follows.follow(start_input(99, "chat-2")).is_ok());
}

/// ts: a comment the agent wrote with the person's account during its own answer is not news
#[test]
fn own_echo_comment_during_answer_is_not_news() {
    let h = Harness::new(Some(Arc::new(|chat, at| chat == "chat-1" && at >= T0 + 60_000 && at <= T0 + 120_000)));
    h.set_answer(|_| {
        let mut obs = open_obs();
        obs.checks_state = Some(ChatPullRequestChecksState::Pending);
        obs.checks =
            vec![FollowedCheck { name: "unit".into(), status: GitHubPullRequestCheckStatus::Pending, url: None }];
        obs.comments = vec![
            FollowedComment {
                id: "mine".into(),
                kind: FollowedCommentKind::Comment,
                author: "sambit".into(),
                trusted: true,
                bot: false,
                by_viewer: true,
                own_echo: false,
                body: "Fixed the test.".into(),
                url: None,
                created_at: T0 + 90_000,
                path: None,
                review_state: None,
            },
            FollowedComment {
                id: "person".into(),
                kind: FollowedCommentKind::Comment,
                author: "sambit".into(),
                trusted: true,
                bot: false,
                by_viewer: true,
                own_echo: false,
                body: "Also bump the version.".into(),
                url: None,
                created_at: T0 + 300_000,
                path: None,
                review_state: None,
            },
        ];
        Ok(FollowReadResult::Ok { observation: obs, viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).expect("follow");
    h.follows.kick();
    let posted = h.posted.lock().unwrap();
    assert_eq!(posted.len(), 1);
    assert!(!posted[0].1.text.contains("Fixed the test"));
    assert!(posted[0].1.text.contains("Also bump the version"));
}

/// ts: a follow stopped while its read was in flight posts nothing
#[test]
fn stopped_in_flight_posts_nothing() {
    let h = Harness::new(None);
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new(Mutex::new(false));
    let gate_c = Arc::clone(&gate);
    let ent_c = Arc::clone(&entered);
    h.set_answer(move |_| {
        *ent_c.lock().unwrap() = true;
        let mut g = gate_c.0.lock().unwrap();
        while !*g {
            g = gate_c.1.wait(g).unwrap();
        }
        Ok(FollowReadResult::Ok { observation: open_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).expect("follow");
    let f = h.follows.clone();
    let t = std::thread::spawn(move || f.kick());
    wait_until(|| *entered.lock().unwrap());
    assert!(h.follows.stop("chat-1", "github.com", "acme/app", 42, PullRequestFollowEndReason::Person));
    {
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }
    t.join().unwrap();
    assert!(h.posted.lock().unwrap().is_empty());
    assert_eq!(h.follows.list("chat-1")[0].ended_reason, Some(PullRequestFollowEndReason::Person));
}

/// ts: a pull request GitHub cannot find ends its follow; a failed read keeps it and says why
#[test]
fn gone_ends_follow_and_retry_keeps_problem() {
    let gone = Harness::new(None);
    gone.set_answer(|_| Ok(FollowReadResult::Gone { message: "GitHub could not find this pull request.".into() }));
    gone.follows.follow(start_input(42, "chat-1")).unwrap();
    gone.follows.kick();
    let ended = &gone.follows.list("chat-1")[0];
    assert_eq!(ended.state, PullRequestFollowState::Ended);
    assert_eq!(ended.ended_reason, Some(PullRequestFollowEndReason::Unavailable));

    let flaky = Harness::new(None);
    flaky.set_answer(|_| {
        Ok(FollowReadResult::Retry {
            message: "GitHub's rate limit was reached; Aiden will try again later.".into(),
            retry_at: None,
        })
    });
    flaky.follows.follow(start_input(42, "chat-1")).unwrap();
    flaky.follows.kick();
    let kept = &flaky.follows.list("chat-1")[0];
    assert_eq!(kept.state, PullRequestFollowState::Following);
    assert!(kept.problem.as_deref().unwrap_or("").contains("rate limit"));
    assert!(flaky.posted.lock().unwrap().is_empty());

    flaky.set_answer(|_| {
        let mut obs = open_obs();
        obs.checks_state = Some(ChatPullRequestChecksState::Pending);
        obs.checks = vec![];
        Ok(FollowReadResult::Ok { observation: obs, viewer: None, etags: None, probed_unchanged: false })
    });
    flaky.advance(60 * MINUTE);
    flaky.follows.kick();
    assert_eq!(flaky.follows.list("chat-1")[0].problem, None);
}

/// ts: a reader that throws does not stop the loop
#[test]
fn throwing_reader_does_not_stop_loop() {
    let h = Harness::new(None);
    h.set_answer(|_| Err(GitHubApiError::InvalidRequest("socket hang up".into())));
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    let rec = &h.follows.list("chat-1")[0];
    assert_eq!(rec.state, PullRequestFollowState::Following);
    assert_eq!(rec.problem.as_deref(), Some("Aiden could not read this pull request."));
}

/// ts: follows survive a restart, and deleting a chat forgets its follows
#[test]
fn follows_survive_restart_and_delete_chat() {
    let first = Harness::new(None);
    first.follows.follow(start_input(1, "chat-1")).unwrap();
    first.follows.follow(start_input(2, "chat-2")).unwrap();
    first.follows.kick();
    let saved = first.follows.all();

    let second = Harness::new(None);
    second.follows.restore(&saved);
    assert_eq!(second.follows.list("chat-1").len(), 1);
    second.follows.delete_chat("chat-1");
    assert!(second.follows.list("chat-1").is_empty());
    assert_eq!(second.follows.list("chat-2").len(), 1);
    assert_eq!(second.persisted.lock().unwrap().last().copied(), Some(1));
}

/// ts: a poll cancelled by ${ending} aborts all in-flight log fetches, posts nothing, and isolates unrelated chats
#[test]
fn cancelled_poll_aborts_in_flight_logs_and_isolates_chats() {
    for ending in ["stop", "access-changed", "pauseChats", "deleteChat", "shutdown"] {
        struct LogGateReader {
            logs_started: Mutex<Vec<String>>,
            cancels: Mutex<HashMap<String, CancelToken>>,
            release: (Mutex<bool>, Condvar),
        }

        impl FollowReader for LogGateReader {
            fn read(
                &self,
                target: &FollowTarget,
                _cancel: Option<&CancelToken>,
                _probe: Option<&FollowProbe>,
            ) -> Result<FollowReadResult, GitHubApiError> {
                let mut obs = open_obs();
                obs.url = format!("https://github.com/acme/app/pull/{}", target.number);
                obs.checks = ["unit", "integration"]
                    .iter()
                    .enumerate()
                    .map(|(idx, name)| FollowedCheck {
                        name: (*name).into(),
                        status: GitHubPullRequestCheckStatus::Failure,
                        url: Some(format!(
                            "https://github.com/acme/app/actions/runs/{}/job/{}",
                            target.number,
                            idx + 1
                        )),
                    })
                    .collect();
                Ok(FollowReadResult::Ok { observation: obs, viewer: None, etags: None, probed_unchanged: false })
            }

            fn job_log_tail(
                &self,
                _host: &str,
                _repository: &str,
                check: &FollowedCheck,
                cancel: Option<&CancelToken>,
            ) -> Option<String> {
                let run_num = check
                    .url
                    .as_deref()
                    .and_then(|u| u.split("/runs/").nth(1))
                    .and_then(|s| s.split('/').next())
                    .unwrap_or("0");
                let key = format!("{run_num}:{}", check.name);
                self.logs_started.lock().unwrap().push(key.clone());
                if let Some(c) = cancel {
                    self.cancels.lock().unwrap().insert(key, c.clone());
                }
                let mut g = self.release.0.lock().unwrap();
                while !*g {
                    g = self.release.1.wait(g).unwrap();
                }
                Some("late failure".into())
            }
        }

        let reader = Arc::new(LogGateReader {
            logs_started: Mutex::new(Vec::new()),
            cancels: Mutex::new(HashMap::new()),
            release: (Mutex::new(false), Condvar::new()),
        });
        let posted = Arc::new(Mutex::new(Vec::<String>::new()));
        let posted_c = Arc::clone(&posted);
        let follows = PullRequestFollows::new(PullRequestFollowsDeps {
            reader: Arc::clone(&reader) as Arc<dyn FollowReader>,
            post: Arc::new(move |chat, _| posted_c.lock().unwrap().push(chat.to_owned())),
            persist: Arc::new(|_| {}),
            on_change: None,
            chat_was_answering: Arc::new(|_, _| false),
            now: Arc::new(|| T0),
            log: None,
            timers: PullRequestFollowsDeps::default_timers(),
        });
        follows.follow(start_input(42, "chat-1")).unwrap();
        follows.follow(start_input(43, "chat-2")).unwrap();
        let f = follows.clone();
        let polling = std::thread::spawn(move || f.kick());
        wait_until(|| reader.logs_started.lock().unwrap().len() == 4);

        let mut resume_paused: Option<Box<dyn FnOnce() + Send>> = None;
        match ending {
            "shutdown" => follows.shutdown(),
            "pauseChats" => resume_paused = Some(follows.pause_chats(vec!["chat-1".into()])),
            "deleteChat" => follows.delete_chat("chat-1"),
            "stop" => {
                follows.stop("chat-1", "github.com", "acme/app", 42, PullRequestFollowEndReason::Person);
            }
            _ => {
                follows.stop("chat-1", "github.com", "acme/app", 42, PullRequestFollowEndReason::AccessChanged);
            }
        }

        {
            let cancels = reader.cancels.lock().unwrap();
            assert!(cancels["42:unit"].is_aborted(), "{ending}");
            assert!(cancels["42:integration"].is_aborted(), "{ending}");
            assert_eq!(cancels["43:unit"].is_aborted(), ending == "shutdown", "{ending}");
        }

        {
            *reader.release.0.lock().unwrap() = true;
            reader.release.1.notify_all();
        }
        polling.join().unwrap();
        if let Some(resume) = resume_paused {
            resume();
        }

        let expected_posted: Vec<&str> = if ending == "shutdown" { vec![] } else { vec!["chat-2"] };
        assert_eq!(posted.lock().unwrap().as_slice(), expected_posted.as_slice(), "{ending}");
        let chat1 = follows.all().into_iter().find(|r| r.chat_id == "chat-1");
        if ending == "deleteChat" {
            assert!(chat1.is_none());
        } else {
            assert_eq!(chat1.unwrap().notices_sent, 0);
        }
    }
}

/// ts: a workspace change suspends a due poll until commit or rollback
#[test]
fn workspace_change_suspends_due_poll() {
    let h = Harness::new(None);
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new(Mutex::new(false));
    let gate_c = Arc::clone(&gate);
    let ent_c = Arc::clone(&entered);
    h.set_answer(move |_| {
        *ent_c.lock().unwrap() = true;
        let mut g = gate_c.0.lock().unwrap();
        while !*g {
            g = gate_c.1.wait(g).unwrap();
        }
        Ok(FollowReadResult::Ok { observation: open_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    let f = h.follows.clone();
    let t = std::thread::spawn(move || f.kick());
    wait_until(|| *entered.lock().unwrap());
    let resume = h.follows.pause_chats(vec!["chat-1".into()]);
    {
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }
    t.join().unwrap();
    assert!(h.posted.lock().unwrap().is_empty());
    assert_eq!(h.follows.list("chat-1")[0].state, PullRequestFollowState::Following);

    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: open_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    resume();
    h.follows.kick();
    assert_eq!(h.posted.lock().unwrap().len(), 1);
    assert_eq!(h.posted.lock().unwrap()[0].0, "chat-1");
}

/// ts: a burst of nudges reads the follow once, after the burst settles, from the nudge timer
#[test]
fn burst_of_nudges_reads_once_after_settle() {
    let h = Harness::new(None);
    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    assert_eq!(h.reads_len(), 1);

    h.advance(MINUTE);
    for _ in 0..4 {
        assert_eq!(h.follows.nudge("chat-1", FollowNudgeKind::Action), 1);
        h.elapse(1_000);
    }
    assert_eq!(h.reads_len(), 1);
    assert_eq!(h.timers.live_count(), 1);

    h.elapse(5_000);
    assert_eq!(h.reads_len(), 2);
    assert_eq!(h.timers.live_count(), 0);
    h.elapse(30_000);
    h.follows.kick();
    assert_eq!(h.reads_len(), 2);
}

/// ts: a nudge that arrives while its follow is being read gets one more read, not more
#[test]
fn nudge_during_in_flight_read_gets_one_more_read() {
    let h = Harness::new(None);
    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    h.advance(MINUTE);

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new(Mutex::new(false));
    let gate_c = Arc::clone(&gate);
    let ent_c = Arc::clone(&entered);
    h.set_answer(move |_| {
        *ent_c.lock().unwrap() = true;
        let mut g = gate_c.0.lock().unwrap();
        while !*g {
            g = gate_c.1.wait(g).unwrap();
        }
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    h.advance(5_000);
    let f = h.follows.clone();
    let reading = std::thread::spawn(move || f.kick());
    wait_until(|| *entered.lock().unwrap());
    assert_eq!(h.reads_len(), 2);
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    {
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }
    reading.join().unwrap();
    assert_eq!(h.reads_len(), 2);

    h.elapse(30_000);
    assert_eq!(h.reads_len(), 3);
    h.elapse(MINUTE);
    assert_eq!(h.reads_len(), 3);
}

/// ts: a timed read that comes due inside a nudge's debounce does not use the nudge up
#[test]
fn timed_read_inside_nudge_debounce_preserves_nudge() {
    let h = Harness::new(None);
    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    let timed_in = h.next_check_in();

    h.advance(timed_in - 2_000);
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    h.advance(2_000);
    h.follows.kick();
    assert_eq!(h.reads_len(), 2);

    h.elapse(30_000);
    assert_eq!(h.reads_len(), 3);
    h.elapse(MINUTE);
    assert_eq!(h.reads_len(), 3);
}

/// ts: a nudge never reads sooner than the follow's minimum interval or before a rate limit lifts
#[test]
fn nudge_respects_min_interval_and_rate_limit_hold() {
    let h = Harness::new(None);
    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();

    h.follows.nudge_all(FollowNudgeKind::Ambient);
    h.elapse(10_000);
    assert_eq!(h.reads_len(), 1);

    let now_ref = Arc::clone(&h.now);
    h.set_answer(move |_| {
        Ok(FollowReadResult::Retry {
            message: "GitHub's rate limit was reached.".into(),
            retry_at: Some(now_ref.load(Ordering::SeqCst) + 20 * MINUTE),
        })
    });
    h.elapse(5 * MINUTE);
    assert_eq!(h.reads_len(), 2);

    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    h.elapse(MINUTE);
    h.elapse(10 * MINUTE);
    assert_eq!(h.reads_len(), 2);
    h.elapse(9 * MINUTE);
    assert_eq!(h.reads_len(), 3);
}

/// ts: a stopped follow sends no request, however it is nudged
#[test]
fn stopped_deleted_and_shutdown_follows_ignore_nudges() {
    let h = Harness::new(None);
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    h.advance(MINUTE);
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    assert_eq!(h.timers.live_count(), 1);
    h.follows.stop("chat-1", "github.com", "acme/app", 42, PullRequestFollowEndReason::Person);
    assert_eq!(h.timers.live_count(), 0);
    assert_eq!(h.follows.nudge("chat-1", FollowNudgeKind::Action), 0);
    assert_eq!(h.follows.nudge_all(FollowNudgeKind::Ambient), 0);
    h.elapse(60 * MINUTE);
    h.follows.kick();
    assert_eq!(h.reads_len(), 1);

    let deleted = Harness::new(None);
    deleted.follows.follow(start_input(42, "chat-1")).unwrap();
    deleted.follows.kick();
    deleted.advance(MINUTE);
    deleted.follows.nudge("chat-1", FollowNudgeKind::Action);
    deleted.follows.delete_chat("chat-1");
    deleted.follows.follow(start_input(7, "chat-2")).unwrap();
    deleted.follows.kick();
    deleted.follows.shutdown();
    assert_eq!(deleted.follows.nudge_all(FollowNudgeKind::Action), 0);
    assert_eq!(deleted.timers.live_count(), 0);
    deleted.elapse(60 * MINUTE);
    assert_eq!(deleted.reader.reads.lock().unwrap().iter().map(|r| r.number).collect::<Vec<_>>(), vec![42, 7]);
}

/// ts: a nudge waits while its chat's workspace is changing
#[test]
fn nudge_waits_while_workspace_changing() {
    let h = Harness::new(None);
    h.set_answer(|_| {
        Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    h.advance(MINUTE);
    let resume = h.follows.pause_chats(vec!["chat-1".into()]);
    h.follows.nudge("chat-1", FollowNudgeKind::Action);
    h.elapse(MINUTE);
    h.follows.kick();
    assert_eq!(h.reads_len(), 1);
    resume();
    h.follows.kick();
    assert_eq!(h.reads_len(), 2);
}

/// ts: an unchanged probe posts nothing, reads no logs and keeps the status
#[test]
fn unchanged_probe_posts_nothing_and_keeps_status() {
    let h = Harness::new(None);
    let etags = BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())]);
    let etags_c = etags.clone();
    h.set_answer(move |_| {
        Ok(FollowReadResult::Ok {
            observation: quiet_obs(),
            viewer: None,
            etags: Some(etags_c.clone()),
            probed_unchanged: false,
        })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    let before = h.follows.list("chat-1")[0].clone();
    let posted_before = h.posted.lock().unwrap().len();

    h.set_answer(|_| Ok(FollowReadResult::Unchanged));
    h.advance(h.next_check_in());
    h.follows.kick();
    assert_eq!(h.reads_len(), 2);
    assert_eq!(
        h.reader.reads.lock().unwrap()[1].probe,
        Some(FollowProbe { etags: Some(etags), skip_if_unchanged: true })
    );
    assert_eq!(h.posted.lock().unwrap().len(), posted_before);
    assert!(h.reader.log_reads.lock().unwrap().is_empty());
    let after = h.follows.list("chat-1")[0].clone();
    assert_eq!(after.status, before.status);
    assert_eq!(after.notices_sent, before.notices_sent);
    assert_eq!(h.follows.all()[0].last_checked_at, Some(h.now.load(Ordering::SeqCst)));
}

/// ts: a quiet pull request is read less and less often, and back at the normal cadence once it changes
#[test]
fn quiet_pr_backs_off_and_resets_on_change() {
    let h = Harness::new(None);
    let etags = BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())]);
    let etags_c = etags.clone();
    h.set_answer(move |_| {
        Ok(FollowReadResult::Ok {
            observation: quiet_obs(),
            viewer: None,
            etags: Some(etags_c.clone()),
            probed_unchanged: false,
        })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    assert_eq!(h.next_check_in(), 5 * MINUTE);

    h.set_answer(|_| Ok(FollowReadResult::Unchanged));
    let mut delays = Vec::new();
    for _ in 0..4 {
        h.advance(h.next_check_in());
        h.follows.kick();
        delays.push(h.next_check_in());
    }
    assert_eq!(delays, vec![5 * MINUTE, 10 * MINUTE, 10 * MINUTE, 30 * MINUTE]);

    let now_ref = Arc::clone(&h.now);
    h.set_answer(move |_| {
        let mut obs = quiet_obs();
        obs.comments.push(FollowedComment {
            id: "c1".into(),
            kind: FollowedCommentKind::Comment,
            author: "reviewer".into(),
            trusted: true,
            bot: false,
            by_viewer: false,
            own_echo: false,
            body: "Please rename this.".into(),
            url: None,
            created_at: now_ref.load(Ordering::SeqCst),
            path: None,
            review_state: None,
        });
        Ok(FollowReadResult::Ok {
            observation: obs,
            viewer: None,
            etags: Some(BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-2\"".to_owned())])),
            probed_unchanged: false,
        })
    });
    h.advance(h.next_check_in());
    h.follows.kick();
    assert!(h.posted.lock().unwrap().iter().any(|(_, n)| n.text.contains("Please rename this")));
    assert_eq!(h.next_check_in(), 5 * MINUTE);

    h.set_answer(|_| Ok(FollowReadResult::Unchanged));
    h.advance(h.next_check_in());
    h.follows.kick();
    assert_eq!(
        h.reader.reads.lock().unwrap().last().unwrap().probe.as_ref().and_then(|p| p.etags.clone()),
        Some(BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-2\"".to_owned())]))
    );
}

/// ts: checks still running keep the two-minute cadence even when nothing changes
#[test]
fn pending_checks_keep_two_minute_cadence() {
    let h = Harness::new(None);
    h.set_answer(|_| {
        let mut obs = open_obs();
        obs.checks_state = Some(ChatPullRequestChecksState::Pending);
        obs.checks =
            vec![FollowedCheck { name: "unit".into(), status: GitHubPullRequestCheckStatus::Pending, url: None }];
        Ok(FollowReadResult::Ok {
            observation: obs,
            viewer: None,
            etags: Some(BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())])),
            probed_unchanged: false,
        })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    h.set_answer(|_| Ok(FollowReadResult::Unchanged));
    for _ in 0..3 {
        h.advance(h.next_check_in());
        h.follows.kick();
        assert_eq!(h.next_check_in(), 2 * MINUTE);
    }
}

/// ts: a failing check is never probed, and a full read half an hour old is never skipped
#[test]
fn failing_check_never_probed_and_stale_full_read_never_skipped() {
    let failing = Harness::new(None);
    failing.set_answer(|_| {
        Ok(FollowReadResult::Ok {
            observation: open_obs(),
            viewer: None,
            etags: Some(BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())])),
            probed_unchanged: false,
        })
    });
    failing.follows.follow(start_input(42, "chat-1")).unwrap();
    failing.follows.kick();
    failing.advance(failing.next_check_in());
    failing.follows.kick();
    assert_eq!(failing.reader.reads.lock().unwrap()[1].probe, None);

    let stale = Harness::new(None);
    stale.set_answer(|_| {
        Ok(FollowReadResult::Ok {
            observation: quiet_obs(),
            viewer: None,
            etags: Some(BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())])),
            probed_unchanged: false,
        })
    });
    stale.follows.follow(start_input(42, "chat-1")).unwrap();
    stale.follows.kick();
    stale.set_answer(|_| Ok(FollowReadResult::Unchanged));
    for _ in 0..3 {
        stale.advance(stale.next_check_in());
        stale.follows.kick();
    }
    assert_eq!(stale.next_check_in(), 10 * MINUTE);
    stale.advance(stale.next_check_in());
    stale.follows.kick();
    assert_eq!(
        stale.reader.reads.lock().unwrap().last().unwrap().probe.as_ref().map(|p| p.skip_if_unchanged),
        Some(false)
    );
}

/// ts: a probe that comes back after the full read fell due is followed by the full read at once
#[test]
fn late_probe_triggers_full_read_immediately() {
    let h = Harness::new(None);
    let etags = BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())]);
    let etags_c = etags.clone();
    h.set_answer(move |_| {
        Ok(FollowReadResult::Ok {
            observation: quiet_obs(),
            viewer: None,
            etags: Some(etags_c.clone()),
            probed_unchanged: false,
        })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    h.set_answer(|_| Ok(FollowReadResult::Unchanged));
    for _ in 0..2 {
        h.advance(h.next_check_in());
        h.follows.kick();
    }
    h.advance(h.next_check_in());
    let full_read_at = h.now.load(Ordering::SeqCst) - 20 * MINUTE;
    let before = h.reads_len();
    let reads_ref = Arc::clone(&h.reader);
    let now_ref = Arc::clone(&h.now);
    h.set_answer(move |_| {
        let skip = reads_ref.reads.lock().unwrap().last().unwrap().probe.as_ref().is_some_and(|p| p.skip_if_unchanged);
        if !skip {
            return Ok(FollowReadResult::Ok {
                observation: quiet_obs(),
                viewer: None,
                etags: Some(etags.clone()),
                probed_unchanged: false,
            });
        }
        now_ref.fetch_add(11 * MINUTE, Ordering::SeqCst);
        Ok(FollowReadResult::Unchanged)
    });
    h.follows.kick();
    let looks: Vec<(i64, Option<bool>)> = h
        .reader
        .reads
        .lock()
        .unwrap()
        .iter()
        .skip(before)
        .map(|r| (r.at - full_read_at, r.probe.as_ref().map(|p| p.skip_if_unchanged)))
        .collect();
    assert_eq!(looks, vec![(20 * MINUTE, Some(true)), (31 * MINUTE, Some(false))]);
}

/// ts: a forced full read that found what the probe said, nothing new, keeps backing off
#[test]
fn forced_full_read_probed_unchanged_keeps_backing_off() {
    let h = Harness::new(None);
    let etags = BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())]);
    let etags_c = etags.clone();
    h.set_answer(move |_| {
        Ok(FollowReadResult::Ok {
            observation: quiet_obs(),
            viewer: None,
            etags: Some(etags_c.clone()),
            probed_unchanged: false,
        })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    h.set_answer(move |_| {
        Ok(FollowReadResult::Ok {
            observation: quiet_obs(),
            viewer: None,
            etags: Some(etags.clone()),
            probed_unchanged: true,
        })
    });
    h.advance(h.next_check_in());
    h.follows.kick();
    h.advance(h.next_check_in());
    h.follows.kick();
    assert_eq!(h.next_check_in(), 10 * MINUTE);
}

/// ts: a pull request still failing after its hour card goes back to cheap probes
#[test]
fn failing_after_hour_card_resumes_probes() {
    let h = Harness::new(None);
    let etags = BTreeMap::from([(PR_PATH.to_owned(), "W/\"pr-1\"".to_owned())]);
    let etags_c = etags.clone();
    h.set_answer(move |_| {
        Ok(FollowReadResult::Ok {
            observation: open_obs(),
            viewer: None,
            etags: Some(etags_c.clone()),
            probed_unchanged: false,
        })
    });
    h.follows.follow(start_input(42, "chat-1")).unwrap();
    h.follows.kick();
    while !h.posted.lock().unwrap().iter().any(|(_, n)| n.notice.title == "Still failing after an hour") {
        h.advance(h.next_check_in());
        h.follows.kick();
        assert_eq!(h.reader.reads.lock().unwrap().last().unwrap().probe, None);
        assert!(h.now.load(Ordering::SeqCst) - T0 <= 2 * 60 * MINUTE);
    }
    h.advance(h.next_check_in());
    h.follows.kick();
    assert!(h.reader.reads.lock().unwrap().last().unwrap().probe.is_some());

    h.set_answer(|_| Ok(FollowReadResult::Unchanged));
    let posted_before = h.posted.lock().unwrap().len();
    h.advance(h.next_check_in());
    h.follows.kick();
    assert_eq!(
        h.reader.reads.lock().unwrap().last().unwrap().probe,
        Some(FollowProbe { etags: Some(etags), skip_if_unchanged: true })
    );
    assert_eq!(h.posted.lock().unwrap().len(), posted_before);
    assert_eq!(h.follows.list("chat-1")[0].state, PullRequestFollowState::Following);
}

/// ts: tick polls up to four due pull requests concurrently in dueAt order without re-claiming in-flight follows
#[test]
fn tick_polls_up_to_four_concurrently_in_due_at_order() {
    struct ConcReader {
        started: Mutex<Vec<u64>>,
        in_flight: Mutex<(usize, usize)>,
        gates: Mutex<HashMap<u64, Arc<(Mutex<bool>, Condvar)>>>,
    }

    impl FollowReader for ConcReader {
        fn read(
            &self,
            target: &FollowTarget,
            _cancel: Option<&CancelToken>,
            _probe: Option<&FollowProbe>,
        ) -> Result<FollowReadResult, GitHubApiError> {
            self.started.lock().unwrap().push(target.number);
            {
                let mut g = self.in_flight.lock().unwrap();
                g.0 += 1;
                g.1 = g.1.max(g.0);
            }
            let cell = Arc::new((Mutex::new(false), Condvar::new()));
            self.gates.lock().unwrap().insert(target.number, Arc::clone(&cell));
            {
                let mut open = cell.0.lock().unwrap();
                while !*open {
                    open = cell.1.wait(open).unwrap();
                }
            }
            self.in_flight.lock().unwrap().0 -= 1;
            Ok(FollowReadResult::Ok { observation: quiet_obs(), viewer: None, etags: None, probed_unchanged: false })
        }

        fn job_log_tail(&self, _: &str, _: &str, _: &FollowedCheck, _: Option<&CancelToken>) -> Option<String> {
            None
        }
    }

    let reader = Arc::new(ConcReader {
        started: Mutex::new(Vec::new()),
        in_flight: Mutex::new((0, 0)),
        gates: Mutex::new(HashMap::new()),
    });
    let follows = PullRequestFollows::new(PullRequestFollowsDeps {
        reader: Arc::clone(&reader) as Arc<dyn FollowReader>,
        post: Arc::new(|_, _| {}),
        persist: Arc::new(|_| {}),
        on_change: None,
        chat_was_answering: Arc::new(|_, _| false),
        now: Arc::new(|| T0),
        log: None,
        timers: PullRequestFollowsDeps::default_timers(),
    });

    let records: Vec<_> = [50u64, 20, 60, 10, 40, 30]
        .into_iter()
        .map(|n| {
            let mut r = new_follow_record(NewFollowInput {
                chat_id: format!("chat-{n}"),
                host: "github.com".into(),
                repository: "acme/app".into(),
                number: n,
                url: format!("https://github.com/acme/app/pull/{n}"),
                title: None,
                started_by: FollowStartedBy::Agent,
                now: T0 - 1_000,
            });
            r.next_check_at = T0 - (100 - n as i64);
            r
        })
        .collect();
    follows.restore(&records);

    let f = follows.clone();
    let sweep = std::thread::spawn(move || f.kick());
    wait_until(|| reader.gates.lock().unwrap().len() == 4);
    assert_eq!(MAX_CONCURRENT_FOLLOW_POLLS, 4);
    let mut first_four = reader.started.lock().unwrap().clone();
    first_four.sort();
    assert_eq!(first_four, vec![10, 20, 30, 40]);
    assert_eq!(reader.in_flight.lock().unwrap().0, 4);

    // Kicking again while saturated does not exceed 4.
    follows.kick_background();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(reader.started.lock().unwrap().len(), 4);

    let release = |n: u64| {
        let cell = Arc::clone(&reader.gates.lock().unwrap()[&n]);
        *cell.0.lock().unwrap() = true;
        cell.1.notify_all();
    };
    release(20);
    wait_until(|| reader.gates.lock().unwrap().contains_key(&50));
    release(40);
    wait_until(|| reader.gates.lock().unwrap().contains_key(&60));
    assert_eq!(reader.in_flight.lock().unwrap().1, 4);

    for n in [10, 30, 50, 60] {
        release(n);
    }
    sweep.join().unwrap();
    assert_eq!(reader.in_flight.lock().unwrap().0, 0);
    assert_eq!(reader.started.lock().unwrap().len(), 6);
}

struct StaticCreds;
impl GitHubCredentialProvider for StaticCreds {
    fn resolve(&self, host: &str) -> GitHubCredentialResult {
        GitHubCredentialResult::Ok(GitHubCredential {
            host: host.to_owned(),
            token: "tok".into(),
            source: GitHubCredentialSourceKind::Gh,
            fingerprint: "fp-1".into(),
        })
    }
    fn invalidate(&self, _host: &str, _fingerprint: Option<&str>) {}
}

struct FixedClock(i64);
impl aiden_core::Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.0.max(0) as u64)
    }
}

/// ts: multi-PR polling through GitHubApi cuts 304 sweeps to 1 wave and 3-PR active sweeps to 6 or fewer waves
#[test]
fn multi_pr_polling_through_github_api_waves() {
    struct HeldReq {
        req: HttpRequest,
        resp: Arc<(Mutex<Option<HttpResponse>>, Condvar)>,
    }
    struct WaveTransport {
        queued: Mutex<Vec<HeldReq>>,
    }
    impl GitHubTransport for WaveTransport {
        fn send(&self, req: HttpRequest) -> Result<HttpResponse, TransportError> {
            let cell = Arc::new((Mutex::new(None), Condvar::new()));
            self.queued.lock().unwrap().push(HeldReq { req, resp: Arc::clone(&cell) });
            let mut g = cell.0.lock().unwrap();
            while g.is_none() {
                g = cell.1.wait(g).unwrap();
            }
            Ok(g.take().unwrap())
        }
    }

    let transport = Arc::new(WaveTransport { queued: Mutex::new(Vec::new()) });
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(FixedClock(T0));
    let gate = Arc::new(GitHubRateLimitGate::new(Some(Arc::clone(&clock)), None));
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        gate: Some(gate),
        credentials: Arc::new(StaticCreds),
        transport: Some(Arc::clone(&transport) as Arc<dyn GitHubTransport>),
        clock: Some(clock),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let posted = Arc::new(Mutex::new(Vec::<(String, FollowNotice)>::new()));
    let posted_c = Arc::clone(&posted);
    let follows = PullRequestFollows::new(PullRequestFollowsDeps {
        reader: Arc::new(PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0))),
        post: Arc::new(move |c, n| posted_c.lock().unwrap().push((c.to_owned(), n))),
        persist: Arc::new(|_| {}),
        on_change: None,
        chat_was_answering: Arc::new(|_, _| false),
        now: Arc::new(|| T0),
        log: None,
        timers: PullRequestFollowsDeps::default_timers(),
    });

    let etags_for = |num: u64, head: &str| {
        BTreeMap::from([
            (format!("/repos/acme/app/pulls/{num}"), format!("W/\"pr-{num}\"")),
            (
                format!("/repos/acme/app/commits/{head}/check-runs?per_page=100&filter=latest"),
                format!("W/\"cr-{num}\""),
            ),
            (format!("/repos/acme/app/commits/{head}/status"), format!("W/\"st-{num}\"")),
        ])
    };

    // 1. Unchanged 304 sweep for 1 PR completes in 1 wave.
    let head1 = "a".repeat(40);
    let mut rec1 = new_follow_record(NewFollowInput {
        chat_id: "chat-1".into(),
        host: "github.com".into(),
        repository: "acme/app".into(),
        number: 1,
        url: "https://github.com/acme/app/pull/1".into(),
        title: None,
        started_by: FollowStartedBy::Agent,
        now: T0 - 10 * MINUTE,
    });
    rec1.head_sha = Some(head1.clone());
    rec1.reported_pass_sha = Some(head1.clone());
    rec1.status = Some("Checks passed".into());
    rec1.etags = Some(etags_for(1, &head1));
    rec1.etags_at = Some(T0 - 5 * MINUTE);
    rec1.last_checked_at = Some(T0 - 5 * MINUTE);
    rec1.next_check_at = T0;
    follows.restore(&[rec1]);

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_c = Arc::clone(&done);
    let f = follows.clone();
    let t = std::thread::spawn(move || {
        f.kick();
        done_c.store(true, Ordering::SeqCst);
    });
    wait_until(|| transport.queued.lock().unwrap().len() == 3);
    let mut waves = 0usize;
    while !done.load(Ordering::SeqCst) {
        let batch: Vec<HeldReq> = std::mem::take(&mut *transport.queued.lock().unwrap());
        if !batch.is_empty() {
            waves += 1;
            for item in batch {
                let etag = item.req.headers.get("If-None-Match").cloned().unwrap_or_else(|| "W/\"same\"".into());
                *item.resp.0.lock().unwrap() = Some(HttpResponse {
                    status: 304,
                    headers: BTreeMap::from([("etag".into(), etag)]),
                    body: String::new(),
                });
                item.resp.1.notify_all();
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    t.join().unwrap();
    assert_eq!(waves, 1);
    assert!(posted.lock().unwrap().is_empty());

    // 2. Active sweep of 3 PRs with 4 shared reviewers and 3 failed jobs completes in <= 6 waves.
    follows.delete_chat("chat-1");
    let heads = HashMap::from([(101u64, "b".repeat(40)), (102u64, "c".repeat(40)), (103u64, "d".repeat(40))]);
    let recs: Vec<_> = [101u64, 102, 103]
        .into_iter()
        .enumerate()
        .map(|(i, num)| {
            let old_head = (i + 1).to_string().repeat(40);
            let mut r = new_follow_record(NewFollowInput {
                chat_id: format!("chat-{}", i + 1),
                host: "github.com".into(),
                repository: "acme/app".into(),
                number: num,
                url: format!("https://github.com/acme/app/pull/{num}"),
                title: None,
                started_by: FollowStartedBy::Agent,
                now: T0 - 10 * MINUTE,
            });
            r.head_sha = Some(old_head.clone());
            r.etags = Some(etags_for(num, &old_head));
            r.etags_at = Some(T0 - 5 * MINUTE);
            r.last_checked_at = Some(T0 - 5 * MINUTE);
            r.next_check_at = T0;
            r
        })
        .collect();
    follows.restore(&recs);

    let done2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2_c = Arc::clone(&done2);
    let f2 = follows.clone();
    let t2 = std::thread::spawn(move || {
        f2.kick();
        done2_c.store(true, Ordering::SeqCst);
    });
    let mut perm_calls = Vec::new();
    waves = 0;
    while !done2.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(25));
        let batch: Vec<HeldReq> = std::mem::take(&mut *transport.queued.lock().unwrap());
        if batch.is_empty() {
            continue;
        }
        waves += 1;
        for item in batch {
            let parsed = url::Url::parse(&item.req.url).unwrap();
            let path = parsed.path();
            let resp = if path == "/graphql" {
                let body: serde_json::Value = serde_json::from_str(item.req.body.as_deref().unwrap_or("{}")).unwrap();
                let num = body["variables"]["number"].as_u64().unwrap_or(101);
                let head = &heads[&num];
                let comments: Vec<_> = ["rev1", "rev2", "rev3", "rev4"]
                    .iter()
                    .enumerate()
                    .map(|(idx, login)| {
                        json!({
                            "id": format!("c-{num}-{login}"),
                            "body": format!("Finding from {login} on {num}"),
                            "author": { "__typename": "User", "login": login },
                            "authorAssociation": if idx % 2 == 0 { "MEMBER" } else { "COLLABORATOR" },
                            "createdAt": "2026-10-26T12:00:00Z"
                        })
                    })
                    .collect();
                HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
                    body: json!({
                        "data": {
                            "rateLimit": { "limit": 5000, "remaining": 4990, "cost": 1, "resetAt": "2026-10-26T13:00:00Z" },
                            "viewer": { "login": "sambit" },
                            "repository": {
                                "nameWithOwner": "acme/app",
                                "owner": { "login": "acme" },
                                "pullRequest": {
                                    "number": num,
                                    "title": format!("PR {num}"),
                                    "url": format!("https://github.com/acme/app/pull/{num}"),
                                    "state": "OPEN",
                                    "isDraft": false,
                                    "headRefName": format!("feat-{num}"),
                                    "baseRefName": "main",
                                    "headRefOid": head,
                                    "author": { "login": "sambit" },
                                    "mergeable": "MERGEABLE",
                                    "updatedAt": "2026-10-26T12:00:00Z",
                                    "headRepositoryOwner": { "login": "acme" },
                                    "commits": {
                                        "nodes": [{
                                            "commit": {
                                                "statusCheckRollup": {
                                                    "state": "FAILURE",
                                                    "contexts": {
                                                        "pageInfo": { "hasNextPage": false },
                                                        "nodes": [{
                                                            "__typename": "CheckRun",
                                                            "name": format!("ci-{num}"),
                                                            "status": "COMPLETED",
                                                            "conclusion": "FAILURE",
                                                            "detailsUrl": format!("https://github.com/acme/app/actions/runs/{num}/job/{}", num * 10)
                                                        }]
                                                    }
                                                }
                                            }
                                        }]
                                    },
                                    "comments": { "nodes": comments },
                                    "reviews": { "nodes": [] }
                                }
                            }
                        }
                    })
                    .to_string(),
                }
            } else if path.ends_with("/permission") && path.contains("/collaborators/") {
                let login = path.strip_suffix("/permission").unwrap().rsplit('/').next().unwrap().to_owned();
                perm_calls.push(login);
                HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
                    body: json!({ "permission": "write" }).to_string(),
                }
            } else if path.ends_with("/logs") {
                HttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: format!("2026-10-26T12:00:00Z failure in {path}\n"),
                }
            } else {
                HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("etag".into(), "W/\"changed\"".into())]),
                    body: "{}".into(),
                }
            };
            *item.resp.0.lock().unwrap() = Some(resp);
            item.resp.1.notify_all();
        }
    }
    t2.join().unwrap();
    assert!(waves <= 6, "expected <= 6 waves, observed {waves}");
    perm_calls.sort();
    assert_eq!(perm_calls, vec!["rev1", "rev2", "rev3", "rev4"]);
    let p = posted.lock().unwrap();
    assert_eq!(p.iter().filter(|(_, n)| n.notice.title == "A check failed").count(), 3);
    assert_eq!(p.iter().filter(|(_, n)| n.notice.title.contains("new comments")).count(), 3);
}

/// ts: interactive GitHub reads start immediately and ahead of queued follow probes while follow polling is saturated
#[test]
fn interactive_reads_preempt_saturated_follow_probes() {
    struct Held {
        url: String,
        if_none_match: Option<String>,
        resp: Arc<(Mutex<Option<HttpResponse>>, Condvar)>,
    }
    struct PriorityTransport {
        held: Mutex<Vec<Held>>,
        started_urls: Mutex<Vec<String>>,
        bg_counts: Mutex<(usize, usize)>,
    }

    fn is_interactive_url(url: &str) -> bool {
        let p = url::Url::parse(url).map(|u| u.path().to_owned()).unwrap_or_default();
        p == "/graphql" || p.starts_with("/interactive/")
    }

    impl GitHubTransport for PriorityTransport {
        fn send(&self, req: HttpRequest) -> Result<HttpResponse, TransportError> {
            let bg = !is_interactive_url(&req.url);
            self.started_urls.lock().unwrap().push(req.url.clone());
            if bg {
                let mut g = self.bg_counts.lock().unwrap();
                g.0 += 1;
                g.1 = g.1.max(g.0);
            }
            let cell = Arc::new((Mutex::new(None), Condvar::new()));
            let inm = req.headers.get("If-None-Match").cloned();
            self.held.lock().unwrap().push(Held { url: req.url, if_none_match: inm, resp: Arc::clone(&cell) });
            let mut g = cell.0.lock().unwrap();
            while g.is_none() {
                g = cell.1.wait(g).unwrap();
            }
            if bg {
                self.bg_counts.lock().unwrap().0 -= 1;
            }
            Ok(g.take().unwrap())
        }
    }

    let transport = Arc::new(PriorityTransport {
        held: Mutex::new(Vec::new()),
        started_urls: Mutex::new(Vec::new()),
        bg_counts: Mutex::new((0, 0)),
    });
    let clock: Arc<dyn aiden_core::Clock> = Arc::new(FixedClock(T0));
    let gate = Arc::new(GitHubRateLimitGate::new(Some(Arc::clone(&clock)), None));
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        gate: Some(gate),
        credentials: Arc::new(StaticCreds),
        transport: Some(Arc::clone(&transport) as Arc<dyn GitHubTransport>),
        clock: Some(clock),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let follows = PullRequestFollows::new(PullRequestFollowsDeps {
        reader: Arc::new(PullRequestFollowReader::new(Arc::clone(&api) as Arc<dyn FollowGitHubApi>, Arc::new(|| T0))),
        post: Arc::new(|_, _| {}),
        persist: Arc::new(|_| {}),
        on_change: None,
        chat_was_answering: Arc::new(|_, _| false),
        now: Arc::new(|| T0),
        log: None,
        timers: PullRequestFollowsDeps::default_timers(),
    });

    let recs: Vec<_> = (1u64..=4)
        .map(|n| {
            let head = n.to_string().repeat(40);
            let mut r = new_follow_record(NewFollowInput {
                chat_id: format!("chat-{n}"),
                host: "github.com".into(),
                repository: "acme/app".into(),
                number: n,
                url: format!("https://github.com/acme/app/pull/{n}"),
                title: None,
                started_by: FollowStartedBy::Agent,
                now: T0 - 10 * MINUTE,
            });
            r.head_sha = Some(head.clone());
            r.reported_pass_sha = Some(head.clone());
            r.status = Some("Checks passed".into());
            r.etags = Some(BTreeMap::from([
                (format!("/repos/acme/app/pulls/{n}"), format!("W/\"pr-{n}\"")),
                (
                    format!("/repos/acme/app/commits/{head}/check-runs?per_page=100&filter=latest"),
                    format!("W/\"cr-{n}\""),
                ),
                (format!("/repos/acme/app/commits/{head}/status"), format!("W/\"st-{n}\"")),
            ]));
            r.etags_at = Some(T0 - 5 * MINUTE);
            r.last_checked_at = Some(T0 - 5 * MINUTE);
            r.next_check_at = T0;
            r
        })
        .collect();
    follows.restore(&recs);

    let f = follows.clone();
    let sweep = std::thread::spawn(move || f.kick());
    wait_until(|| transport.held.lock().unwrap().len() == 6);
    assert_eq!(transport.bg_counts.lock().unwrap().0, 6);

    // Submit 3 interactive reads while all 6 background slots are full and 6 more probes are queued.
    let api1 = Arc::clone(&api);
    let igql = std::thread::spawn(move || {
        api1.graphql(GitHubGraphQlRequest {
            host: "github.com".into(),
            operation: "pr.summary".into(),
            query: "query InteractivePr { viewer { login } }".into(),
            variables: Some(json!({})),
            interactive: true,
            cancel: None,
            timeout_ms: None,
        })
    });
    let api2 = Arc::clone(&api);
    let irest1 = std::thread::spawn(move || {
        api2.rest(GitHubRestRequest {
            host: "github.com".into(),
            operation: "pr.detail".into(),
            method: "GET".into(),
            path: "/interactive/1".into(),
            body: None,
            accept: None,
            text: false,
            if_none_match: None,
            interactive: true,
            cancel: None,
            timeout_ms: None,
        })
    });
    // Wait for first two interactive reads to occupy the 2 reserved slots before submitting the 3rd.
    wait_until(|| transport.held.lock().unwrap().len() == 8);
    let api3 = Arc::clone(&api);
    let irest2 = std::thread::spawn(move || {
        api3.rest(GitHubRestRequest {
            host: "github.com".into(),
            operation: "pr.detail".into(),
            method: "GET".into(),
            path: "/interactive/2".into(),
            body: None,
            accept: None,
            text: false,
            if_none_match: None,
            interactive: true,
            cancel: None,
            timeout_ms: None,
        })
    });
    std::thread::sleep(std::time::Duration::from_millis(25));

    // Complete one background probe: the 3rd interactive read preempts the 6 queued background probes.
    {
        let mut held = transport.held.lock().unwrap();
        let idx = held.iter().position(|h| !is_interactive_url(&h.url)).expect("bg probe");
        let item = held.remove(idx);
        *item.resp.0.lock().unwrap() = Some(HttpResponse {
            status: 304,
            headers: BTreeMap::from([("etag".into(), item.if_none_match.unwrap_or_else(|| "W/\"same\"".into()))]),
            body: String::new(),
        });
        item.resp.1.notify_all();
    }
    wait_until(|| transport.started_urls.lock().unwrap().iter().any(|u| u.ends_with("/interactive/2")));
    assert_eq!(transport.started_urls.lock().unwrap().iter().filter(|u| !is_interactive_url(u)).count(), 6);

    // Drain everything until all 12 background probes + 3 interactive reads complete.
    loop {
        let next = {
            let mut held = transport.held.lock().unwrap();
            if held.is_empty() { None } else { Some(held.remove(0)) }
        };
        if let Some(item) = next {
            let path = url::Url::parse(&item.url).unwrap().path().to_owned();
            let resp = if path == "/graphql" {
                HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
                    body: json!({
                        "data": {
                            "rateLimit": { "limit": 5000, "remaining": 4999, "cost": 1, "resetAt": "2026-10-26T13:00:00Z" },
                            "viewer": { "login": "sambit" }
                        }
                    })
                    .to_string(),
                }
            } else if path.starts_with("/interactive/") {
                HttpResponse {
                    status: 200,
                    headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
                    body: json!({ "ok": true }).to_string(),
                }
            } else {
                HttpResponse {
                    status: 304,
                    headers: BTreeMap::from([(
                        "etag".into(),
                        item.if_none_match.unwrap_or_else(|| "W/\"same\"".into()),
                    )]),
                    body: String::new(),
                }
            };
            *item.resp.0.lock().unwrap() = Some(resp);
            item.resp.1.notify_all();
        } else if transport.started_urls.lock().unwrap().len() >= 15 {
            break;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    assert!(matches!(igql.join().unwrap().unwrap(), GitHubApiResult::Ok { .. }));
    assert!(matches!(irest1.join().unwrap().unwrap(), GitHubApiResult::Ok { .. }));
    assert!(matches!(irest2.join().unwrap().unwrap(), GitHubApiResult::Ok { .. }));
    sweep.join().unwrap();
    assert_eq!(transport.bg_counts.lock().unwrap().1, 6);
    assert_eq!(transport.started_urls.lock().unwrap().iter().filter(|u| !is_interactive_url(u)).count(), 12);
}
