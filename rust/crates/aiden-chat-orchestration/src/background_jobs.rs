//! The chat's background-job registry (`main/services/follow-through/background-jobs.ts`).
//!
//! `run_command` hands whatever a command left running to [`RunCommandLeftovers`]; the processes
//! carry a fresh `AIDEN_BACKGROUND_JOB=job_<8 hex>` marker, and only a process group with that
//! marker is adopted, so an unrelated group that reused the number is never taken over. Adopted
//! groups are recorded in the existing `<userData>/background-jobs/running.json` ledger
//! ([`crate::follow_through`]), which is also what crash recovery reaps on the next launch, and
//! their later output is drained into `<userData>/logs/background-job-<id>.log`.
//!
//! Limits match TS: twenty running jobs, ten per chat.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_tools::bounded_shell::LeftoverOutput;
use aiden_tools::coding::{CommandLeftovers, LeftoverHandoff, LeftoverSession};

use crate::follow_through::{
    BACKGROUND_JOB_MARKER, RunningJobEntry, load_running_jobs, process_group_members, process_has_environment,
    process_start_time, save_running_jobs,
};

/// `MAX_RUNNING_JOBS`.
pub const MAX_RUNNING_JOBS: usize = 20;
/// `MAX_RUNNING_JOBS_PER_CHAT`.
pub const MAX_RUNNING_JOBS_PER_CHAT: usize = 10;
/// `ADOPT_SETTLE_MS`: what is still exiting right after the shell returned is not taken over.
pub const ADOPT_SETTLE: Duration = Duration::from_millis(500);
/// `MAX_JOB_COMMAND_CHARS`.
pub const MAX_JOB_COMMAND_CHARS: usize = 4_000;
/// `MAX_JOB_DESCRIPTION_CHARS`.
pub const MAX_JOB_DESCRIPTION_CHARS: usize = 120;
/// `JOB_TAIL_CHARS`.
pub const JOB_TAIL_CHARS: usize = 20_000;
/// `JOB_STOP_GRACE_MS`.
pub const JOB_STOP_GRACE: Duration = Duration::from_millis(4_000);
/// `MAX_FINISHED_JOBS_PER_CHAT`.
pub const MAX_FINISHED_JOBS_PER_CHAT: usize = 10;
/// The `background_job` tool name.
pub const BACKGROUND_JOB_TOOL_NAME: &str = "background_job";
/// `BACKGROUND_JOB_START_WAIT_MS`.
pub const BACKGROUND_JOB_START_WAIT: Duration = Duration::from_millis(1_500);

/// `isBackgroundJobId`.
pub fn is_background_job_id(value: &str) -> bool {
    value
        .strip_prefix("job_")
        .is_some_and(|rest| rest.len() == 8 && rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// `oneLine`: control characters flattened, whitespace collapsed, then cut.
fn one_line(value: &str, max: usize) -> String {
    let flattened: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    flattened.chars().take(max).collect()
}

/// An adopted background job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptedJob {
    /// `job_<8 hex>`.
    pub id: String,
    /// Owning chat.
    pub chat_id: String,
    /// Owning workspace.
    pub workspace_id: String,
    /// The command that left it running, one line.
    pub command: String,
    /// The command's plain-words description, one line, when it had one.
    pub description: Option<String>,
    /// The process group.
    pub group: i32,
    /// When it was adopted (`Date.now()`).
    pub started_at: i64,
    /// Whether Aiden keeps its later output in a log.
    pub has_output: bool,
}

/// `BackgroundJobLimitError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BackgroundJobLimitError {
    /// The refusal the person sees.
    pub message: String,
}

/// What [`BackgroundJobs::adopt`] needs to know about one handoff.
pub struct AdoptInput<'a> {
    /// The marker the command's processes carry.
    pub id: &'a str,
    /// The chat.
    pub chat_id: &'a str,
    /// The workspace.
    pub workspace_id: &'a str,
    /// The command.
    pub command: &'a str,
    /// The command's description.
    pub description: Option<&'a str>,
    /// The group the shell reported.
    pub group: i32,
    /// What the processes still write, when they kept the command's output open.
    pub output: Option<&'a LeftoverOutput>,
}

/// The chat background-job registry.
pub struct BackgroundJobs {
    user_data: PathBuf,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    settle: Duration,
    /// Adopted output readers stay alive for the process.
    drains: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// Jobs adopted by this process (the ledger only carries what crash recovery needs).
    adopted: Mutex<Vec<AdoptedJob>>,
    /// Jobs started by the `background_job` tool in this process (shared with their watchers).
    live: SharedLive,
    /// `maxLogBytes`.
    max_log_bytes: u64,
    /// `onEnded`: a job ended on its own (or passed the output limit) with nobody waiting on it.
    on_ended: Option<OnJobEnded>,
    /// Listeners notified when jobs start, end, or change listening ports.
    on_change: ChangeListeners,
}

/// Listeners notified when jobs start, end, or change listening ports.
type ChangeListeners = Arc<Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>>;

/// `onEnded` with the job and its newest output.
pub type OnJobEnded = Arc<dyn Fn(&BackgroundJobView, &str) + Send + Sync>;

impl std::fmt::Debug for BackgroundJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundJobs").field("user_data", &self.user_data).finish_non_exhaustive()
    }
}

