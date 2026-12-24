//! Desktop wiring for GitHub pull requests and follow-through (`aiden-github`).
//!
//! - The chat pull-request service (TS `chat-pull-request-service-main.ts` over
//!   `github/github-runtime-main.ts`): one GitHub client at the fixed `api.github.com`
//!   endpoints with the `gh`/environment credential source and the rate-limit gate, the local
//!   repository resolver, and the `gh` CLI for creates. It backs the composer's
//!   **Pull requests** chip and popover (`ChatPullRequestsChip`, `chat-pull-requests.tsx`) and the
//!   sidebar row badges. GitHub reads run off the UI thread and answer as [`GitHubEvent`]s.
//! - Follow-through (TS `follow-through-main.ts`): pull request follows and check-backs with
//!   real timers, the shared `<userData>/follow-through/state.json` (this module owns its
//!   `follows` and `checkBacks` keys; goals own `goals`), restore at launch, the 30 s follow
//!   tick, and notices delivered into chats (TS `notice-delivery-main.ts`, desktop subset:
//!   wake an idle chat with an unattended turn, wait for a running answer, or record).
//! - The `check_back` and `follow_pull_request` turn tools (TS `follow-through-tools-main.ts`).
//! - Settings → Scheduled tasks → "Let chats check back later" (`chatCheckBacks` in
//!   `settings.json`; turning it off cancels every pending check-back).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_composer_core::context_chips::{
    ComposerContextChipsInput, ComposerContextStage, ContextPullRequests, GitBranchState, branch_can_open_pull_request,
    composer_context_chips, remote_can_host_pull_requests,
};
use aiden_config::stores::PortableConfigStores;
use aiden_core::Clock;
use aiden_github::api::{GitHubApi, GitHubApiOptions, GitHubTransport};
use aiden_github::chat_pr_service::{
    ChatPullRequestCurrentResult, ChatPullRequestListResult, ChatPullRequestService, ChatPullRequestServiceDeps,
    GitInfoLike,
};
use aiden_github::chat_pull_requests::{
    ChatPullRequestChecksState, ChatPullRequestRef, ChatPullRequestSource, ChatPullRequestState, ChatPullRequestView,
    parse_github_pull_request_url, same_pull_request_ref,
};
use aiden_github::chip::{
    ChatPullRequestChipCounts, ChatPullRequestChipLabels, ChatPullRequestListStatus, ChatPullRequestListStatusInput,
    chat_pull_request_chip_labels, chat_pull_request_list_status,
};
use aiden_github::credentials::{GitHubCredentialProvider, GitHubCredentialSource, GitHubCredentialSourceOptions};
use aiden_github::follow_through::check_backs::{
    CHECK_BACK_TOOL_DESCRIPTION, CHECK_BACK_TOOL_NAME, CheckBackRecord, CheckBackTimers, CheckBackTool, CheckBackView,
    CheckBacks, CheckBacksDeps, TimerCallback,
};
use aiden_github::follow_through::pull_request_follow::{FollowNotice, PullRequestFollowRecord};
use aiden_github::follow_through::pull_request_follow_github::{FollowGitHubApi, PullRequestFollowReader};
use aiden_github::follow_through::pull_request_follows::{
    PullRequestFollows, PullRequestFollowsDeps, StartFollowInput,
};
use aiden_github::follow_through::{
    AgentNoticeOutcome, AgentNoticeV1, FollowStartedBy, MAX_COMMENT_ONLY_FOLLOW_UPDATES, PullRequestFollowEndReason,
    PullRequestFollowState, PullRequestFollowView,
};
use aiden_github::local_repository::{LocalRepositoryResolver, LocalRepositoryResolverOptions};
use aiden_github::pause::format_github_paused_until;
use aiden_github::pr_reader::{BatchedPullRequestReader, BatchedPullRequestReaderOptions};
use aiden_github::request_gate::GitHubRateLimitGate;
use aiden_github::store::ChatPullRequestStore;
use aiden_github::workspace_pull_request::GitHubServices;
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_shell_core::sidebar::{PullRequestChecksState, PullRequestState, SidebarRowPullRequest};
use aiden_theme::generated::RADII;
use aiden_tools::seam::{ReplayPolicy, ToolError, ToolResult, ToolSpec};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, icon, row, text};

use crate::app::{App, AppEvent, UiEvent, UiSender};

/// TS `TICK_MS` in `pull-request-follows.ts`: every follow is looked at this often.
pub const FOLLOW_TICK_MS: u64 = 30_000;
/// How long a background delivery waits for the window to take a notice.
const NOTICE_REPLY_TIMEOUT: Duration = Duration::from_secs(120);
/// TS `FOLLOW_PULL_REQUEST_TOOL_NAME`.
pub const FOLLOW_PULL_REQUEST_TOOL_NAME: &str = "follow_pull_request";
/// The composer chip's trigger key (the popover anchors to it).
pub const PR_CHIP_KEY: &str = "composer-pull-requests-chip";
/// Announces the chip when it appears mid-chat.
pub const PR_ANNOUNCEMENT_KEY: &str = "composer-pull-requests-announcement";

/// Serializes every read-modify-write of `follow-through/state.json` (this module and goals).
static STATE_FILE_LOCK: Mutex<()> = Mutex::new(());

/// Background answers for the window.
#[derive(Debug)]
pub enum GitHubEvent {
    /// A follow or check-back has news for `chat_id`; the window answers on `reply`.
    Notice { chat_id: String, notice: AgentNoticeV1, text: String, wake: bool, reply: mpsc::Sender<AgentNoticeOutcome> },
    /// `chats:pull-requests-changed` / `chats:follow-through-changed`.
    Changed { chat_id: String },
    /// `chats:pullRequests:current` answered.
    Current { chat_id: String, result: Result<ChatPullRequestCurrentResult, String> },
    /// `chats:pullRequests:refresh` answered.
    Refreshed { chat_id: String, result: Result<ChatPullRequestListResult, String> },
    /// NOTE Gate-rest: a step of the window's `NoticeDelivery` (`crate::notice_delivery`).
    NoticeOp(crate::notice_delivery::NoticeOp),
}

// ── Timers ───────────────────────────────────────────────────────────────────

struct TimerQueue {
    /// `(due on the clock's monotonic time, handle, callback)`.
    entries: Vec<(Duration, u64, TimerCallback)>,
    cancelled: HashSet<u64>,
    stopped: bool,
}

/// Whether a host is one GitHub serves (`authorizes_host`).
pub type HostPredicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// One timer thread for check-backs and follow nudges (`setTimeout`/`clearTimeout`).
pub struct ThreadTimers {
    next: AtomicU64,
    state: Arc<(Mutex<TimerQueue>, Condvar)>,
    started: AtomicBool,
    clock: Arc<dyn Clock>,
}

/// Longest single wait, so a test clock moved forward is noticed without a wake-up.
const TIMER_POLL: Duration = Duration::from_secs(1);

impl ThreadTimers {
    /// Timers due on `clock`'s monotonic time.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            next: AtomicU64::new(1),
            state: Arc::new((
                Mutex::new(TimerQueue { entries: Vec::new(), cancelled: HashSet::new(), stopped: false }),
                Condvar::new(),
            )),
            started: AtomicBool::new(false),
        }
    }
}

impl ThreadTimers {
    fn ensure_thread(&self) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = Arc::clone(&self.state);
        let clock = Arc::clone(&self.clock);
        drop(std::thread::Builder::new().name("aiden-follow-through-timers".into()).spawn(move || {
            let (lock, cv) = &*state;
            let mut queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if queue.stopped {
                    return;
                }
                let now = clock.monotonic();
                if let Some(idx) = queue.entries.iter().position(|(at, _, _)| *at <= now) {
                    let (_, handle, callback) = queue.entries.swap_remove(idx);
                    if queue.cancelled.remove(&handle) {
                        continue;
                    }
                    drop(queue);
                    callback();
                    queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                let wait = queue.entries.iter().map(|(at, _, _)| at.saturating_sub(now).min(TIMER_POLL)).min();
                queue = match wait {
                    Some(wait) => cv.wait_timeout(queue, wait).unwrap_or_else(PoisonError::into_inner).0,
                    None => cv.wait(queue).unwrap_or_else(PoisonError::into_inner),
                };
            }
        }));
    }

    /// Stops the timer thread; pending callbacks never run.
    pub fn stop(&self) {
        let (lock, cv) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
        queue.stopped = true;
        queue.entries.clear();
        cv.notify_all();
    }
}

