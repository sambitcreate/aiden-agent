//! port-of: main/services/github/github-replay.test.ts

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_github::api::{GitHubApi, GitHubApiOptions};
use aiden_github::chat_pr_service::{
    ChatPullRequestService, ChatPullRequestServiceDeps, DetectAfterPushInput, GitInfoLike,
};
use aiden_github::chat_pull_requests::{
    ChatPullRequestChecksState, ChatPullRequestLink, ChatPullRequestSnapshot, ChatPullRequestSource,
    ChatPullRequestState,
};
use aiden_github::fake_server::{FakeCheck, FakeGitHub, FakePullRequest};
use aiden_github::local_repository::{
    LocalGitHubRepository, LocalRepositoryAvailability, LocalRepositoryResult, RepositoryResolver,
};
use aiden_github::pr_reader::{BatchedPullRequestReader, BatchedPullRequestReaderOptions};
use aiden_github::pr_service::{GitHubPullRequestService, GitHubPullRequestServiceOptions};
use aiden_github::request_gate::GitHubRateLimitGate;
use aiden_github::store::ChatPullRequestStore;
use tempfile::TempDir;

use crate::support::{ManualClock, RecordingTransport, fixed_creds};

const MINUTE: i64 = 60_000;
const SIDEBAR_POLL_MS: i64 = 5 * MINUTE;
const SIDEBAR_STALE_MS: i64 = MINUTE;
const CHAT_CURRENT_STALE_MS: i64 = 30_000;
const GH_BASELINE_CALLS: usize = 73;

#[derive(Clone)]
struct ReplayWorkspace {
    id: &'static str,
    folder: &'static str,
    repository: &'static str,
    branch: &'static str,
    pull_request: u64,
}

#[derive(Clone)]
struct ReplayChat {
    id: &'static str,
    workspace_id: &'static str,
    links: &'static [u64],
}

const WORKSPACES: &[ReplayWorkspace] = &[
    ReplayWorkspace {
        id: "ws1",
        folder: "/work/ws1",
        repository: "acme/app1",
        branch: "feature/one",
        pull_request: 101,
    },
    ReplayWorkspace {
        id: "ws2",
        folder: "/work/ws2",
        repository: "acme/app2",
        branch: "feature/two",
        pull_request: 102,
    },
    ReplayWorkspace {
        id: "ws3",
        folder: "/work/ws3",
        repository: "acme/app3",
        branch: "feature/three",
        pull_request: 103,
    },
    ReplayWorkspace {
        id: "ws4",
        folder: "/work/ws4",
        repository: "acme/shared",
        branch: "feature/four",
        pull_request: 104,
    },
    ReplayWorkspace {
        id: "ws5",
        folder: "/work/ws5",
        repository: "acme/shared",
        branch: "feature/five",
        pull_request: 105,
    },
];

const CHATS: &[ReplayChat] = &[
    ReplayChat { id: "chat-one", workspace_id: "ws1", links: &[101, 201, 202, 203] },
    ReplayChat { id: "chat-two", workspace_id: "ws2", links: &[102, 211, 212, 213] },
    ReplayChat { id: "chat-four", workspace_id: "ws4", links: &[104, 221, 222, 223] },
];

#[derive(Clone)]
struct ReplayPr {
    repository: String,
    number: u64,
    head_branch: String,
    checks: &'static str,
    head_sha: String,
    title: String,
}

struct ReplayWorld {
    prs: HashMap<String, ReplayPr>,
    pushed: HashMap<String, String>,
}

impl ReplayWorld {
    fn new() -> Self {
        let mut world = Self { prs: HashMap::new(), pushed: HashMap::new() };
        for ws in WORKSPACES {
            world.add(ws.repository, ws.pull_request, ws.branch);
            world.pushed.insert(ws.id.into(), format!("{:a>40}", ws.pull_request));
        }
        for chat in CHATS {
            let ws = WORKSPACES.iter().find(|w| w.id == chat.workspace_id).expect("ws");
            for &num in chat.links {
                let k = format!("{}#{num}", ws.repository);
                if !world.prs.contains_key(&k) {
                    world.add(ws.repository, num, &format!("topic/{num}"));
                }
            }
        }
        world
    }

    fn add(&mut self, repo: &str, num: u64, branch: &str) {
        self.prs.insert(
            format!("{repo}#{num}"),
            ReplayPr {
                repository: repo.into(),
                number: num,
                head_branch: branch.into(),
                checks: "passing",
                head_sha: format!("{:c>40}", num),
                title: format!("Change {num}"),
            },
        );
    }