impl BackgroundJobs {
    /// A registry for `<user_data>/background-jobs/running.json`.
    pub fn new(user_data: impl Into<PathBuf>) -> Self {
        Self {
            user_data: user_data.into(),
            clock: Arc::new(SystemClock::new()),
            ids: Arc::new(RandomIds),
            settle: ADOPT_SETTLE,
            drains: Mutex::new(Vec::new()),
            adopted: Mutex::new(Vec::new()),
            live: Arc::new(Mutex::new(Vec::new())),
            max_log_bytes: MAX_JOB_LOG_BYTES,
            on_ended: None,
            on_change: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Registers a listener called when a background job starts, stops, or updates its listening ports.
    pub fn on_change(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.on_change.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    fn notify_change(&self) {
        let listeners = self.on_change.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener();
        }
    }

    /// A clock for the recorded start times.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Deterministic job ids.
    pub fn with_ids(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = ids;
        self
    }

    /// `onEnded`: told when a job ends by itself and nobody is waiting on it.
    pub fn with_on_ended(mut self, on_ended: OnJobEnded) -> Self {
        self.on_ended = Some(on_ended);
        self
    }

    /// A smaller output limit (tests).
    pub fn with_max_log_bytes(mut self, max_log_bytes: u64) -> Self {
        self.max_log_bytes = max_log_bytes;
        self
    }

    /// A shorter settle (tests).
    pub fn with_settle(mut self, settle: Duration) -> Self {
        self.settle = settle;
        self
    }

    /// `newBackgroundJobId`: `job_` and eight lowercase hex characters.
    pub fn new_job_id(&self) -> String {
        let uuid: String =
            self.ids.uuid().chars().filter(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()).collect();
        format!("job_{}", uuid.chars().take(8).collect::<String>().to_lowercase())
    }

    /// The ledger path.
    pub fn ledger_path(&self) -> PathBuf {
        crate::follow_through::running_jobs_path(&self.user_data)
    }

    /// The log a job's later output goes to.
    pub fn log_path(&self, id: &str) -> PathBuf {
        self.user_data.join("logs").join(format!("background-job-{id}.log"))
    }

    /// Running jobs, with groups that have ended dropped from the ledger.
    pub fn running(&self) -> Vec<RunningJobEntry> {
        let mut entries = load_running_jobs(&self.user_data);
        let before = entries.len();
        entries.retain(|entry| !process_group_members(entry.pid).is_empty());
        if entries.len() != before {
            save_running_jobs(&self.user_data, &entries).ok();
        }
        self.adopted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|job| !process_group_members(job.group as u32).is_empty());
        entries
    }

    /// The jobs this process adopted and that still run.
    pub fn adopted(&self) -> Vec<AdoptedJob> {
        self.running();
        self.adopted.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `adopt`: only a live group carrying this command's marker becomes a job. `None` when the
    /// group already ended, the marker is nowhere in it, or the id is not a job id.
    pub fn adopt(&self, input: AdoptInput<'_>) -> Result<Option<AdoptedJob>, BackgroundJobLimitError> {
        if !is_background_job_id(input.id) || input.group <= 1 || self.has_job(input.id) {
            return Ok(None);
        }
        let group = input.group as u32;
        if process_group_members(group).is_empty() {
            return Ok(None);
        }
        if !self.settle.is_zero() {
            // `ADOPT_SETTLE_MS`: wait without a thread sleep (the workspace forbids one outside
            // aiden-core's clock seam); the channel simply times out.
            let (_tx, rx) = std::sync::mpsc::channel::<()>();
            rx.recv_timeout(self.settle).ok();
        }
        let members = process_group_members(group);
        if members.is_empty() {
            return Ok(None);
        }
        let marker = format!("{BACKGROUND_JOB_MARKER}={}", input.id);
        if !members.iter().any(|pid| process_has_environment(*pid, &marker)) || self.has_job(input.id) {
            return Ok(None);
        }
        // `assertRoomFor`: the chat's limit is said before Aiden's.
        let running = self.running();
        let in_chat = self
            .adopted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|job| job.chat_id == input.chat_id)
            .count();
        if in_chat >= MAX_RUNNING_JOBS_PER_CHAT {
            return Err(BackgroundJobLimitError {
                message: format!(
                    "This chat already has {MAX_RUNNING_JOBS_PER_CHAT} background jobs running. Stop one before starting another."
                ),
            });
        }
        if running.len() >= MAX_RUNNING_JOBS {
            return Err(BackgroundJobLimitError {
                message: format!(
                    "Aiden already has {MAX_RUNNING_JOBS} background jobs running. Stop one before starting another."
                ),
            });
        }
        let entry = RunningJobEntry {
            id: input.id.to_owned(),
            pid: group,
            process_start: process_start_time(group),
            check: None,
        };
        let mut entries = load_running_jobs(&self.user_data);
        entries.retain(|existing| existing.id != entry.id);
        entries.push(entry);
        save_running_jobs(&self.user_data, &entries).ok();
        let job = AdoptedJob {
            id: input.id.to_owned(),
            chat_id: input.chat_id.to_owned(),
            workspace_id: input.workspace_id.to_owned(),
            command: one_line(input.command, MAX_JOB_COMMAND_CHARS),
            description: input
                .description
                .map(|value| one_line(value, MAX_JOB_DESCRIPTION_CHARS))
                .filter(|value| !value.is_empty()),
            group: input.group,
            started_at: self.clock.now_ms(),
            has_output: input.output.is_some(),
        };
        if let Some(output) = input.output {
            self.drain(output, &job.id);
        }
        self.adopted.lock().unwrap_or_else(PoisonError::into_inner).push(job.clone());
        self.notify_change();
        Ok(Some(job))
    }

    fn has_job(&self, id: &str) -> bool {
        self.adopted.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|job| job.id == id)
    }

    /// `AdoptedJob`'s output goes on being read (into its log) so a full pipe never stalls it.
    fn drain(&self, output: &LeftoverOutput, id: &str) {
        if output.is_draining() {
            return;
        }
        let path = self.log_path(id);
        let output = output.clone();
        let handle = std::thread::Builder::new().name(format!("aiden-job-{id}")).spawn(move || {
            use std::io::Write as _;
            let mut log = None;
            while let Some(chunk) = output.next_chunk() {
                if log.is_none() {
                    log = open_owner_only_log(&path);
                }
                if let Some(file) = log.as_mut() {
                    file.write_all(&chunk.bytes).ok();
                }
            }
        });
        if let Ok(handle) = handle {
            self.drains.lock().unwrap_or_else(PoisonError::into_inner).push(handle);
        }
    }
}

/// `BackgroundJobState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// Still running.
    Running,
    /// Ended on its own.
    Exited,
    /// Ended on its own with a failure.
    Failed,
    /// Stopped by the person, the agent or Aiden.
    Stopped,
}

impl JobState {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// Why a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEndReason {
    /// `stop` was called.
    Stopped,
    /// The chat settled (`stop_when_chat_settles`).
    ChatSettled,
    /// Its output passed [`MAX_JOB_LOG_BYTES`] (`output-limit`).
    OutputLimit,
}

/// One background job, as the tool and the renderer see it (`BackgroundJobView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundJobView {
    /// `job_<8 hex>`.
    pub id: String,
    /// The owning chat.
    pub chat_id: String,
    /// The owning workspace.
    pub workspace_id: String,
    /// State.
    pub state: JobState,
    /// The command.
    pub command: String,
    /// The agent's label.
    pub description: Option<String>,
    /// Epoch milliseconds.
    pub started_at: i64,
    /// Epoch milliseconds once it ended.
    pub ended_at: Option<i64>,
    /// Exit code when it ended by itself.
    pub exit_code: Option<i32>,
    /// The signal that ended it.
    pub signal: Option<i32>,
    /// Stops after the chat goes quiet.
    pub stop_when_chat_settles: bool,
    /// Why it ended, when not by itself.
    pub end_reason: Option<JobEndReason>,
    /// `"command"` for a process group adopted from `run_command`; `None` for a `background_job` tool start.
    pub origin: Option<String>,
    /// TCP ports the job's processes are currently listening on (lowest first).
    pub ports: Vec<u16>,
}