impl CheckBackTimers for ThreadTimers {
    fn set(&self, callback: TimerCallback, ms: u64) -> u64 {
        self.ensure_thread();
        let handle = self.next.fetch_add(1, Ordering::SeqCst);
        let (lock, cv) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if !queue.stopped {
            queue.entries.push((self.clock.monotonic() + Duration::from_millis(ms), handle, callback));
            cv.notify_all();
        }
        handle
    }

    fn clear(&self, handle: u64) {
        let (lock, cv) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let before = queue.entries.len();
        queue.entries.retain(|(_, h, _)| *h != handle);
        if queue.entries.len() == before {
            queue.cancelled.insert(handle);
        }
        cv.notify_all();
    }
}

// ── Shared state (closures run on worker threads) ────────────────────────────

#[derive(Default)]
struct SavedKeys {
    follows: Option<Vec<serde_json::Value>>,
    check_backs: Option<Vec<serde_json::Value>>,
}

#[derive(Default)]
struct Attached {
    ui: Option<UiSender>,
    stores: Option<Arc<PortableConfigStores>>,
    chats: Option<Arc<aiden_chats::ChatStore>>,
}

struct Shared {
    user_data: PathBuf,
    attached: Mutex<Attached>,
    /// When each chat was answering, once the window watches its runs.
    answering: std::sync::OnceLock<Arc<aiden_chat_orchestration::answering_runs::AnsweringRuns>>,
    saved: Mutex<SavedKeys>,
    /// `hostPlatformCapabilities().chatCheckBacks`.
    capable: bool,
}

impl Shared {
    fn ui(&self) -> Option<UiSender> {
        self.attached.lock().unwrap_or_else(PoisonError::into_inner).ui.clone()
    }

    fn changed(&self, chat_id: &str) {
        if let Some(ui) = self.ui() {
            ui.send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Changed { chat_id: chat_id.to_owned() })));
        }
    }

    /// `chatCheckBacksEnabled()`: on unless `settings.chatCheckBacks` is `false`.
    fn check_backs_setting(&self) -> bool {
        let stores = self.attached.lock().unwrap_or_else(PoisonError::into_inner).stores.clone();
        stores.is_none_or(|stores| read_check_backs_setting(&stores))
    }

    fn chat_was_answering(&self, chat_id: &str, at: i64) -> bool {
        self.answering.get().is_some_and(|answering| answering.was_answering(chat_id, at as f64))
    }

    /// Hands a notice to the window and waits for its outcome (TS `noticeDelivery.post`).
    fn post(&self, chat_id: &str, notice: AgentNoticeV1, text: String, wake: bool) -> AgentNoticeOutcome {
        let Some(ui) = self.ui() else {
            return AgentNoticeOutcome::Dropped { reason: "Aiden is still starting.".into(), gone: false };
        };
        let (reply, answer) = mpsc::channel();
        let sent = ui.try_send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Notice {
            chat_id: chat_id.to_owned(),
            notice,
            text,
            wake,
            reply,
        })));
        if !sent {
            return AgentNoticeOutcome::Dropped { reason: "Aiden is quitting.".into(), gone: false };
        }
        answer.recv_timeout(NOTICE_REPLY_TIMEOUT).unwrap_or(AgentNoticeOutcome::Dropped {
            reason: "The window did not take the notice.".into(),
            gone: false,
        })
    }

    fn persist_follows(&self, records: Vec<PullRequestFollowRecord>) {
        let values = records.iter().filter_map(|r| serde_json::to_value(r).ok()).collect();
        self.saved.lock().unwrap_or_else(PoisonError::into_inner).follows = Some(values);
        self.save();
    }

    fn persist_check_backs(&self, records: Vec<CheckBackRecord>) {
        let values = records.iter().filter_map(|r| serde_json::to_value(r).ok()).collect();
        self.saved.lock().unwrap_or_else(PoisonError::into_inner).check_backs = Some(values);
        self.save();
    }

    fn save(&self) {
        let (follows, check_backs) = {
            let saved = self.saved.lock().unwrap_or_else(PoisonError::into_inner);
            (saved.follows.clone(), saved.check_backs.clone())
        };
        update_follow_through_state(&self.user_data, |doc| {
            if let Some(follows) = follows {
                doc.insert("follows".into(), serde_json::Value::Array(follows));
            }
            if let Some(check_backs) = check_backs {
                doc.insert("checkBacks".into(), serde_json::Value::Array(check_backs));
            }
        });
    }
}

fn read_check_backs_setting(stores: &PortableConfigStores) -> bool {
    stores
        .settings
        .load()
        .ok()
        .and_then(|doc| doc.get("settings").and_then(|s| s.get("chatCheckBacks")).and_then(Value::as_bool))
        != Some(false)
}

/// Read-modify-write of `<userData>/follow-through/state.json` (TS `scheduleSave`): keeps the
/// keys other owners wrote, writes through a 0600 temporary file and renames it into place.
pub fn update_follow_through_state(
    user_data: &Path,
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) {
    let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = user_data.join("follow-through");
    let target = dir.join("state.json");
    let mut doc = std::fs::read_to_string(&target)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(map) if map.get("version").and_then(serde_json::Value::as_u64) == Some(1) => {
                Some(map)
            }
            _ => None,
        })
        .unwrap_or_default();
    doc.insert("version".into(), serde_json::Value::from(1));
    doc.entry("follows").or_insert_with(|| serde_json::Value::Array(Vec::new()));
    doc.entry("checks").or_insert_with(|| serde_json::Value::Array(Vec::new()));
    edit(&mut doc);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        drop(std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)));
    }
    let temporary = dir.join(format!("state.json.{}.tmp", std::process::id()));
    let body = serde_json::Value::Object(doc).to_string();
    if std::fs::write(&temporary, body).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        drop(std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600)));
    }
    drop(std::fs::rename(&temporary, &target));
}

// ── Services ─────────────────────────────────────────────────────────────────

/// Desktop-owned GitHub pull request and follow-through services.
pub struct DesktopGitHubState {
    /// What the `pull_request` tool reads and changes pull requests through.
    pub services: Arc<GitHubServices>,
    pub pr_service: Arc<ChatPullRequestService>,
    pub pr_follows: PullRequestFollows,
    pub check_backs: CheckBacks,
    timers: Arc<ThreadTimers>,
    shared: Arc<Shared>,
    clock: Arc<dyn Clock>,
    /// Set (and notified) to end the follow tick.
    tick_stop: Arc<(Mutex<bool>, Condvar)>,
    started: bool,
}

/// Access to `chat_ids`' workspace changed: their pull request follows end.
pub(crate) fn end_follows(follows: &PullRequestFollows, chat_ids: &[String]) {
    for chat_id in chat_ids {
        for follow in follows.list(chat_id) {
            if follow.state == PullRequestFollowState::Following {
                follows.stop(
                    chat_id,
                    &follow.host,
                    &follow.repository,
                    follow.number,
                    PullRequestFollowEndReason::AccessChanged,
                );
            }
        }
    }
}

impl DesktopGitHubState {
    /// The production client: `gh`/environment credentials, `api.github.com`.
    pub fn open(
        user_data: PathBuf,
        clock: Arc<dyn Clock>,
        _chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    ) -> Self {
        let credentials = Arc::new(GitHubCredentialSource::new(GitHubCredentialSourceOptions {
            clock: Some(Arc::clone(&clock)),
            ..Default::default()
        }));
        let authorizes = Arc::clone(&credentials);
        Self::open_with(
            user_data,
            clock,
            credentials,
            None,
            Some(Arc::new(move |host: &str| authorizes.authorizes_host(host))),
        )
    }