    fn push(&mut self, ws_id: &str, now_ms: i64) {
        let ws = WORKSPACES.iter().find(|w| w.id == ws_id).expect("ws");
        let raw = format!("{:b>40}", format!("{now_ms}{}", ws.pull_request));
        let sha = raw[raw.len() - 40..].to_owned();
        self.pushed.insert(ws_id.into(), sha.clone());
        if let Some(pr) = self.prs.get_mut(&format!("{}#{}", ws.repository, ws.pull_request)) {
            pr.head_sha = sha;
            pr.checks = "pending";
        }
    }

    fn to_fake_prs(&self) -> Vec<FakePullRequest> {
        self.prs
            .values()
            .map(|e| FakePullRequest {
                repository: e.repository.clone(),
                number: e.number,
                title: e.title.clone(),
                state: "OPEN".into(),
                is_draft: false,
                head_ref_name: e.head_branch.clone(),
                base_ref_name: "main".into(),
                head_ref_oid: e.head_sha.clone(),
                head_owner: "acme".into(),
                checks: vec![if e.checks == "pending" {
                    FakeCheck { name: "ci".into(), status: "IN_PROGRESS".into(), conclusion: None }
                } else {
                    FakeCheck {
                        name: "ci".into(),
                        status: "COMPLETED".into(),
                        conclusion: Some(if e.checks == "passing" { "SUCCESS" } else { "FAILURE" }.into()),
                    }
                }],
                created_at: e.number as i64,
                updated_at: e.number as i64,
            })
            .collect()
    }
}

struct ReplayRepoResolver {
    world: Arc<Mutex<ReplayWorld>>,
}

impl RepositoryResolver for ReplayRepoResolver {
    fn resolve(&self, cwd: &Path) -> LocalRepositoryResult {
        let folder = cwd.to_string_lossy();
        let Some(ws) = WORKSPACES.iter().find(|w| w.folder == folder) else {
            return LocalRepositoryResult::Err {
                availability: LocalRepositoryAvailability::NotRepo,
                message: "not a repository".into(),
            };
        };
        let (owner, name) = ws.repository.split_once('/').expect("repo");
        let head_sha = self.world.lock().expect("lock").pushed.get(ws.id).cloned();
        LocalRepositoryResult::Ok(LocalGitHubRepository {
            host: "github.com".into(),
            owner: owner.into(),
            name: name.into(),
            branch: Some(ws.branch.into()),
            head_branch: Some(ws.branch.into()),
            head_owner: Some("acme".into()),
            head_sha,
        })
    }
}

struct QueryTrack {
    last_fetch_at: i64,
    next_poll_at: i64,
    stale_ms: i64,
    poll_ms: Option<i64>,
    active: bool,
}

impl QueryTrack {
    fn new(stale_ms: i64, poll_ms: Option<i64>) -> Self {
        Self { last_fetch_at: i64::MIN / 2, next_poll_at: i64::MAX / 2, stale_ms, poll_ms, active: false }
    }
    fn mount(&mut self, now: i64) -> bool {
        self.active = true;
        if let Some(p) = self.poll_ms {
            self.next_poll_at = now + p;
        }
        self.refetch_if_stale(now)
    }
    fn refetch_if_stale(&mut self, now: i64) -> bool {
        if !self.active || now - self.last_fetch_at < self.stale_ms {
            return false;
        }
        self.last_fetch_at = now;
        true
    }
    fn poll_due(&mut self, now: i64) -> bool {
        if !self.active || now < self.next_poll_at {
            return false;
        }
        if let Some(p) = self.poll_ms {
            self.next_poll_at += p;
            self.last_fetch_at = now;
            return true;
        }
        false
    }
}