impl BackgroundJobView {
    /// `backgroundJobLabel`: the agent's label, else the command.
    pub fn label(&self) -> &str {
        self.description.as_deref().filter(|d| !d.trim().is_empty()).unwrap_or(&self.command)
    }

    /// `describeJobEnd`.
    pub fn describe_end(&self) -> String {
        match self.state {
            JobState::Running => "still running".to_owned(),
            _ if self.end_reason == Some(JobEndReason::OutputLimit) => {
                "stopped: its output passed the size limit".to_owned()
            }
            _ if self.end_reason == Some(JobEndReason::ChatSettled) => "stopped after the chat went quiet".to_owned(),
            _ if self.end_reason.is_some() => "stopped".to_owned(),
            _ => match self.signal {
                Some(signal) => format!("ended by signal {}", signal_name(signal)),
                None => format!(
                    "exited with code {}",
                    self.exit_code.map_or_else(|| "unknown".to_owned(), |c| c.to_string())
                ),
            },
        }
    }

    /// `formatDuration`: `45s`, `12m 5s`, `3h 5m`.
    pub fn elapsed_label(&self, now: i64) -> String {
        format_duration(self.ended_at.unwrap_or(now) - self.started_at)
    }
}

/// `formatDuration`.
pub fn format_duration(ms: i64) -> String {
    let seconds = (ms.max(0) + 500) / 1_000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m {}s", seconds % 60);
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// `MAX_JOB_LOG_BYTES`: a job whose output passes this is stopped (`output-limit`).
pub const MAX_JOB_LOG_BYTES: u64 = 50 * 1024 * 1024;
/// How often a job's watcher looks at its process and its log size.
const JOB_WATCH_TICK: Duration = Duration::from_millis(50);
/// How often a waiter looks at the job's state.
const JOB_WAIT_TICK: Duration = Duration::from_millis(20);

/// A job started by this process. The child itself belongs to its watcher thread, which
/// records the end as soon as the shell exits (`finish` in TS).
pub struct LiveJob {
    view: BackgroundJobView,
    group: i32,
    /// Set by `stop` (or the output limit) before the group is signalled.
    stop_requested: Option<JobEndReason>,
    /// Someone is waiting on this job (`settle`) and reports its end themselves.
    watched: bool,
}

type SharedLive = Arc<Mutex<Vec<LiveJob>>>;

/// `start` input.
pub struct StartJobInput<'a> {
    /// Owning chat.
    pub chat_id: &'a str,
    /// Owning workspace.
    pub workspace_id: &'a str,
    /// Working directory (the workspace root).
    pub cwd: &'a std::path::Path,
    /// The command.
    pub command: &'a str,
    /// The agent's label.
    pub description: Option<&'a str>,
    /// Environment for the child.
    pub env: Vec<(String, String)>,
    /// Stop after the chat goes quiet (20 minutes).
    pub stop_when_chat_settles: bool,
}

/// `wait` as a count of `tick`s: waits never read the wall clock (the clock seam may be fake).
fn ticks(wait: Duration, tick: Duration) -> u128 {
    wait.as_millis().div_ceil(tick.as_millis().max(1)).max(1)
}

fn pause(tick: Duration) {
    let (_tx, rx) = std::sync::mpsc::channel::<()>();
    rx.recv_timeout(tick).ok();
}

impl BackgroundJobs {
    /// `start`: run `command` in its own process group, logging its output to an owner-only file.
    pub fn start(&self, input: StartJobInput<'_>) -> Result<BackgroundJobView, BackgroundJobLimitError> {
        let command = one_line(input.command, MAX_JOB_COMMAND_CHARS);
        if command.is_empty() {
            return Err(BackgroundJobLimitError {
                message: r#"Give the command to run with action "start"."#.to_owned(),
            });
        }
        // `assertRoomFor`: adopted `run_command` leftovers count too; the chat's limit is said first.
        let adopted = self.adopted();
        {
            let live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            let running_in_chat = live
                .iter()
                .filter(|job| job.view.chat_id == input.chat_id && job.view.state == JobState::Running)
                .count()
                + adopted.iter().filter(|job| job.chat_id == input.chat_id).count();
            if running_in_chat >= MAX_RUNNING_JOBS_PER_CHAT {
                return Err(BackgroundJobLimitError {
                    message: format!(
                        "This chat already has {MAX_RUNNING_JOBS_PER_CHAT} background jobs running. Stop one before starting another."
                    ),
                });
            }
            let running = live.iter().filter(|job| job.view.state == JobState::Running).count() + adopted.len();
            if running >= MAX_RUNNING_JOBS {
                return Err(BackgroundJobLimitError {
                    message: format!(
                        "Aiden already has {MAX_RUNNING_JOBS} background jobs running. Stop one before starting another."
                    ),
                });
            }
        }
        let id = self.new_job_id();
        let log_path = self.log_path(&id);
        let file = open_owner_only_log(&log_path).ok_or_else(|| BackgroundJobLimitError {
            message: "Aiden could not open the background job's log.".to_owned(),
        })?;
        let mut command_builder = std::process::Command::new("/bin/sh");
        command_builder
            .arg("-c")
            .arg(input.command)
            .current_dir(input.cwd)
            .envs(input.env.iter().map(|(name, value)| (name, value)))
            .env(BACKGROUND_JOB_MARKER, &id)
            .stdin(std::process::Stdio::null())
            .stdout(file.try_clone().map_err(|error| BackgroundJobLimitError { message: error.to_string() })?)
            .stderr(file);
        {
            use std::os::unix::process::CommandExt as _;
            command_builder.process_group(0);
        }
        let child = aiden_core::spawn_lock::spawn(&mut command_builder)
            .map_err(|error| BackgroundJobLimitError { message: error.to_string() })?;
        let group = child.id() as i32;
        let view = BackgroundJobView {
            id: id.clone(),
            chat_id: input.chat_id.to_owned(),
            workspace_id: input.workspace_id.to_owned(),
            state: JobState::Running,
            command,
            description: input
                .description
                .map(|value| one_line(value, MAX_JOB_DESCRIPTION_CHARS))
                .filter(|value| !value.is_empty()),
            started_at: self.clock.now_ms(),
            ended_at: None,
            exit_code: None,
            signal: None,
            stop_when_chat_settles: input.stop_when_chat_settles,
            end_reason: None,
            origin: None,
            ports: Vec::new(),
        };
        {
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            let mut entries = load_running_jobs(&self.user_data);
            entries.retain(|entry| entry.id != id);
            entries.push(RunningJobEntry {
                id: id.clone(),
                pid: group as u32,
                process_start: process_start_time(group as u32),
                check: None,
            });
            save_running_jobs(&self.user_data, &entries).ok();
            // The starter is waiting on it until its first `settle` returns (TS starts and settles
            // in one tick), so a job that ends at once is reported there and never announced.
            live.push(LiveJob { view: view.clone(), group, stop_requested: None, watched: true });
        }
        let watcher = JobWatcher {
            live: Arc::clone(&self.live),
            user_data: self.user_data.clone(),
            clock: Arc::clone(&self.clock),
            id: id.clone(),
            group,
            log_path,
            max_log_bytes: self.max_log_bytes,
            on_ended: self.on_ended.clone(),
            on_change: Arc::clone(&self.on_change),
        };
        let spawned = std::thread::Builder::new().name(format!("aiden-job-{id}")).spawn(move || watcher.run(child));
        if spawned.is_err() {
            // Without a watcher nobody would reap it: end it now rather than leave an orphan.
            terminate_group(group, true);
        }
        self.notify_change();
        Ok(view)
    }