    /// The same services over `credentials` and (tests only) an in-process `transport`.
    pub fn open_with(
        user_data: PathBuf,
        clock: Arc<dyn Clock>,
        credentials: Arc<dyn GitHubCredentialProvider>,
        transport: Option<Arc<dyn GitHubTransport>>,
        is_github_host: Option<HostPredicate>,
    ) -> Self {
        let shared = Arc::new(Shared {
            user_data: user_data.clone(),
            attached: Mutex::new(Attached::default()),
            answering: std::sync::OnceLock::new(),
            saved: Mutex::new(SavedKeys::default()),
            capable: aiden_profile::capabilities::current_host_capabilities().chat_check_backs,
        });
        let gate = Arc::new(GitHubRateLimitGate::new(Some(Arc::clone(&clock)), None));
        let api = Arc::new(GitHubApi::new(GitHubApiOptions {
            credentials,
            gate: Some(gate),
            transport,
            clock: Some(Arc::clone(&clock)),
            concurrency: None,
            background_concurrency: None,
            timeout_ms: None,
            max_response_bytes: None,
            user_agent: None,
        }));
        let reader = BatchedPullRequestReader::new(BatchedPullRequestReaderOptions {
            api: Arc::clone(&api),
            clock: Some(Arc::clone(&clock)),
            window_ms: None,
            max_entries: None,
        });
        let repositories = Arc::new(LocalRepositoryResolver::new(LocalRepositoryResolverOptions {
            git: None,
            is_github_host,
            ssh_hostname: None,
            clock: Some(Arc::clone(&clock)),
        }));
        let services = Arc::new(GitHubServices::new(Arc::clone(&api), Arc::new(reader), repositories));
        let github = Arc::clone(&services.pull_requests);
        let pr_root = user_data.join("chat-pull-requests");
        let for_workspace = Arc::clone(&shared);
        let for_folder = Arc::clone(&shared);
        let for_changed = Arc::clone(&shared);
        let pr_service = Arc::new(ChatPullRequestService::new(ChatPullRequestServiceDeps {
            store: ChatPullRequestStore::new(move || pr_root.clone()),
            github,
            git_info: Arc::new(|folder: &Path| Some(git_info(folder))),
            chat_workspace_id: Arc::new(move |chat_id: &str| {
                let chats = for_workspace.attached.lock().unwrap_or_else(PoisonError::into_inner).chats.clone()?;
                chats.get_meta(chat_id).ok().flatten()?.get("workspaceId").and_then(Value::as_str).map(str::to_owned)
            }),
            workspace_folder_path: Arc::new(move |workspace_id: &str| {
                let stores = for_folder.attached.lock().unwrap_or_else(PoisonError::into_inner).stores.clone()?;
                workspace_folder(&stores, workspace_id)
            }),
            on_changed: Some(Arc::new(move |chat_id: &str| for_changed.changed(chat_id))),
            clock: Some(Arc::clone(&clock)),
        }));

        let timers = Arc::new(ThreadTimers::new(Arc::clone(&clock)));
        let now_reader = Arc::clone(&clock);
        let now_follows = Arc::clone(&clock);
        let post_follow = Arc::clone(&shared);
        let persist_follow = Arc::clone(&shared);
        let change_follow = Arc::clone(&shared);
        let answering = Arc::clone(&shared);
        let pr_follows = PullRequestFollows::new(PullRequestFollowsDeps {
            reader: Arc::new(PullRequestFollowReader::new(
                Arc::clone(&api) as Arc<dyn FollowGitHubApi>,
                Arc::new(move || now_reader.now_ms()),
            )),
            post: Arc::new(move |chat_id: &str, FollowNotice { notice, text, wake }| {
                drop(post_follow.post(chat_id, notice, text, wake));
            }),
            persist: Arc::new(move |records| persist_follow.persist_follows(records)),
            on_change: Some(Arc::new(move |chat_id: &str| change_follow.changed(chat_id))),
            chat_was_answering: Arc::new(move |chat_id: &str, at: i64| answering.chat_was_answering(chat_id, at)),
            now: Arc::new(move || now_follows.now_ms()),
            log: Some(Arc::new(|message: &str| eprintln!("follow-through: {message}"))),
            timers: Arc::clone(&timers) as Arc<dyn CheckBackTimers>,
        });

        let post_check = Arc::clone(&shared);
        let persist_check = Arc::clone(&shared);
        let change_check = Arc::clone(&shared);
        let enabled = Arc::clone(&shared);
        let now_checks = Arc::clone(&clock);
        let check_backs = CheckBacks::new(CheckBacksDeps {
            persist: Arc::new(move |records| persist_check.persist_check_backs(records)),
            flush: None,
            post: Arc::new(move |post| Ok(post_check.post(&post.chat_id, post.notice, post.text, post.wake))),
            on_change: Arc::new(move |chat_id: &str| change_check.changed(chat_id)),
            enabled: Arc::new(move || Ok(enabled.capable && enabled.check_backs_setting())),
            timezone: Arc::new(aiden_schedule::tz::system_timezone),
            now: Arc::new(move || now_checks.now_ms()),
            timers: Arc::clone(&timers) as Arc<dyn CheckBackTimers>,
            new_id: None,
            log: Some(Arc::new(|message: &str| eprintln!("follow-through: {message}"))),
        });

        Self {
            services,
            pr_service,
            pr_follows,
            check_backs,
            timers,
            shared,
            clock,
            tick_stop: Arc::new((Mutex::new(false), Condvar::new())),
            started: false,
        }
    }

    /// Re-binds the GitHub client to `credentials` + an in-process `transport` (E2E only;
    /// production always talks to `api.github.com`). Restarts follow-through when it was running.
    pub fn rebind_for_test(
        &mut self,
        credentials: Arc<dyn GitHubCredentialProvider>,
        transport: Arc<dyn GitHubTransport>,
    ) {
        let attached = std::mem::take(&mut *self.shared.attached.lock().unwrap_or_else(PoisonError::into_inner));
        self.shutdown();
        let mut next = Self::open_with(
            self.shared.user_data.clone(),
            Arc::clone(&self.clock),
            credentials,
            Some(transport),
            Some(Arc::new(|_: &str| true)),
        );
        next.started = false;
        if let Some(answering) = self.shared.answering.get() {
            next.watch_answers(Arc::clone(answering));
        }
        *self = next;
        // Already started (the harness launches the app first): start again over the new client.
        if let (Some(ui), Some(stores), Some(chats)) = (attached.ui, attached.stores, attached.chats) {
            self.start(ui, stores, chats);
        }
    }

    /// The window's record of when each chat was answering (own-comment detection).
    pub fn watch_answers(&self, answering: Arc<aiden_chat_orchestration::answering_runs::AnsweringRuns>) {
        drop(self.shared.answering.set(answering));
    }