/// ts: a 30-minute session makes at least 70% fewer GitHub calls than the gh implementation
#[test]
fn a_30_minute_session_makes_at_least_70_percent_fewer_github_calls_than_the_gh_implementation() {
    let dir = TempDir::new().expect("tempdir");
    let world = Arc::new(Mutex::new(ReplayWorld::new()));
    let clock = ManualClock::new(0);
    let repos: Vec<String> = WORKSPACES.iter().map(|w| w.repository.to_owned()).collect();
    let github = FakeGitHub::new("github.com", repos, vec![], Some(clock.clone()));
    let gh_cb = Arc::clone(&github);
    let world_cb = Arc::clone(&world);
    let transport = RecordingTransport::new(move |_, req| {
        gh_cb.set_pull_requests(world_cb.lock().expect("lock").to_fake_prs());
        Ok(gh_cb.answer(req))
    });
    let api = Arc::new(GitHubApi::new(GitHubApiOptions {
        credentials: fixed_creds(&[("github.com", "token-a")]),
        gate: Some(Arc::new(GitHubRateLimitGate::new(Some(clock.clone()), None))),
        transport: Some(transport.clone()),
        clock: Some(clock.clone()),
        concurrency: None,
        background_concurrency: None,
        timeout_ms: None,
        max_response_bytes: None,
        user_agent: None,
    }));
    let reader = BatchedPullRequestReader::new(BatchedPullRequestReaderOptions {
        api,
        clock: Some(clock.clone()),
        window_ms: Some(15),
        max_entries: None,
    });
    let pr_service = Arc::new(GitHubPullRequestService::new(GitHubPullRequestServiceOptions {
        reader: Arc::new(reader),
        repositories: Arc::new(ReplayRepoResolver { world: Arc::clone(&world) }),
        runner: None,
        resolve_binary: None,
        create_timeout_ms: None,
        max_buffer_bytes: None,
    }));

    let notifications = Arc::new(AtomicUsize::new(0));
    let notif_cb = Arc::clone(&notifications);
    let store = ChatPullRequestStore::at(dir.path());
    for chat in CHATS {
        let ws = WORKSPACES.iter().find(|w| w.id == chat.workspace_id).expect("ws");
        for &num in chat.links {
            let entry = world.lock().expect("lock").prs.get(&format!("{}#{num}", ws.repository)).cloned().expect("pr");
            store
                .link(
                    chat.id,
                    &ChatPullRequestLink {
                        host: "github.com".into(),
                        repository: ws.repository.into(),
                        number: num,
                        url: format!("https://github.com/{}/pull/{num}", ws.repository),
                        source: ChatPullRequestSource::Manual,
                        linked_at: 1,
                        snapshot: Some(ChatPullRequestSnapshot {
                            title: entry.title,
                            state: ChatPullRequestState::Open,
                            is_draft: None,
                            head_branch: entry.head_branch,
                            base_branch: "main".into(),
                            head_sha: Some(entry.head_sha),
                            author: None,
                            review_decision: Some(None),
                            mergeable: Some(Some(true)),
                            checks_state: Some(Some(ChatPullRequestChecksState::Passing)),
                            synced_at: 1,
                        }),
                    },
                    None,
                )
                .expect("link");
        }
    }

    let service = Arc::new(ChatPullRequestService::new(ChatPullRequestServiceDeps {
        store,
        github: pr_service.clone(),
        git_info: Arc::new(|folder| {
            let s = folder.to_string_lossy();
            WORKSPACES.iter().find(|w| w.folder == s).map(|w| GitInfoLike {
                is_repo: true,
                branch: Some(w.branch.into()),
                has_remote: Some(true),
            })
        }),
        chat_workspace_id: Arc::new(|cid| CHATS.iter().find(|c| c.id == cid).map(|c| c.workspace_id.to_owned())),
        workspace_folder_path: Arc::new(|wid| WORKSPACES.iter().find(|w| w.id == wid).map(|w| PathBuf::from(w.folder))),
        on_changed: Some(Arc::new(move |_| {
            notif_cb.fetch_add(1, Ordering::SeqCst);
        })),
        clock: Some(clock.clone()),
    }));

    let mut sidebar: HashMap<&str, QueryTrack> =
        WORKSPACES.iter().map(|w| (w.id, QueryTrack::new(SIDEBAR_STALE_MS, Some(SIDEBAR_POLL_MS)))).collect();
    let mut current: HashMap<&str, QueryTrack> =
        CHATS.iter().map(|c| (c.id, QueryTrack::new(CHAT_CURRENT_STALE_MS, None))).collect();

    // Mount all sidebar queries concurrently at t=0.
    std::thread::scope(|scope| {
        for ws in WORKSPACES {
            if sidebar.get_mut(ws.id).expect("s").mount(0) {
                let prs = Arc::clone(&pr_service);
                scope.spawn(move || {
                    let _ = prs.current_pull_request(Path::new(ws.folder), None, false);
                });
            }
        }
    });

    enum Ev {
        GitChanged { ws: &'static str, push: bool, detect_chat: Option<&'static str> },
        ShowChat(&'static str),
        OpenRail,
        OpenChooser,
        Blur,
        Activate,
        ChecksFail(&'static str, u64),
    }
    let m = |mins: f64| (mins * MINUTE as f64).round() as i64;
    let events: Vec<(i64, Ev)> = vec![
        (0, Ev::ShowChat("chat-one")),
        (m(1.5), Ev::GitChanged { ws: "ws1", push: false, detect_chat: None }),
        (m(3.0), Ev::GitChanged { ws: "ws2", push: false, detect_chat: None }),
        (m(4.0), Ev::GitChanged { ws: "ws1", push: false, detect_chat: None }),
        (m(7.0), Ev::GitChanged { ws: "ws3", push: false, detect_chat: None }),
        (m(8.0), Ev::ShowChat("chat-two")),
        (m(9.0), Ev::GitChanged { ws: "ws1", push: true, detect_chat: Some("chat-one") }),
        (m(10.25), Ev::OpenRail),
        (m(11.0), Ev::OpenChooser),
        (m(12.0), Ev::GitChanged { ws: "ws4", push: false, detect_chat: None }),
        (m(13.0), Ev::Blur),
        (m(14.0), Ev::Activate),
        (m(15.0), Ev::ChecksFail("acme/shared", 222)),
        (m(16.0), Ev::GitChanged { ws: "ws1", push: false, detect_chat: None }),
        (m(17.0), Ev::ShowChat("chat-four")),
        (m(19.5), Ev::GitChanged { ws: "ws2", push: true, detect_chat: Some("chat-two") }),
        (m(21.0), Ev::OpenRail),
        (m(23.0), Ev::GitChanged { ws: "ws5", push: false, detect_chat: None }),
        (m(25.0), Ev::ShowChat("chat-one")),
        (m(27.0), Ev::GitChanged { ws: "ws1", push: false, detect_chat: None }),
    ];

    let mut ev_idx = 0usize;
    let mut visible_chat: Option<&str> = None;
    let mut window_active = true;
    let mut now = 0i64;
    while now <= m(30.0) {
        clock.set(now);
        std::thread::scope(|scope| {
            if window_active {
                for ws in WORKSPACES {
                    if sidebar.get_mut(ws.id).expect("s").poll_due(now) {
                        let prs = Arc::clone(&pr_service);
                        scope.spawn(move || {
                            let _ = prs.current_pull_request(Path::new(ws.folder), None, false);
                        });
                    }
                }
            }
            while ev_idx < events.len() && events[ev_idx].0 <= now {
                match events[ev_idx].1 {
                    Ev::ShowChat(cid) => {
                        if let Some(prev) = visible_chat {
                            current.get_mut(prev).expect("c").active = false;
                        }
                        visible_chat = Some(cid);
                        if current.get_mut(cid).expect("c").mount(now) {
                            let svc = Arc::clone(&service);
                            scope.spawn(move || {
                                let _ = svc.current(cid);
                            });
                        }
                    }
                    Ev::GitChanged { ws: wid, push, detect_chat } => {
                        if push {
                            world.lock().expect("lock").push(wid, clock.now_ms());
                        }
                        let ws = WORKSPACES.iter().find(|w| w.id == wid).expect("ws");
                        if sidebar.get_mut(wid).expect("s").refetch_if_stale(now) {
                            let prs = Arc::clone(&pr_service);
                            scope.spawn(move || {
                                let _ = prs.current_pull_request(Path::new(ws.folder), None, false);
                            });
                        }
                        if let Some(dc) = detect_chat {
                            let svc = Arc::clone(&service);
                            scope.spawn(move || {
                                let _ = svc.detect_after_push(
                                    dc,
                                    DetectAfterPushInput {
                                        workspace_id: ws.id.into(),
                                        head_branch: ws.branch.into(),
                                        expected_head_sha: None,
                                        repository: None,
                                    },
                                );
                            });
                        }
                    }
                    Ev::OpenRail => {
                        if let Some(cid) = visible_chat {
                            let _ = service.refresh(cid, None);
                            let _ = service.current(cid);
                        }
                    }
                    Ev::OpenChooser => {
                        if let Some(cid) = visible_chat {
                            let svc = Arc::clone(&service);
                            scope.spawn(move || {
                                let _ = svc.candidates(cid, None);
                            });
                        }
                    }
                    Ev::Blur => window_active = false,
                    Ev::Activate => {
                        window_active = true;
                        for ws in WORKSPACES {
                            let q = sidebar.get_mut(ws.id).expect("s");
                            if let Some(p) = q.poll_ms
                                && q.active
                            {
                                q.next_poll_at = now + p;
                            }
                            if q.refetch_if_stale(now) {
                                let prs = Arc::clone(&pr_service);
                                scope.spawn(move || {
                                    let _ = prs.current_pull_request(Path::new(ws.folder), None, false);
                                });
                            }
                        }
                    }
                    Ev::ChecksFail(repo, num) => {
                        if let Some(pr) = world.lock().expect("lock").prs.get_mut(&format!("{repo}#{num}")) {
                            pr.checks = "failing";
                        }
                    }
                }
                ev_idx += 1;
            }
        });
        now += 15_000;
    }

    let github_calls = transport.requests().len();
    let max_allowed = ((GH_BASELINE_CALLS as f64) * 0.3).floor() as usize;
    assert!(github_calls <= max_allowed, "expected at most {max_allowed} calls, made {github_calls}");
    assert!(notifications.load(Ordering::SeqCst) >= 1);
    let failing = service.list("chat-four").expect("list").links.into_iter().find(|l| l.number == 222);
    assert_eq!(failing.and_then(|l| l.checks_state), Some(Some(ChatPullRequestChecksState::Failing)));
}