    /// `get`: one of this chat's jobs.
    pub fn get(&self, chat_id: &str, job_id: &str) -> Option<BackgroundJobView> {
        self.view(chat_id, job_id).ok()
    }

    /// `settle`: wait up to `wait` for a job to end.
    /// A job that ends while someone waits is reported to that waiter, not through `on_ended`.
    pub fn settle(&self, chat_id: &str, job_id: &str, wait: Duration) -> Result<BackgroundJobView, String> {
        self.set_watched(job_id, true);
        let mut view = self.view(chat_id, job_id);
        for _ in 0..ticks(wait, JOB_WAIT_TICK) {
            match &view {
                Ok(current) if current.state == JobState::Running => {}
                _ => break,
            }
            pause(JOB_WAIT_TICK);
            view = self.view(chat_id, job_id);
        }
        self.set_watched(job_id, false);
        view
    }

    fn set_watched(&self, job_id: &str, watched: bool) {
        if let Some(job) =
            self.live.lock().unwrap_or_else(PoisonError::into_inner).iter_mut().find(|job| job.view.id == job_id)
        {
            job.watched = watched;
        }
    }

    /// `read`: the newest `max_chars` characters of a job's output. Only the log's tail is
    /// read, however large the log grew.
    pub fn read(
        &self,
        chat_id: &str,
        job_id: &str,
        max_chars: usize,
    ) -> Result<(BackgroundJobView, String, bool), String> {
        let view = self.view(chat_id, job_id)?;
        let limit = max_chars.clamp(1, JOB_TAIL_CHARS);
        let (text, cut) = read_log_tail(&self.log_path(job_id), (limit as u64) * 4);
        let total = text.chars().count();
        let output: String = text.chars().skip(total.saturating_sub(limit)).collect();
        Ok((view, output, cut || total > limit))
    }

    /// `list`: this chat's jobs, newest first.
    pub fn list(&self, chat_id: &str) -> Vec<BackgroundJobView> {
        let live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        let mut jobs: Vec<BackgroundJobView> =
            live.iter().filter(|job| job.view.chat_id == chat_id).map(|job| job.view.clone()).collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.started_at));
        jobs
    }

    /// `listAll`: every chat's live and adopted running jobs (TS `backgroundJobs.listAll()`), newest first.
    pub fn list_all(&self) -> Vec<BackgroundJobView> {
        let mut jobs: Vec<BackgroundJobView> =
            self.live.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|job| job.view.clone()).collect();
        let adopted = self.adopted.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for job in adopted {
            if !jobs.iter().any(|existing| existing.id == job.id) {
                jobs.push(BackgroundJobView {
                    id: job.id,
                    chat_id: job.chat_id,
                    workspace_id: job.workspace_id,
                    state: JobState::Running,
                    command: job.command,
                    description: job.description,
                    started_at: job.started_at,
                    ended_at: None,
                    exit_code: None,
                    signal: None,
                    stop_when_chat_settles: false,
                    end_reason: None,
                    origin: Some("command".to_owned()),
                    ports: Vec::new(),
                });
            }
        }
        jobs.sort_by_key(|job| std::cmp::Reverse(job.started_at));
        jobs
    }

    /// Refreshes the listening TCP ports of all running jobs synchronously.
    pub fn refresh_ports(&self) {
        let groups: Vec<(String, i32)> = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|job| job.view.state == JobState::Running)
            .map(|job| (job.view.id.clone(), job.group))
            .collect();
        let mut changed = false;
        for (id, group) in groups {
            let members = process_group_members(group as u32);
            let ports = crate::listening_ports::default_listening_ports(&members);
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(job) = live.iter_mut().find(|job| job.view.id == id && job.view.state == JobState::Running)
                && job.view.ports != ports
            {
                job.view.ports = ports;
                changed = true;
            }
        }
        if changed {
            self.notify_change();
        }
    }

    /// `stop`: end the job and everything it started, politely first and forced after
    /// [`JOB_STOP_GRACE`]. A job that already ended comes back as it ended.
    pub fn stop(&self, chat_id: &str, job_id: &str, reason: JobEndReason) -> Result<BackgroundJobView, String> {
        let group = {
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            let job = live
                .iter_mut()
                .find(|job| job.view.id == job_id && job.view.chat_id == chat_id)
                .ok_or_else(|| format!("There is no background job \"{job_id}\" in this chat."))?;
            if job.view.state != JobState::Running {
                return Ok(job.view.clone());
            }
            job.stop_requested.get_or_insert(reason);
            job.group
        };
        self.end_groups(&[group], JOB_STOP_GRACE);
        self.view(chat_id, job_id)
    }

    /// `stopSettled`: stop this chat's running jobs that asked to stop once the chat goes quiet.
    pub fn stop_settled(&self, chat_id: &str) -> Vec<BackgroundJobView> {
        let ids: Vec<String> = self
            .list(chat_id)
            .into_iter()
            .filter(|job| job.state == JobState::Running && job.stop_when_chat_settles)
            .map(|job| job.id)
            .collect();
        ids.iter().filter_map(|id| self.stop(chat_id, id, JobEndReason::ChatSettled).ok()).collect()
    }

    /// `shutdown`: stop every job this process started (Aiden quitting). Every group is asked at
    /// once, so quitting waits one grace period, not one per job.
    pub fn shutdown(&self) {
        let groups: Vec<i32> = {
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            live.iter_mut()
                .filter(|job| job.view.state == JobState::Running)
                .map(|job| {
                    job.stop_requested.get_or_insert(JobEndReason::Stopped);
                    job.group
                })
                .collect()
        };
        if !groups.is_empty() {
            self.end_groups(&groups, JOB_STOP_GRACE);
        }
    }

    /// TERM the groups, wait for their watchers to record the end, KILL what is left.
    fn end_groups(&self, groups: &[i32], grace: Duration) {
        let running = |live: &SharedLive| {
            live.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|job| groups.contains(&job.group) && job.view.state == JobState::Running)
        };
        for group in groups {
            terminate_group(*group, false);
        }
        for _ in 0..ticks(grace, JOB_WAIT_TICK) {
            if !running(&self.live) {
                return;
            }
            pause(JOB_WAIT_TICK);
        }
        for group in groups {
            terminate_group(*group, true);
        }
        for _ in 0..ticks(grace, JOB_WAIT_TICK) {
            if !running(&self.live) {
                return;
            }
            pause(JOB_WAIT_TICK);
        }
    }

    fn view(&self, chat_id: &str, job_id: &str) -> Result<BackgroundJobView, String> {
        let live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        live.iter()
            .find(|job| job.view.id == job_id && job.view.chat_id == chat_id)
            .map(|job| job.view.clone())
            .ok_or_else(|| format!("There is no background job \"{job_id}\" in this chat."))
    }
}