    /// TS `startFollowThrough`: binds the window, restores follows and check-backs, ends follows
    /// whose folder access is gone, fires what is due and starts the follow tick.
    pub fn start(&mut self, ui: UiSender, stores: Arc<PortableConfigStores>, chats: Arc<aiden_chats::ChatStore>) {
        {
            let mut attached = self.shared.attached.lock().unwrap_or_else(PoisonError::into_inner);
            attached.ui = Some(ui);
            attached.stores = Some(Arc::clone(&stores));
            attached.chats = Some(Arc::clone(&chats));
        }
        if self.started {
            return;
        }
        self.started = true;
        let path = self.shared.user_data.join("follow-through").join("state.json");
        let saved = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .filter(|doc| doc.get("version").and_then(serde_json::Value::as_u64) == Some(1));
        let follows: Vec<PullRequestFollowRecord> = saved
            .as_ref()
            .and_then(|doc| doc.get("follows")?.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect();
        let check_backs: Vec<serde_json::Value> =
            saved.as_ref().and_then(|doc| doc.get("checkBacks")?.as_array().cloned()).unwrap_or_default();
        self.pr_follows.restore(&follows);
        self.check_backs.restore(&check_backs);
        // Older releases could leave persisted follows behind after access was revoked.
        for follow in self.pr_follows.all() {
            if follow.state != PullRequestFollowState::Following {
                continue;
            }
            let access = chats
                .get_meta(&follow.chat_id)
                .ok()
                .flatten()
                .and_then(|meta| meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned))
                .and_then(|id| workspace_record(&stores, &id))
                .is_some_and(|ws| {
                    ws.get("permission").and_then(Value::as_str) != Some("none")
                        && ws.get("folderPath").and_then(Value::as_str).is_some_and(|p| !p.is_empty())
                });
            if !access {
                self.pr_follows.stop(
                    &follow.chat_id,
                    &follow.host,
                    &follow.repository,
                    follow.number,
                    PullRequestFollowEndReason::AccessChanged,
                );
            }
        }
        // Firing posts into the window, which waits on this thread: never on the UI thread.
        let check_backs = self.check_backs.clone();
        drop(std::thread::Builder::new().name("aiden-check-backs-rearm".into()).spawn(move || check_backs.rearm()));
        let follows = self.pr_follows.clone();
        let stop = Arc::clone(&self.tick_stop);
        drop(std::thread::Builder::new().name("aiden-follow-tick".into()).spawn(move || {
            let (lock, cv) = &*stop;
            let mut stopped = lock.lock().unwrap_or_else(PoisonError::into_inner);
            while !*stopped {
                drop(stopped);
                follows.kick_background();
                stopped = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if *stopped {
                    break;
                }
                stopped = cv
                    .wait_timeout(stopped, Duration::from_millis(FOLLOW_TICK_MS))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        }));
    }

    /// The window woke from sleep or was unlocked: fire what is due (TS `checkBacks.rearm`).
    pub fn rearm_check_backs(&self) {
        let check_backs = self.check_backs.clone();
        drop(std::thread::Builder::new().name("aiden-check-backs-rearm".into()).spawn(move || check_backs.rearm()));
    }

    /// TS `deleteChatFollowThrough` + `chatPullRequestService.deleteChat`.
    pub fn delete_chat(&self, chat_id: &str) {
        drop(self.pr_service.delete_chat(chat_id));
        self.pr_follows.delete_chat(chat_id);
        self.check_backs.delete_chat(chat_id);
    }

    /// Whether check-backs may be set and fire (`chatCheckBacks` and the host capability).
    pub fn check_backs_enabled(&self) -> bool {
        self.shared.capable && self.shared.check_backs_setting()
    }

    /// The person cancelled a check-back from the composer chip.
    pub fn cancel_check_back(&self, chat_id: &str, id: &str) -> Result<(), String> {
        match self.check_backs.cancel(chat_id, id) {
            aiden_github::follow_through::check_backs::CheckBackOutcome::Ok(_) => Ok(()),
            _ => Err("That check-back already ran or was cancelled.".into()),
        }
    }

    /// Stops the timers, the follow tick and in-flight check-back deliveries (TS `shutdownFollowThrough`).
    pub fn shutdown(&self) {
        {
            let (lock, cv) = &*self.tick_stop;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cv.notify_all();
        }
        self.check_backs.shutdown(Some(200));
        self.pr_follows.shutdown();
        self.timers.stop();
    }

    /// What turn tools need, shareable with the tool builder.
    pub fn tools_handle(&self) -> FollowThroughTools {
        FollowThroughTools {
            pr_service: Arc::clone(&self.pr_service),
            pr_follows: self.pr_follows.clone(),
            check_backs: self.check_backs.clone(),
            capable: self.shared.capable,
        }
    }
}

/// The follow-through turn tools' services (TS `follow-through-tools-main.ts`).
#[derive(Clone)]
pub struct FollowThroughTools {
    pr_service: Arc<ChatPullRequestService>,
    pr_follows: PullRequestFollows,
    check_backs: CheckBacks,
    /// `hostPlatformCapabilities().chatCheckBacks`.
    pub capable: bool,
}

impl FollowThroughTools {
    /// The chat's `check_back` tool (TS `createChatCheckBackTool`).
    pub fn check_back_tool(&self, chat_id: &str, turn_id: Option<String>) -> ToolSpec {
        let tool = CheckBackTool {
            chat_id: chat_id.to_owned(),
            turn_id,
            check_backs: self.check_backs.clone(),
            timezone: Arc::new(aiden_schedule::tz::system_timezone),
            refusal: None,
        };
        let mut spec = ToolSpec::new(
            CHECK_BACK_TOOL_NAME,
            Arc::new(move |call, _signal| {
                let params = to_serde(&call.arguments);
                match tool.execute(&params, None) {
                    Ok(result) if !result.is_error => {
                        let mut out = ToolResult::text(result.text);
                        if let Some(fire_at) = result.fire_at {
                            out.details = aiden_json::json!({ "checkBack": { "fireAt": fire_at as f64 } });
                        }
                        Ok(out)
                    }
                    Ok(result) => Err(ToolError::new(result.text)),
                    Err(message) => Err(ToolError::new(message)),
                }
            }),
        );
        spec.label = "Check back".into();
        spec.description = CHECK_BACK_TOOL_DESCRIPTION.into();
        spec.parameters = aiden_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["action"],
            "properties": {
                "action": { "anyOf": [{ "const": "set", "type": "string" }, { "const": "list", "type": "string" }, { "const": "cancel", "type": "string" }] },
                "in_minutes": { "type": "integer", "minimum": 1, "maximum": 1440 },
                "at": { "type": "string", "description": "Local 24-hour time \"HH:MM\" within the next 24 hours." },
                "note": { "type": "string", "maxLength": 500, "description": "What to check when the time comes." },
                "id": { "type": "string", "description": "The check-back to cancel." },
            },
        });
        spec.replay = Some(ReplayPolicy::Never);
        spec
    }

    /// The chat's `follow_pull_request` tool (TS `createPullRequestFollowTool`).
    pub fn follow_pull_request_tool(&self, chat_id: &str) -> ToolSpec {
        let chat_id = chat_id.to_owned();
        let follows = self.pr_follows.clone();
        let service = Arc::clone(&self.pr_service);
        let mut spec = ToolSpec::new(
            FOLLOW_PULL_REQUEST_TOOL_NAME,
            Arc::new(move |call, _signal| {
                let action = call.arguments.get("action").and_then(Value::as_str).unwrap_or("");
                if action == "list" {
                    let list = follows.list(&chat_id);
                    return Ok(ToolResult::text(if list.is_empty() {
                        "This chat follows no pull requests.".to_owned()
                    } else {
                        list.iter().map(|f| format!("- {}", describe_follow(f))).collect::<Vec<_>>().join("\n")
                    }));
                }
                if action != "follow" && action != "stop" {
                    return Err(ToolError::new("Use follow, stop or list."));
                }
                let url = call.arguments.get("url").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty());
                let target = resolve_pull_request_target(&service, &chat_id, url).map_err(ToolError::new)?;
                if action == "stop" {
                    let stopped = follows.stop(
                        &chat_id,
                        &target.host,
                        &target.repository,
                        target.number,
                        PullRequestFollowEndReason::Agent,
                    );
                    return Ok(ToolResult::text(if stopped {
                        format!("Stopped following #{} in {}.", target.number, target.repository)
                    } else {
                        format!("This chat was not following #{} in {}.", target.number, target.repository)
                    }));
                }
                let follow = follows
                    .follow(StartFollowInput {
                        chat_id: chat_id.clone(),
                        host: target.host,
                        repository: target.repository,
                        number: target.number,
                        url: target.url,
                        title: target.title,
                        started_by: FollowStartedBy::Agent,
                    })
                    .map_err(ToolError::new)?;
                Ok(ToolResult::text(format!(
                    "Following {}. You will get a message in this chat when there is something to act on; end your answer when your current work is done.",
                    describe_follow(&follow)
                )))
            }),
        );
        spec.label = "Follow Pull Request".into();
        spec.description = format!(
            "Follow a GitHub pull request after you open or update it, so you hear about it without checking. This chat then gets a message when checks fail (with the end of each failed log), when the branch has a merge conflict, when someone who can write to the repository or a review bot comments or reviews, and once when every check passes; it also notes when the pull request is merged or closed. Following ends when it is merged or closed, after two weeks with nothing new, or after {MAX_COMMENT_ONLY_FOLLOW_UPDATES} updates in a row that bring only comments. When you are seeing work through: follow the pull request after you open or push to it, then end your answer. On each update, check every finding against the code, fix the real ones and push to the same branch, explain the wrong ones instead of changing code for them, and stay brief when nothing is new. You are done once checks pass on the latest commit and no finding is left open; never merge in an answer the person is not watching. action \"follow\" starts (url optional: the chat's current pull request), \"stop\" ends it, \"list\" shows what this chat follows. Do not poll GitHub yourself while following."
        );
        spec.parameters = aiden_json::json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": { "anyOf": [{ "const": "follow", "type": "string" }, { "const": "stop", "type": "string" }, { "const": "list", "type": "string" }] },
                "url": { "type": "string", "description": "The pull request link, e.g. https://github.com/owner/repo/pull/12. Omit for this chat's current pull request." },
            },
        });
        spec.replay = Some(ReplayPolicy::Never);
        spec
    }
}