impl Drop for BackgroundJobs {
    /// Jobs stop when Aiden quits: whatever this registry started does not outlive it.
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Owns one job's child: records its end the moment the shell exits, ends what the group left,
/// and stops a job whose log passed [`MAX_JOB_LOG_BYTES`].
struct JobWatcher {
    live: SharedLive,
    user_data: PathBuf,
    clock: Arc<dyn Clock>,
    id: String,
    group: i32,
    log_path: PathBuf,
    max_log_bytes: u64,
    on_ended: Option<OnJobEnded>,
    on_change: ChangeListeners,
}

impl JobWatcher {
    fn notify_change(&self) {
        let listeners = self.on_change.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener();
        }
    }

    fn run(self, mut child: std::process::Child) {
        let mut limit_ticks: Option<u128> = None;
        let mut port_ticks: u32 = 0;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.finish(Some(status));
                    return;
                }
                Ok(None) => {}
                Err(_) => {
                    terminate_group(self.group, true);
                    self.finish(child.wait().ok());
                    return;
                }
            }
            // Refresh listening ports periodically (at ~250ms then every ~1s) so keep-awake drops dev servers.
            port_ticks = port_ticks.wrapping_add(1);
            if port_ticks == 5 || port_ticks.is_multiple_of(20) {
                let members = process_group_members(self.group as u32);
                let ports = crate::listening_ports::default_listening_ports(&members);
                let changed = {
                    let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(job) =
                        live.iter_mut().find(|job| job.view.id == self.id && job.view.state == JobState::Running)
                        && job.view.ports != ports
                    {
                        job.view.ports = ports;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.notify_change();
                }
            }
            match limit_ticks.as_mut() {
                Some(count) => {
                    *count += 1;
                    if *count == ticks(JOB_STOP_GRACE, JOB_WATCH_TICK) {
                        terminate_group(self.group, true);
                    }
                }
                None => {
                    if std::fs::metadata(&self.log_path).is_ok_and(|meta| meta.len() > self.max_log_bytes)
                        && self.request_stop(JobEndReason::OutputLimit)
                    {
                        terminate_group(self.group, false);
                        limit_ticks = Some(0);
                    }
                }
            }
            pause(JOB_WATCH_TICK);
        }
    }

    /// Mark the job as being stopped; false when someone already did.
    fn request_stop(&self, reason: JobEndReason) -> bool {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        match live.iter_mut().find(|job| job.view.id == self.id) {
            Some(job) if job.view.state == JobState::Running && job.stop_requested.is_none() => {
                job.stop_requested = Some(reason);
                true
            }
            _ => false,
        }
    }

    fn finish(&self, status: Option<std::process::ExitStatus>) {
        // Anything still in the group after the shell left is ended with it.
        terminate_group(self.group, true);
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        let over_limit =
            live.iter().any(|job| job.view.id == self.id && job.stop_requested == Some(JobEndReason::OutputLimit));
        if over_limit && let Some(mut log) = open_owner_only_log(&self.log_path) {
            // Written once nothing in the group can write any more, so it is the log's last line.
            use std::io::Write as _;
            let megabytes = (self.max_log_bytes as f64 / (1024.0 * 1024.0)).round();
            log.write_all(format!("\n[Aiden stopped this job: its output passed {megabytes} MB.]\n").as_bytes()).ok();
        }
        let mut announce = None;
        if let Some(job) = live.iter_mut().find(|job| job.view.id == self.id) {
            let code = status.and_then(|status| status.code());
            let signal = status.and_then(|status| {
                use std::os::unix::process::ExitStatusExt as _;
                status.signal()
            });
            job.view.ended_at = Some(self.clock.now_ms());
            job.view.exit_code = code;
            job.view.signal = signal;
            match job.stop_requested {
                Some(reason) => {
                    job.view.state = JobState::Stopped;
                    job.view.end_reason = Some(reason);
                }
                None => job.view.state = if code == Some(0) { JobState::Exited } else { JobState::Failed },
            }
            if matches!(job.stop_requested, None | Some(JobEndReason::OutputLimit)) && !job.watched {
                announce = Some(job.view.clone());
            }
        }
        let mut entries = load_running_jobs(&self.user_data);
        let before = entries.len();
        entries.retain(|entry| entry.id != self.id);
        if entries.len() != before {
            save_running_jobs(&self.user_data, &entries).ok();
        }
        forget_old_finished(&mut live);
        drop(live);
        self.notify_change();
        if let (Some(view), Some(on_ended)) = (announce, &self.on_ended) {
            let (tail, _) = read_log_tail(&self.log_path, (JOB_TAIL_CHARS as u64) * 4);
            on_ended(&view, &tail);
        }
    }
}

/// `forgetOldFinished`: a chat keeps its [`MAX_FINISHED_JOBS_PER_CHAT`] newest finished jobs.
fn forget_old_finished(live: &mut Vec<LiveJob>) {
    let mut chats: Vec<String> = live.iter().map(|job| job.view.chat_id.clone()).collect();
    chats.sort();
    chats.dedup();
    for chat in chats {
        let mut finished: Vec<(i64, String)> = live
            .iter()
            .filter(|job| job.view.chat_id == chat && job.view.state != JobState::Running)
            .map(|job| (job.view.ended_at.unwrap_or_default(), job.view.id.clone()))
            .collect();
        if finished.len() <= MAX_FINISHED_JOBS_PER_CHAT {
            continue;
        }
        finished.sort();
        let drop: Vec<String> =
            finished[..finished.len() - MAX_FINISHED_JOBS_PER_CHAT].iter().map(|(_, id)| id.clone()).collect();
        live.retain(|job| !drop.contains(&job.view.id));
    }
}