struct PullRequestTarget {
    host: String,
    repository: String,
    number: u64,
    url: String,
    title: Option<String>,
}

/// TS `resolvePullRequestTarget`: a pull request URL, or the chat's current pull request.
fn resolve_pull_request_target(
    service: &ChatPullRequestService,
    chat_id: &str,
    url: Option<&str>,
) -> Result<PullRequestTarget, String> {
    if let Some(url) = url {
        let pr =
            parse_github_pull_request_url(url).ok_or_else(|| "That is not a GitHub pull request link.".to_owned())?;
        return Ok(PullRequestTarget {
            url: format!("https://{}/{}/pull/{}", pr.host, pr.repository, pr.number),
            host: pr.host,
            repository: pr.repository,
            number: pr.number,
            title: None,
        });
    }
    let current = service.current(chat_id)?;
    let pr = current.pull_request.ok_or_else(|| "This chat has no pull request yet. Give its link.".to_owned())?;
    Ok(PullRequestTarget { host: pr.host, repository: pr.repository, number: pr.number, url: pr.url, title: pr.title })
}

/// TS `describe(follow)` in `pull-request-follow-tool.ts`.
fn describe_follow(follow: &PullRequestFollowView) -> String {
    let state = if follow.state == PullRequestFollowState::Following {
        format!(
            "following{} · {} {} sent",
            follow.status.as_deref().map(|s| format!(" · {s}")).unwrap_or_default(),
            follow.notices_sent,
            if follow.notices_sent == 1 { "update" } else { "updates" }
        )
    } else {
        let reason = follow
            .ended_reason
            .and_then(|r| serde_json::to_value(r).ok())
            .and_then(|v| v.as_str().map(|s| format!(" ({s})")))
            .unwrap_or_default();
        format!("stopped{reason}")
    };
    format!("#{} in {} · {} · {}", follow.number, follow.repository, state, follow.url)
}

fn to_serde(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(serde_json::Value::Null)
}

fn workspace_record(stores: &PortableConfigStores, workspace_id: &str) -> Option<Value> {
    stores
        .local
        .load()
        .ok()?
        .get("workspaces")?
        .as_array()?
        .iter()
        .find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))
        .cloned()
}

/// TS `workspaceEnvironmentApplicationService.resolve(id).folderPath`: the folder of a
/// workspace whose access is on.
fn workspace_folder(stores: &PortableConfigStores, workspace_id: &str) -> Option<PathBuf> {
    let record = workspace_record(stores, workspace_id)?;
    if record.get("permission").and_then(Value::as_str) == Some("none") {
        return None;
    }
    record.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from)
}

fn run_git(folder: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// TS `gitInfo(folder)` as the pull request service reads it: repo, branch, any remote.
fn git_info(folder: &Path) -> GitInfoLike {
    if run_git(folder, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return GitInfoLike { is_repo: false, branch: None, has_remote: None };
    }
    let branch = run_git(folder, &["symbolic-ref", "--short", "HEAD"]).filter(|b| !b.is_empty());
    let has_remote = run_git(folder, &["remote"]).map(|out| !out.trim().is_empty());
    GitInfoLike { is_repo: true, branch, has_remote }
}

/// Whether the folder has a remote that may serve GitHub pull requests: any host except a known
/// other forge, and one whose address can't be read still qualifies.
fn remote_serves_pull_requests(folder: &Path) -> bool {
    let remotes = run_git(folder, &["remote", "-v"]).unwrap_or_default();
    if remotes.trim().is_empty() {
        return false;
    }
    let key = aiden_git::repository_identity::primary_remote_url(&remotes)
        .and_then(|url| aiden_git::repository_identity::canonical_repository_key(&url));
    remote_can_host_pull_requests(key.as_deref())
}

// ── Window state ─────────────────────────────────────────────────────────────

/// The open chat's Pull requests chip/popover and follow-through bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct GitHubPrUiState {
    pub popover_open: bool,
    /// The chat the fields below describe.
    pub chat_id: Option<String>,
    pub links_loaded: bool,
    pub links_failed: bool,
    pub links: Vec<ChatPullRequestView>,
    pub current: Option<ChatPullRequestView>,
    pub current_rate_limited_until: Option<i64>,
    pub refreshing: bool,
    pub refresh_failed: bool,
    pub refresh_rate_limited_until: Option<i64>,
    /// The repository can host pull requests and the branch could open one (composer gate).
    pub remote_can_host: bool,
    pub branch_can_open: bool,
    /// The folder [`Self::remote_can_host`] was read from, and when.
    remote_read: Option<(String, i64)>,
    /// The chat's current pull request has been asked for and answered, or failed.
    current_loaded: bool,
    /// The chip as it last stood (`useComposerContextChips`'s `seen`).
    chip_seen: bool,
    chip_settled: bool,
    /// Names the chip when it appears after this chat's pull requests had loaded.
    pub chip_announcement: String,
    pub check_backs: Vec<CheckBackView>,
    /// Sidebar badges by chat id (refreshed on change, not every sync).
    pub sidebar: HashMap<String, SidebarRowPullRequest>,
    sidebar_loaded_for: Vec<String>,
    /// Kept for Settings → Scheduled tasks' current switch value.
    pub chat_check_backs: bool,
    pub keep_awake_while_working: bool,
}

fn sidebar_badge(view: &ChatPullRequestView) -> Option<SidebarRowPullRequest> {
    Some(SidebarRowPullRequest {
        number: view.number,
        url: view.url.clone(),
        title: view.title.clone(),
        state: match view.state? {
            ChatPullRequestState::Open => PullRequestState::Open,
            ChatPullRequestState::Merged => PullRequestState::Merged,
            ChatPullRequestState::Closed => PullRequestState::Closed,
        },
        is_draft: view.is_draft.unwrap_or(false),
        checks_state: view.checks_state.flatten().map(|c| match c {
            ChatPullRequestChecksState::Passing => PullRequestChecksState::Passing,
            ChatPullRequestChecksState::Failing => PullRequestChecksState::Failing,
            ChatPullRequestChecksState::Pending => PullRequestChecksState::Pending,
        }),
    })
}

fn reload_sidebar_badges(app: &mut App) {
    let ids: Vec<String> = app.sidebar.chats.iter().map(|c| c.id.clone()).collect();
    let badges = app.services.github.pr_service.sidebar(&ids);
    app.github_pr.sidebar =
        badges.into_iter().filter_map(|(id, entry)| Some((id, sidebar_badge(entry.pull_request.as_ref()?)?))).collect();
    app.github_pr.sidebar_loaded_for = ids;
}

fn reload_open_chat(app: &mut App, chat_id: &str) {
    match app.services.github.pr_service.list(chat_id) {
        Ok(result) => {
            app.github_pr.links = result.links;
            app.github_pr.links_loaded = true;
            app.github_pr.links_failed = false;
        }
        Err(_) => {
            app.github_pr.links_failed = true;
        }
    }
    app.github_pr.check_backs = app.services.github.check_backs.list(chat_id);
}

/// NOTE S-final3: a pull request was linked, created or refreshed outside the chip (the Push
/// dialog's Pushed state): reread the open chat's links and the sidebar badges
/// (`invalidateQueries(chatPullRequests)` / `chatCurrentPullRequest`).
pub fn chat_links_changed(app: &mut App) {
    if let Some(chat_id) = app.open_chat_id().map(str::to_owned) {
        reload_open_chat(app, &chat_id);
        request_current(app, &chat_id);
    }
    reload_sidebar_badges(app);
}

/// Asks GitHub for the chat's current pull request off the UI thread.
fn request_current(app: &App, chat_id: &str) {
    let (service, ui, chat_id) =
        (Arc::clone(&app.services.github.pr_service), app.services.ui.clone(), chat_id.to_owned());
    drop(std::thread::Builder::new().name("aiden-pr-current".into()).spawn(move || {
        let result = service.current(&chat_id);
        ui.send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Current { chat_id, result })));
    }));
}

/// Opening the popover refreshes linked snapshots from GitHub (off the UI thread).
fn request_refresh(app: &mut App, chat_id: &str) {
    (app.github_pr.refreshing, app.github_pr.refresh_failed) = (true, false);
    let (service, ui, chat_id) =
        (Arc::clone(&app.services.github.pr_service), app.services.ui.clone(), chat_id.to_owned());
    drop(std::thread::Builder::new().name("aiden-pr-refresh".into()).spawn(move || {
        let result = service.refresh(&chat_id, None);
        ui.send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Refreshed { chat_id, result })));
    }));
}

/// Per-sync hook (`App::sync`): sidebar badges, the open chat's chip inputs, answering windows.
pub fn sync_sidebar_pull_requests(app: &mut App) {
    let loaded = &app.github_pr.sidebar_loaded_for;
    if app.sidebar.chats.len() != loaded.len() || !app.sidebar.chats.iter().zip(loaded).all(|(c, id)| c.id == *id) {
        reload_sidebar_badges(app);
    }
    for chat in &mut app.sidebar.chats {
        chat.pull_request = app.github_pr.sidebar.get(&chat.id).cloned();
    }

    // The composer chip's inputs for the open chat.
    let open = app.open_chat_id().map(str::to_owned);
    if open != app.github_pr.chat_id {
        app.github_pr = GitHubPrUiState {
            sidebar: std::mem::take(&mut app.github_pr.sidebar),
            sidebar_loaded_for: std::mem::take(&mut app.github_pr.sidebar_loaded_for),
            remote_can_host: app.github_pr.remote_can_host,
            remote_read: std::mem::take(&mut app.github_pr.remote_read),
            chat_check_backs: app.github_pr.chat_check_backs,
            keep_awake_while_working: app.github_pr.keep_awake_while_working,
            chat_id: open.clone(),
            ..GitHubPrUiState::default()
        };
        if let Some(chat_id) = open.as_deref() {
            reload_open_chat(app, chat_id);
            request_current(app, chat_id);
        }
    }
    let now = app.now();
    let probe = &app.environment_ui.git_probe;
    let folder = probe.folder.clone().filter(|_| probe.is_repo);
    app.github_pr.branch_can_open = probe.is_repo
        && branch_can_open_pull_request(Some(&GitBranchState {
            branch: probe.branch.as_deref(),
            detached: probe.detached,
            unborn: probe.unborn,
            default_branch: probe.default_branch.as_deref(),
        }));
    match folder {
        Some(folder) => {
            // A display query, like the Git info beside it: five seconds old at most.
            let fresh = app
                .github_pr
                .remote_read
                .as_ref()
                .is_some_and(|(r, at)| *r == folder && now.saturating_sub(*at) < REMOTE_STALE_MS);
            if !fresh {
                app.github_pr.remote_can_host = remote_serves_pull_requests(Path::new(&folder));
                app.github_pr.remote_read = Some((folder, now));
            }
        }
        None => (app.github_pr.remote_can_host, app.github_pr.remote_read) = (false, None),
    }
    note_chip(app);
}

impl GitHubPrUiState {
    /// Whether the open chat's current pull request was looked up.
    #[must_use]
    pub fn current_loaded(&self) -> bool {
        self.current_loaded
    }
}

/// How long one read of a folder's remotes stands.
const REMOTE_STALE_MS: i64 = 5_000;

/// Announces the chip when it appears mid-chat, not when a chat that has one opens.
fn note_chip(app: &mut App) -> bool {
    let visible = chip_visible(app);
    let ui = &mut app.github_pr;
    let settled = !ui.remote_can_host || ((ui.links_loaded || ui.links_failed) && ui.current_loaded);
    if ui.chip_seen == visible && ui.chip_settled == settled {
        return false;
    }
    if !visible {
        ui.chip_announcement.clear();
    } else if ui.chip_settled && !ui.chip_seen {
        let label = match &ui.current {
            Some(current) => format!("Pull request #{}", current.number),
            None => chip_labels(ui).text,
        };
        ui.chip_announcement = format!("{label} available");
    }
    ui.chip_seen = visible;
    ui.chip_settled = settled;
    true
}

fn chip_labels(ui: &GitHubPrUiState) -> ChatPullRequestChipLabels {
    chat_pull_request_chip_labels(ChatPullRequestChipCounts {
        linked: ui.links.len(),
        open: ui.links.iter().filter(|view| view.state == Some(ChatPullRequestState::Open)).count(),
        pending: 0,
    })
}

/// Applies a background GitHub / follow-through event; returns `false` on a visual no-op.
pub fn apply_event(app: &mut App, event: GitHubEvent) -> bool {
    match event {
        GitHubEvent::Notice { chat_id, notice, text, wake, reply } => {
            let notice = aiden_json::parse(&serde_json::to_string(&notice).unwrap_or_default()).unwrap_or(Value::Null);
            let post = aiden_chat_orchestration::notice_delivery::AgentNoticePost { chat_id, notice, text, wake };
            crate::notice_delivery::post(app, post, move |outcome| {
                use aiden_chat_orchestration::notice_delivery::AgentNoticeOutcome as D;
                drop(reply.send(match outcome {
                    D::Woke { .. } => AgentNoticeOutcome::Delivered,
                    D::Queued { .. } => AgentNoticeOutcome::Queued,
                    D::Recorded { .. } => AgentNoticeOutcome::Recorded,
                    D::Dropped { reason, gone } => AgentNoticeOutcome::Dropped { reason, gone },
                }));
            });
        }
        GitHubEvent::NoticeOp(op) => crate::notice_delivery::apply(app, op),
        GitHubEvent::Changed { chat_id } => {
            reload_sidebar_badges(app);
            if app.github_pr.chat_id.as_deref() == Some(chat_id.as_str()) {
                reload_open_chat(app, &chat_id);
            }
        }
        GitHubEvent::Current { chat_id, result } => {
            if app.github_pr.chat_id.as_deref() != Some(chat_id.as_str()) {
                return false;
            }
            app.github_pr.current_loaded = true;
            let moved = result.ok().is_some_and(|r| {
                let d = app.github_pr.current != r.pull_request
                    || app.github_pr.current_rate_limited_until != r.rate_limited_until;
                (app.github_pr.current, app.github_pr.current_rate_limited_until) =
                    (r.pull_request, r.rate_limited_until);
                d
            });
            return note_chip(app) || moved;
        }
        GitHubEvent::Refreshed { chat_id, result } => {
            if app.github_pr.chat_id.as_deref() != Some(chat_id.as_str()) {
                return false;
            }
            app.github_pr.refreshing = false;
            match result {
                Ok(r) => {
                    app.github_pr.refresh_rate_limited_until = r.rate_limited_until;
                    app.github_pr.links = r.links;
                    app.github_pr.links_loaded = true;
                    reload_sidebar_badges(app);
                    request_current(app, &chat_id);
                    note_chip(app);
                }
                Err(_) => app.github_pr.refresh_failed = true,
            }
        }
    }
    true
}