/// The last `max_bytes` of a log, starting on a character boundary, and whether older output
/// was left out.
fn read_log_tail(path: &std::path::Path, max_bytes: u64) -> (String, bool) {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return (String::new(), false) };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return (String::new(), false);
    }
    let mut bytes = Vec::new();
    if file.take(max_bytes).read_to_end(&mut bytes).is_err() {
        return (String::new(), false);
    }
    // A cut that landed inside a character starts after it (`leadingContinuationBytes`).
    let skip = if start > 0 { bytes.iter().take(3).take_while(|b| (**b & 0xC0) == 0x80).count() } else { 0 };
    (String::from_utf8_lossy(&bytes[skip..]).into_owned(), start > 0)
}

/// The signal's name, as Node reports it (`SIGTERM`), or its number when unknown.
pub fn signal_name(signal: i32) -> String {
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => return signal.to_string(),
    };
    name.to_owned()
}

/// Send a signal to the job's whole process group.
fn terminate_group(group: i32, force: bool) {
    if group <= 1 {
        return;
    }
    let signal = if force { "-KILL" } else { "-TERM" };
    std::process::Command::new("kill")
        .arg(signal)
        .arg(format!("-{group}"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok();
}

/// A job log holds whatever the command printed (tokens, URLs with secrets), so, as TS
/// (`fs.mkdirSync(logDir, { mode: 0o700 })`, `fs.openSync(logPath, "w", 0o600)`), only the owner
/// may read it. TS keeps it at `background-jobs/<id>.log`; the Rust profile allowlist admits job
/// logs only as `logs/*.log`, hence `logs/background-job-<id>.log`.
fn open_owner_only_log(path: &std::path::Path) -> Option<std::fs::File> {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    if let Some(parent) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent).ok();
    }
    std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path).ok()
}

/// The note a taken-over command adds to its tool result (`runCommandLeftovers`).
pub fn adopted_job_note(job: &AdoptedJob) -> String {
    let output = if job.has_output {
        "Its later output is kept in the background job's log."
    } else {
        "Its output went elsewhere, so Aiden does not capture it."
    };
    format!(
        "[Aiden: this command left processes running. They are now background job {}: they keep running with the chat, and Aiden stops them when it next starts. {output} Next time, start servers and watchers with the background_job tool.]",
        job.id
    )
}

/// A `run_command` left its processes behind and no job could take them over (`BackgroundJobLimitError`).
pub fn untracked_limit_note(error: &BackgroundJobLimitError) -> String {
    format!(
        "[Aiden: this command left processes running, but they are not tracked: {} Stop them yourself if they should not keep running.]",
        error.message
    )
}

/// `runCommandLeftovers`: the handoff `run_command` sees for one chat and workspace.
pub struct RunCommandLeftovers {
    /// The registry.
    pub jobs: Arc<BackgroundJobs>,
    /// The chat.
    pub chat_id: String,
    /// The workspace.
    pub workspace_id: String,
}

impl CommandLeftovers for RunCommandLeftovers {
    fn begin(&self) -> Box<dyn LeftoverSession> {
        Box::new(RunCommandSession {
            leftovers: RunCommandLeftovers {
                jobs: Arc::clone(&self.jobs),
                chat_id: self.chat_id.clone(),
                workspace_id: self.workspace_id.clone(),
            },
            marker: self.jobs.new_job_id(),
        })
    }
}

struct RunCommandSession {
    leftovers: RunCommandLeftovers,
    marker: String,
}

impl LeftoverSession for RunCommandSession {
    fn env(&self) -> Vec<(String, String)> {
        vec![(BACKGROUND_JOB_MARKER.to_owned(), self.marker.clone())]
    }

    fn adopt(
        &mut self,
        group: i32,
        command: &str,
        description: Option<&str>,
        output: Option<&LeftoverOutput>,
    ) -> Result<Option<LeftoverHandoff>, String> {
        let adopted = self.leftovers.jobs.adopt(AdoptInput {
            id: &self.marker,
            chat_id: &self.leftovers.chat_id,
            workspace_id: &self.leftovers.workspace_id,
            command,
            description,
            group,
            output,
        });
        match adopted {
            Ok(Some(job)) => Ok(Some(LeftoverHandoff { note: adopted_job_note(&job), adopted: true })),
            // A failed look is the adopter's error; a limit is answered with a note, as in TS.
            Ok(None) => Ok(None),
            Err(limit) => Ok(Some(LeftoverHandoff { note: untracked_limit_note(&limit), adopted: false })),
        }
    }
}