/// Settings → Scheduled tasks → "Let chats check back later" changed (TS `chatCheckBacksSwitched`).
pub fn chat_check_backs_switched(app: &mut App, enabled: bool) {
    // TS `scheduledSettingsPatch`: on is the default, so only `false` is stored; turning it
    // back on clears the key.
    let saved = if enabled {
        let stores = &app.services.stores;
        if stores.writable() {
            stores
                .settings
                .mutate(|document| {
                    if let Some(settings) = document
                        .as_object_mut()
                        .and_then(|root| root.get_mut("settings"))
                        .and_then(Value::as_object_mut)
                    {
                        settings.remove("chatCheckBacks");
                    }
                    Ok(())
                })
                .map_err(|error| error.to_string())
        } else {
            Err(aiden_config::SettingsWriteError::ReadOnly.to_string())
        }
    } else {
        let mut patch = aiden_json::Object::new();
        patch.insert("chatCheckBacks", Value::Bool(false));
        app.services.stores.patch_settings(patch).map_err(|error| error.to_string())
    };
    if let Err(error) = saved {
        app.toast_error_now(&error, None);
        return;
    }
    app.github_pr.chat_check_backs = enabled;
    if !enabled {
        app.services.github.check_backs.cancel_all();
    }
}

/// `settings.chatCheckBacks` as saved (Settings → Scheduled tasks shows it).
pub fn saved_chat_check_backs(app: &App) -> bool {
    read_check_backs_setting(&app.services.stores)
}

/// `chats:followThroughFollowPullRequest`: follows this chat's current pull request on behalf of
/// the person (`/follow` slash command).
pub fn follow_current_pull_request(app: &App, chat_id: &str) -> Result<(), String> {
    let target = resolve_pull_request_target(&app.services.github.pr_service, chat_id, None)?;
    app.services
        .github
        .pr_follows
        .follow(StartFollowInput {
            chat_id: chat_id.to_owned(),
            host: target.host,
            repository: target.repository,
            number: target.number,
            url: target.url,
            title: target.title,
            started_by: FollowStartedBy::Person,
        })
        .map(|_| ())
}

/// `chats:followThrough` pull requests in the orchestration view shape.
pub fn follow_views(app: &App, chat_id: &str) -> Vec<aiden_chat_orchestration::follow_through::PullRequestFollowView> {
    app.services
        .github
        .pr_follows
        .list(chat_id)
        .into_iter()
        .map(|f| {
            let started_by = serde_json::to_value(f.started_by).ok().and_then(|v| v.as_str().map(str::to_owned));
            let state = serde_json::to_value(f.state).ok().and_then(|v| v.as_str().map(str::to_owned));
            let ended_reason =
                f.ended_reason.and_then(|r| serde_json::to_value(r).ok()).and_then(|v| v.as_str().map(str::to_owned));
            aiden_chat_orchestration::follow_through::PullRequestFollowView {
                host: f.host,
                repository: f.repository,
                number: f.number,
                url: f.url,
                title: f.title,
                started_at: f.started_at,
                started_by: started_by.unwrap_or_default(),
                state: state.unwrap_or_default(),
                status: f.status,
                notices_sent: f.notices_sent as u64,
                ended_at: f.ended_at,
                ended_reason,
                last_checked_at: f.last_checked_at,
                problem: f.problem,
            }
        })
        .collect()
}

// ── Composer chip + popover (`ChatPullRequestsChip`) ──────────────────────────

/// TS `chatPullRequestChecksLabel`.
pub fn checks_label(state: Option<ChatPullRequestChecksState>) -> Option<&'static str> {
    match state? {
        ChatPullRequestChecksState::Passing => Some("Checks passing"),
        ChatPullRequestChecksState::Failing => Some("Checks failing"),
        ChatPullRequestChecksState::Pending => Some("Checks pending"),
    }
}

/// TS `chatPullRequestStateLabel`.
pub fn state_label(view: &ChatPullRequestView) -> &'static str {
    match view.state {
        Some(ChatPullRequestState::Merged) => "Merged",
        Some(ChatPullRequestState::Closed) => "Closed",
        _ if view.is_draft == Some(true) => "Draft",
        _ => "Open",
    }
}

pub(crate) fn state_icon(view: &ChatPullRequestView, p: &Pal) -> El {
    let (glyph, ink) = match view.state {
        Some(ChatPullRequestState::Merged) => (&lucide::GIT_MERGE, p.text2),
        Some(ChatPullRequestState::Closed) => (&lucide::GIT_PULL_REQUEST_CLOSED, p.text2),
        _ if view.is_draft == Some(true) => (&lucide::GIT_PULL_REQUEST_DRAFT, p.text2),
        _ => (&lucide::GIT_PULL_REQUEST, p.status(aiden_ui::pal::Tone::Green).ink),
    };
    icon(glyph, 14.0).color(ink).a11y_hidden()
}

fn source_hint(view: &ChatPullRequestView) -> Option<&'static str> {
    match view.source? {
        ChatPullRequestSource::Created => Some("Created from Aiden"),
        ChatPullRequestSource::BranchDiscovered => Some("Detected after push"),
        _ => None,
    }
}

fn pr_ref(view: &ChatPullRequestView) -> ChatPullRequestRef {
    ChatPullRequestRef { host: view.host.clone(), repository: view.repository.clone(), number: view.number }
}

/// TS `composerContextChips(...).pullRequest` for a started chat: a Git branch in a repository
/// whose remote can host pull requests, with something to show.
pub fn chip_visible(app: &App) -> bool {
    let ui = &app.github_pr;
    let workspace = app.top_bar_workspace_entry();
    let started = ui.chat_id.is_some() && app.composer_snap.has_messages;
    let probe = &app.environment_ui.git_probe;
    composer_context_chips(&ComposerContextChipsInput {
        stage: if started { ComposerContextStage::Started } else { ComposerContextStage::Draft },
        has_folder: workspace
            .is_some_and(|ws| !ws.no_workspace && ws.folder_path.as_deref().is_some_and(|folder| !folder.is_empty())),
        access_off: workspace.is_none_or(|ws| app.workspace_permission_for(&ws.id) == "none"),
        git_repo: probe.is_repo && (probe.detached || probe.branch.is_some()),
        pull_request_remote: ui.remote_can_host,
        pull_request: ContextPullRequests {
            linked: ui.links.len(),
            pending: 0,
            current: ui.current.is_some(),
            branch_can_open: ui.branch_can_open,
        },
        ..ComposerContextChipsInput::default()
    })
    .pull_request
}

/// The composer's Pull requests chip and its popover.
pub fn composer_chip(app: &App, p: &Pal, t: &Type) -> Option<El> {
    if !chip_visible(app) {
        return None;
    }
    let ui = &app.github_pr;
    let chat_id = ui.chat_id.clone()?;
    let labels = chip_labels(ui);
    let trigger = Button::<App>::new(PR_CHIP_KEY, labels.text.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::GIT_PULL_REQUEST)
        .gap(6.0)
        .padding(8.0)
        .tint(p.text2)
        .aria_label(labels.aria_label.clone())
        .on_press(move |s: &mut App, _| {
            let open = !s.github_pr.popover_open;
            s.github_pr.popover_open = open;
            if open {
                request_refresh(s, &chat_id);
            }
        })
        .build(p, t);
    let trigger = aiden_feature_composer::return_strip_focus::<App>(trigger, chip_visible);
    let mut wrap = el().key("composer-pull-requests-wrap").child(trigger);
    if ui.popover_open {
        wrap = wrap.child(popover(app, p, t));
    }
    let mut strip = row().key("composer-pull-requests").items_center().child(wrap);
    if !ui.chip_announcement.is_empty() {
        strip = strip.child(
            el().key(PR_ANNOUNCEMENT_KEY)
                .role("status")
                .live_region(rune::LiveRegion::Polite)
                .absolute(0.0, 0.0)
                .size(1.0, 1.0)
                .clip_rounded(0.0)
                .child(text(ui.chip_announcement.clone()).font(t.small)),
        );
    }
    Some(strip)
}