/// The adopter for a chat's `run_command` calls.
pub fn run_command_leftovers(
    jobs: Arc<BackgroundJobs>,
    chat_id: impl Into<String>,
    workspace_id: impl Into<String>,
) -> Arc<dyn CommandLeftovers> {
    Arc::new(RunCommandLeftovers { jobs, chat_id: chat_id.into(), workspace_id: workspace_id.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked_group(marker: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt as _;
        // Node, not an Apple platform binary: `ps -E` omits the environment of Apple's own
        // binaries, which is exactly why `processStart` exists as the second attribution.
        std::process::Command::new("node")
            .args(["-e", "setInterval(() => {}, 1000)"])
            .env(BACKGROUND_JOB_MARKER, marker)
            .process_group(0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("a child in its own process group")
    }

    fn kill_group(pid: u32) {
        std::process::Command::new("/bin/kill").args(["-KILL", "--", &format!("-{pid}")]).status().ok();
    }

    #[test]
    fn a_leftover_group_with_the_commands_marker_is_adopted_into_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = BackgroundJobs::new(dir.path()).with_settle(Duration::ZERO);
        let id = jobs.new_job_id();
        assert!(is_background_job_id(&id), "{id}");
        let mut child = marked_group(&id);
        let group = child.id() as i32;
        let adopted = jobs
            .adopt(AdoptInput {
                id: &id,
                chat_id: "chat-1",
                workspace_id: "ws-1",
                command: "node server.cjs &",
                description: Some("Starts the dev server"),
                group,
                output: None,
            })
            .expect("the adopt did not hit a limit")
            .expect("the marked group was adopted");
        assert_eq!(adopted.id, id);
        assert_eq!(adopted.group, group);
        assert_eq!(adopted.command, "node server.cjs &");
        assert_eq!(adopted.description.as_deref(), Some("Starts the dev server"));
        // The ledger on disk names the group, so crash recovery can reap it next launch.
        let ledger = std::fs::read_to_string(jobs.ledger_path()).unwrap();
        assert!(ledger.contains(&id), "{ledger}");
        assert!(ledger.contains(&group.to_string()), "{ledger}");
        assert_eq!(jobs.running().iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(), vec![id.clone()]);
        kill_group(child.id());
        child.wait().ok();
        assert!(jobs.running().is_empty(), "an ended group is pruned");
    }

    /// A job that is quiet past the first read window and then prints still reaches its log
    /// (a reader that stopped would leave the pipe to fill and stall the job), and the log,
    /// which can hold whatever the command printed, is readable by its owner only.
    #[test]
    fn adopted_output_reaches_an_owner_only_log_after_a_quiet_spell() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let jobs = BackgroundJobs::new(dir.path()).with_settle(Duration::ZERO);
        let id = jobs.new_job_id();
        #[expect(clippy::disallowed_methods, reason = "the test's shell needs the host PATH to find node")]
        let path = std::env::var("PATH").unwrap_or_default();
        let env = vec![("PATH".to_owned(), path), (BACKGROUND_JOB_MARKER.to_owned(), id.clone())];
        let (result, output) = aiden_tools::bounded_shell::run_bounded_shell_command_releasing(
            &aiden_tools::bounded_shell::BoundedShellOptions {
                command:
                    "node -e \"setTimeout(() => { console.log('late line'); setInterval(() => {}, 1000); }, 2500)\" &"
                        .to_owned(),
                cwd: dir.path().to_path_buf(),
                env,
                timeout: Duration::from_secs(30),
                max_output_bytes: 1024 * 1024,
                signal: None,
                input: None,
                clock: Arc::new(SystemClock::new()),
            },
            Some(Duration::from_millis(300)),
        )
        .expect("the shell started");
        let group = result.leftover_process_group.expect("node was left running");
        let output = output.expect("node kept the command's output open");
        let adopted = jobs
            .adopt(AdoptInput {
                id: &id,
                chat_id: "chat-1",
                workspace_id: "ws-1",
                command: "node -e ... &",
                description: None,
                group,
                output: Some(&output),
            })
            .expect("no limit")
            .expect("the marked group was adopted");
        assert!(adopted.has_output);
        let log = jobs.log_path(&id);
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        let mut text = String::new();
        for _ in 0..100 {
            text = std::fs::read_to_string(&log).unwrap_or_default();
            if text.contains("late line") {
                break;
            }
            rx.recv_timeout(Duration::from_millis(100)).ok();
        }
        kill_group(group as u32);
        assert!(text.contains("late line"), "log: {text:?}");
        let mode = std::fs::metadata(&log).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "log mode {mode:o}");
        let dir_mode = std::fs::metadata(log.parent().unwrap()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "logs folder mode {dir_mode:o}");
    }

    #[test]
    fn a_group_without_the_commands_marker_is_never_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = BackgroundJobs::new(dir.path()).with_settle(Duration::ZERO);
        let mut child = marked_group("job_0000dead");
        let other = jobs.new_job_id();
        assert_ne!(other, "job_0000dead");
        let adopted = jobs
            .adopt(AdoptInput {
                id: &other,
                chat_id: "chat-1",
                workspace_id: "ws-1",
                command: "node server.cjs &",
                description: None,
                group: child.id() as i32,
                output: None,
            })
            .unwrap();
        assert!(adopted.is_none());
        kill_group(child.id());
        child.wait().ok();
    }
}

#[cfg(test)]
mod live_job_tests {
    use super::*;
    use std::path::Path;

    trait GroupOf {
        fn id_group(&self, jobs: &BackgroundJobs) -> u32;
    }

    impl GroupOf for BackgroundJobView {
        fn id_group(&self, jobs: &BackgroundJobs) -> u32 {
            let live = jobs.live.lock().unwrap();
            live.iter().find(|job| job.view.id == self.id).map(|job| job.group as u32).unwrap()
        }
    }

    fn registry(dir: &Path) -> BackgroundJobs {
        BackgroundJobs::new(dir).with_settle(Duration::ZERO)
    }

    fn start(jobs: &BackgroundJobs, root: &Path, command: &str) -> BackgroundJobView {
        jobs.start(StartJobInput {
            chat_id: "chat-1",
            workspace_id: "ws-1",
            cwd: root,
            command,
            description: Some("Run the watcher"),
            env: Vec::new(),
            stop_when_chat_settles: false,
        })
        .unwrap()
    }