fn popover(app: &App, p: &Pal, t: &Type) -> El {
    let ui = &app.github_pr;
    let mut rows: Vec<ChatPullRequestView> = ui.links.clone();
    if let Some(current) = &ui.current
        && !rows.iter().any(|v| same_pull_request_ref(&pr_ref(v), &pr_ref(current)))
    {
        rows.push(current.clone());
    }
    let status = chat_pull_request_list_status(ChatPullRequestListStatusInput {
        rows: rows.len(),
        links_loaded: ui.links_loaded,
        links_failed: ui.links_failed,
    });
    let now = app.now();
    let paused_until = ui.refresh_rate_limited_until.unwrap_or(0).max(ui.current_rate_limited_until.unwrap_or(0));
    let mut body = col().key("chat-pr-popover-body").px(6.0).pb(8.0).max_h(320.0).scroll(rune::ScrollSpec::default());
    if paused_until > now && status != ChatPullRequestListStatus::Error {
        body = body.child(
            row()
                .role("status")
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(8.0)
                .child(icon(&lucide::CLOCK_3, 14.0).color(p.text2).a11y_hidden())
                .child(
                    text(format!("{}. Showing saved details.", format_github_paused_until(paused_until, now)))
                        .font(t.small)
                        .color(p.text2),
                ),
        );
    }
    if ui.refresh_failed && status != ChatPullRequestListStatus::Error {
        let chat_id = ui.chat_id.clone().unwrap_or_default();
        body = body.child(
            row()
                .role("alert")
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(8.0)
                .child(
                    text("Couldn’t refresh from GitHub. Showing saved details.").font(t.small).color(p.text2).grow(1.0),
                )
                .child(
                    Button::<App>::new("chat-pr-refresh-retry", "Try again")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |s: &mut App, _| request_refresh(s, &chat_id))
                        .build(p, t),
                ),
        );
    }
    match status {
        ChatPullRequestListStatus::Loading => {
            body = body.child(
                col()
                    .role("status")
                    .label("Loading pull requests")
                    .gap(6.0)
                    .px(8.0)
                    .py(12.0)
                    .child(el().h(14.0).w_frac(0.75).radius(RADII.pill).fill(p.control))
                    .child(el().h(14.0).w_frac(0.5).radius(RADII.pill).fill(p.control)),
            );
        }
        ChatPullRequestListStatus::Error => {
            let chat_id = ui.chat_id.clone().unwrap_or_default();
            body = body.child(
                row()
                    .role("alert")
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .py(12.0)
                    .child(text("Couldn’t load pull requests for this chat.").font(t.small).color(p.text2).grow(1.0))
                    .child(
                        Button::<App>::new("chat-pr-load-retry", "Try again")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |s: &mut App, _| {
                                reload_open_chat(s, &chat_id);
                                request_refresh(s, &chat_id);
                            })
                            .build(p, t),
                    ),
            );
        }
        ChatPullRequestListStatus::Empty => {
            body = body.child(
                text("No pull requests are linked to this chat yet.")
                    .key("chat-pr-empty")
                    .font(t.small)
                    .color(p.text3)
                    .px(8.0)
                    .py(12.0),
            );
        }
        ChatPullRequestListStatus::List => {
            let mut list = col().role("list");
            for view in &rows {
                let current = ui.current.as_ref().is_some_and(|c| same_pull_request_ref(&pr_ref(view), &pr_ref(c)));
                list = list.child(pr_row(app, view, current, p, t));
            }
            body = body.child(list);
        }
    }
    let mut pop = col()
        .key("chat-pr-popover")
        .role("dialog")
        .label("Pull requests linked to this chat")
        .w(352.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(PR_CHIP_KEY, rune::Side::Top, rune::Align::Start, 6.0)
        .raise()
        .on_key(|s: &mut App, ev, _| {
            if ev.key == rune::Key::Escape {
                s.github_pr.popover_open = false;
                return true;
            }
            false
        })
        .child(
            row()
                .items_center()
                .justify_between()
                .px(12.0)
                .pt(10.0)
                .pb(4.0)
                .child(text("Pull requests").role("heading").font(t.small_strong).color(p.text2)),
        )
        .child(body);
    for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
        pop = pop.box_shadow(shadow);
    }
    if let Some(current) = &ui.current {
        let url = current.url.clone();
        let checks = checks_label(current.checks_state.flatten())
            .map(|l| format!(" · {}", l.to_lowercase()))
            .unwrap_or_default();
        pop = pop.child(el().h(1.0).w_full().fill(p.separator)).child(
            row()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(12.0)
                .py(8.0)
                .child(text(format!("PR #{}{checks}", current.number)).font(t.small).color(p.text3))
                .child(
                    Button::<App>::new("chat-pr-view", "View pull request")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .trailing_icon(&lucide::EXTERNAL_LINK)
                        .tint(p.accent_text)
                        .on_press(move |s: &mut App, _| drop(crate::links::open_external(s, &url)))
                        .build(p, t),
                ),
        );
    }
    pop
}

fn pr_row(app: &App, view: &ChatPullRequestView, current: bool, p: &Pal, t: &Type) -> El {
    let chat_id = app.github_pr.chat_id.clone().unwrap_or_default();
    let mut title = row().min_w(0.0).items_center().gap(6.0).child(
        text(format!("#{}{}", view.number, view.title.as_deref().map(|t| format!(" {t}")).unwrap_or_default()))
            .font(t.small_strong)
            .color(p.text)
            .truncate(),
    );
    if current {
        title = title.child(badge("Current", BadgeColor::Blue, true, p, t));
    }
    if !view.linked {
        title = title.child(badge("Not linked", BadgeColor::Gray, true, p, t));
    }
    let branches = format!(
        "{}{} → {}",
        if view.repository.is_empty() { String::new() } else { format!("{} · ", view.repository) },
        view.head_branch.as_deref().unwrap_or("?"),
        view.base_branch.as_deref().unwrap_or("?")
    );
    let mut status = row().items_center().gap(8.0).mt(4.0);
    status = match checks_label(view.checks_state.flatten()) {
        Some(label) => status.child(badge(
            label,
            match view.checks_state.flatten() {
                Some(ChatPullRequestChecksState::Passing) => BadgeColor::Green,
                Some(ChatPullRequestChecksState::Failing) => BadgeColor::Red,
                _ => BadgeColor::Warning,
            },
            true,
            p,
            t,
        )),
        None => status.child(text(state_label(view)).font(t.small).color(p.text3)),
    };
    if let Some(hint) = source_hint(view) {
        status = status.child(text(hint).font(t.small).color(p.text3).truncate());
    }
    let mut actions = row().gap(2.0);
    let url = view.url.clone();
    actions = actions.child(
        Button::<App>::new(format!("chat-pr-open-{}", view.number), "Open on GitHub")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::EXTERNAL_LINK)
            .icon_only()
            .aria_label(format!("Open pull request #{} on GitHub", view.number))
            .on_press(move |s: &mut App, _| drop(crate::links::open_external(s, &url)))
            .build(p, t),
    );
    if view.linked {
        let target = pr_ref(view);
        let number = view.number;
        actions = actions.child(
            Button::<App>::new(format!("chat-pr-unlink-{}", view.number), "Unlink from chat")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::GIT_PULL_REQUEST_CLOSED)
                .icon_only()
                .aria_label(format!("Unlink pull request #{number} from this chat"))
                .on_press(move |s: &mut App, _| match s.services.github.pr_service.unlink(&chat_id, &target) {
                    Ok(_) => {
                        s.toast_now(
                            aiden_ui::toast::ToastKind::Success,
                            &format!("Unlinked PR #{number} from this chat."),
                            None,
                        );
                        reload_open_chat(s, &chat_id);
                        reload_sidebar_badges(s);
                    }
                    Err(error) => s.toast_error_now(&error, None),
                })
                .build(p, t),
        );
    }
    row()
        .key(format!("chat-pr-row-{}-{}", view.repository, view.number))
        .role("listitem")
        .min_w(0.0)
        .items_start()
        .gap(8.0)
        .radius(RADII.control)
        .px(8.0)
        .py(8.0)
        .child(el().pt(2.0).child(state_icon(view, p)))
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(title)
                .child(text(branches).font(t.small).color(p.text3).truncate().mt(2.0))
                .child(status),
        )
        .child(actions)
}