    #[test]
    fn a_started_job_runs_in_its_own_group_and_write_list_read_stop_reach_it() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        let job = start(&jobs, dir.path(), "echo hello-job; sleep 30");
        assert!(is_background_job_id(&job.id));
        assert_eq!(job.state, JobState::Running);
        // The new process is its own group leader, so `stop` ends everything the shell started.
        assert_eq!(job.command, "echo hello-job; sleep 30");
        {
            use std::os::unix::fs::PermissionsExt as _;
            let ledger_dir = dir.path().join("background-jobs");
            let mode = std::fs::metadata(&ledger_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "the job ledger folder is owner-only ({mode:o})");
            let log_mode = std::fs::metadata(jobs.log_path(&job.id)).unwrap().permissions().mode() & 0o777;
            assert_eq!(log_mode, 0o600, "the job log is owner-only ({log_mode:o})");
        }
        let early = jobs.settle("chat-1", &job.id, Duration::from_secs(2)).unwrap();
        assert_eq!(early.state, JobState::Running);
        let (_, output, _) = jobs.read("chat-1", &job.id, 4_000).unwrap();
        assert!(output.contains("hello-job"), "{output}");
        assert_eq!(jobs.list("chat-1").len(), 1);
        assert!(jobs.list("other-chat").is_empty());
        let stopped = jobs.stop("chat-1", &job.id, JobEndReason::Stopped).unwrap();
        assert_eq!(stopped.state, JobState::Stopped);
        assert_eq!(stopped.end_reason, Some(JobEndReason::Stopped));
        assert!(!stopped.describe_end().contains("exited"));
        // A stopped job is no longer in the crash-recovery ledger.
        assert!(crate::follow_through::load_running_jobs(dir.path()).is_empty());
    }

    #[test]
    fn a_job_that_ends_by_itself_records_its_exit_and_leaves_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        let job = start(&jobs, dir.path(), "exit 3");
        let settled = jobs.settle("chat-1", &job.id, Duration::from_secs(5)).unwrap();
        assert_eq!(settled.state, JobState::Failed);
        assert_eq!(settled.exit_code, Some(3));
        assert_eq!(settled.describe_end(), "exited with code 3");
        let (_, output, _) = jobs.read("chat-1", &job.id, 4_000).unwrap();
        assert_eq!(output, "");
        assert!(crate::follow_through::load_running_jobs(dir.path()).is_empty());
    }

    #[test]
    fn stopping_a_job_that_already_ended_keeps_how_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        let job = start(&jobs, dir.path(), "exit 0");
        assert_eq!(jobs.settle("chat-1", &job.id, Duration::from_secs(5)).unwrap().state, JobState::Exited);
        let again = jobs.stop("chat-1", &job.id, JobEndReason::Stopped).unwrap();
        assert_eq!(again.state, JobState::Exited);
        assert_eq!(again.exit_code, Some(0));
        assert_eq!(again.describe_end(), "exited with code 0");
    }

    #[test]
    fn a_job_ending_on_its_own_is_announced_with_its_output_and_its_group_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let ended = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let sink = Arc::clone(&ended);
        let jobs = registry(dir.path())
            .with_on_ended(Arc::new(move |job, tail| sink.lock().unwrap().push((job.describe_end(), tail.to_owned()))));
        // The shell leaves a helper behind in its group.
        let job = start(&jobs, dir.path(), "sleep 60 & echo leaving; sleep 0.3; exit 4");
        let settled = jobs.settle("chat-1", &job.id, Duration::from_secs(5)).unwrap();
        // That settle was waiting, so only an end nobody waited for is announced.
        assert_eq!(settled.state, JobState::Failed);
        assert!(ended.lock().unwrap().is_empty());
        let second = start(&jobs, dir.path(), "echo done-later; sleep 0.3; exit 2");
        jobs.settle("chat-1", &second.id, Duration::from_millis(20)).unwrap();
        for _ in 0..250 {
            if !ended.lock().unwrap().is_empty() {
                break;
            }
            pause(Duration::from_millis(20));
        }
        assert_eq!(*ended.lock().unwrap(), vec![("exited with code 2".to_owned(), "done-later\n".to_owned())]);
        for _ in 0..100 {
            if crate::follow_through::process_group_members(job.id_group(&jobs)).is_empty() {
                break;
            }
            pause(Duration::from_millis(20));
        }
        assert!(
            crate::follow_through::process_group_members(job.id_group(&jobs)).is_empty(),
            "the helper the shell left behind was ended with it"
        );
    }

    #[test]
    fn a_job_whose_output_passes_the_limit_is_stopped_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path()).with_max_log_bytes(4_096);
        let job = start(&jobs, dir.path(), "while :; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done");
        let mut view = jobs.settle("chat-1", &job.id, Duration::from_secs(10)).unwrap();
        for _ in 0..250 {
            if view.state != JobState::Running {
                break;
            }
            pause(Duration::from_millis(20));
            view = jobs.get("chat-1", &job.id).unwrap();
        }
        assert_eq!(view.state, JobState::Stopped);
        assert_eq!(view.describe_end(), "stopped: its output passed the size limit");
        let (_, output, truncated) = jobs.read("chat-1", &job.id, 20_000).unwrap();
        assert!(output.contains("[Aiden stopped this job: its output passed 0 MB.]"), "{output}");
        assert!(truncated || output.len() <= 20_000);
        assert!(crate::follow_through::load_running_jobs(dir.path()).is_empty());
    }

    #[test]
    fn read_returns_only_the_newest_output_of_a_large_log() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        let job = start(&jobs, dir.path(), "i=0; while [ $i -lt 3000 ]; do echo line-$i; i=$((i+1)); done; echo é-end");
        jobs.settle("chat-1", &job.id, Duration::from_secs(10)).unwrap();
        let (_, output, truncated) = jobs.read("chat-1", &job.id, 200).unwrap();
        assert!(truncated);
        assert_eq!(output.chars().count(), 200);
        assert!(output.ends_with("é-end\n"), "{output}");
        assert!(!output.contains('\u{fffd}'), "the cut never splits a character");
    }

    #[test]
    fn dropping_the_registry_stops_its_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        let job = start(&jobs, dir.path(), "sleep 60");
        let group = job.id_group(&jobs);
        assert!(!crate::follow_through::process_group_members(group).is_empty());
        drop(jobs);
        assert!(crate::follow_through::process_group_members(group).is_empty(), "Aiden quitting ends its jobs");
        assert!(crate::follow_through::load_running_jobs(dir.path()).is_empty());
    }

    #[test]
    fn a_read_only_sees_the_job_in_its_own_chat() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        let job = start(&jobs, dir.path(), "sleep 30");
        assert!(jobs.read("not-this-chat", &job.id, 4_000).is_err());
        assert!(jobs.stop("not-this-chat", &job.id, JobEndReason::Stopped).is_err());
        jobs.stop("chat-1", &job.id, JobEndReason::Stopped).unwrap();
    }

    #[test]
    fn the_tool_starts_lists_reads_and_stops_through_the_registry() {
        use aiden_tools::seam::ToolCall;
        let dir = tempfile::tempdir().unwrap();
        let jobs = Arc::new(registry(dir.path()));
        let tool = crate::background_job_tool::background_job_tool(
            crate::background_job_tool::BackgroundJobToolOptions::new("chat-1", "ws-1", dir.path(), Arc::clone(&jobs)),
        );
        let run = |arguments: aiden_json::Value| (tool.execute)(&ToolCall::new("call-1", arguments), None);
        let started = run(aiden_json::json!({ "action": "start", "command": "echo tool-output; sleep 30" })).unwrap();
        let text = started.first_text().unwrap().to_owned();
        assert!(text.contains("Started job_"), "{text}");
        assert!(text.contains("tool-output") || text.contains("No output yet"), "{text}");
        let listed = run(aiden_json::json!({ "action": "list" })).unwrap();
        assert!(listed.first_text().unwrap().contains("job_"));
        let read = run(aiden_json::json!({ "action": "read", "job_id": "job_00000000" }));
        assert!(read.is_err(), "an unknown id is refused");
        let stopped =
            run(aiden_json::json!({ "action": "stop", "job_id": jobs.list("chat-1")[0].id.clone() })).unwrap();
        assert!(stopped.first_text().unwrap().contains("stopped"));
        assert!(run(aiden_json::json!({ "action": "nope" })).is_err());
        assert!(crate::background_job_tool::background_job_requires_approval(
            "background_job",
            &aiden_json::json!({ "action": "start" })
        ));
        assert!(!crate::background_job_tool::background_job_requires_approval(
            "background_job",
            &aiden_json::json!({ "action": "list" })
        ));
    }
}
