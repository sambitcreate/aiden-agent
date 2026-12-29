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

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_tools::bounded_shell::LeftoverOutput;
use aiden_tools::coding::{CommandLeftovers, LeftoverHandoff, LeftoverSession};

use crate::follow_through::{
    BACKGROUND_JOB_MARKER, ProcessLookups, RunningCheckMeta, RunningJobEntry, end_marked, group_exists, marked_members,
    process_group_members, reap_running_jobs, signal_group, update_running_jobs, wait_until,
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
/// `MAX_FINISHED_JOBS`: finished jobs kept across all chats. Over the cap, the chat with the most
/// finished jobs loses its oldest first, so one busy chat cannot push out another's only result.
pub const MAX_FINISHED_JOBS: usize = 50;
/// `MAX_BACKGROUND_JOB_PORTS`.
pub const MAX_BACKGROUND_JOB_PORTS: usize = 5;
/// `UNLISTED_PORTS`: the Node inspector and Vite's hot-reload socket, never an address to open.
const UNLISTED_PORTS: [u16; 2] = [9229, 24678];
/// `ADOPTED_JOB_POLL_MS`: how often an adopted job's process group is checked for having ended.
pub const ADOPTED_JOB_POLL: Duration = Duration::from_millis(1_000);
/// How many polls pass between looks for a job's own (marked) processes.
const ADOPTED_JOB_OWNER_CHECK_POLLS: u64 = 5;
const ADOPTED_JOB_NOTE: &str =
    "[A command left this running. Aiden can stop it, but it does not see its output or exit code.]\n";
const ADOPTED_JOB_OUTPUT_NOTE: &str =
    "[A command left this running. Its output from here on is below; it has no exit code.]\n";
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
    inner: Arc<Inner>,
}

/// Told when jobs start, end, or change listening ports, with the job's chat.
type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

/// `onEnded` with the job and its newest output.
pub type OnJobEnded = Arc<dyn Fn(&BackgroundJobView, &str) + Send + Sync>;

/// The TCP ports these processes listen on.
pub type PortLookup = Arc<dyn Fn(&[u32]) -> Vec<u16> + Send + Sync>;

/// `log`: what went wrong, and the error.
pub type JobLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// How many jobs may run and stay listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobLimits {
    /// `maxRunningPerChat`.
    pub running_per_chat: usize,
    /// `maxRunning`.
    pub running: usize,
    /// `maxFinished`, across all chats.
    pub finished: usize,
}

impl Default for JobLimits {
    fn default() -> Self {
        Self { running_per_chat: MAX_RUNNING_JOBS_PER_CHAT, running: MAX_RUNNING_JOBS, finished: MAX_FINISHED_JOBS }
    }
}

struct Inner {
    user_data: PathBuf,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    settle: Duration,
    stop_grace: Duration,
    adopted_poll: Duration,
    max_log_bytes: u64,
    limits: JobLimits,
    lookups: ProcessLookups,
    /// `None` turns port lookups off.
    ports: Option<PortLookup>,
    log: Option<JobLog>,
    /// `onEnded`: a job ended on its own (or passed the output limit) with nobody waiting on it.
    on_ended: Option<OnJobEnded>,
    on_change: Mutex<Vec<ChangeListener>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Aiden is quitting: nothing new starts.
    closed: bool,
    jobs: Vec<LiveJob>,
    /// Last launch's jobs whose marked processes outlived cleanup; kept in the ledger so the next
    /// launch tries again.
    carried_over: Vec<RunningJobEntry>,
    /// Goal checks running now, or left by an earlier launch and not yet confirmed stopped.
    checks: Vec<RunningJobEntry>,
    /// Every ledger id this registry wrote; the other entries belong to design mode.
    recorded: HashSet<String>,
}

impl std::fmt::Debug for BackgroundJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundJobs").field("user_data", &self.inner.user_data).finish_non_exhaustive()
    }
}

impl BackgroundJobs {
    /// A registry for `<user_data>/background-jobs/running.json`.
    pub fn new(user_data: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Inner {
                user_data: user_data.into(),
                clock: Arc::new(SystemClock::new()),
                ids: Arc::new(RandomIds),
                settle: ADOPT_SETTLE,
                stop_grace: JOB_STOP_GRACE,
                adopted_poll: ADOPTED_JOB_POLL,
                max_log_bytes: MAX_JOB_LOG_BYTES,
                limits: JobLimits::default(),
                lookups: ProcessLookups::default(),
                ports: Some(Arc::new(crate::listening_ports::default_listening_ports)),
                log: None,
                on_ended: None,
                on_change: Mutex::default(),
                state: Mutex::default(),
            }),
        }
    }

    /// Options apply while the registry is being built: nothing shares it before its first job.
    fn configure(mut self, change: impl FnOnce(&mut Inner)) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            change(inner);
        }
        self
    }

    /// Registers a listener called when a background job starts, stops, or updates its listening ports.
    pub fn on_change(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.on_chat_change(Arc::new(move |_| listener()));
    }

    /// `onChange`: the listener also hears whose job changed.
    pub fn on_chat_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) {
        self.inner.on_change.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    /// A clock for the recorded start times.
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        self.configure(|inner| inner.clock = clock)
    }

    /// Deterministic job ids.
    pub fn with_ids(self, ids: Arc<dyn IdSource>) -> Self {
        self.configure(|inner| inner.ids = ids)
    }

    /// `onEnded`: told when a job ends by itself and nobody is waiting on it.
    pub fn with_on_ended(self, on_ended: OnJobEnded) -> Self {
        self.configure(|inner| inner.on_ended = Some(on_ended))
    }

    /// `maxLogBytes`.
    pub fn with_max_log_bytes(self, max_log_bytes: u64) -> Self {
        self.configure(|inner| inner.max_log_bytes = max_log_bytes)
    }

    /// `adoptSettleMs`.
    pub fn with_settle(self, settle: Duration) -> Self {
        self.configure(|inner| inner.settle = settle)
    }

    /// `stopGraceMs`.
    pub fn with_stop_grace(self, stop_grace: Duration) -> Self {
        self.configure(|inner| inner.stop_grace = stop_grace)
    }

    /// `adoptedPollMs`.
    pub fn with_adopted_poll(self, adopted_poll: Duration) -> Self {
        self.configure(|inner| inner.adopted_poll = adopted_poll)
    }

    /// `maxRunningPerChat`, `maxRunning` and `maxFinished`.
    pub fn with_limits(self, limits: JobLimits) -> Self {
        self.configure(|inner| inner.limits = limits)
    }

    /// `processStartTime`, `processGroupMembers`, `processHasEnvironment` and `markedProcesses`.
    pub fn with_lookups(self, lookups: ProcessLookups) -> Self {
        self.configure(|inner| inner.lookups = lookups)
    }

    /// `listeningPorts`; `None` turns port lookups off.
    pub fn with_port_lookup(self, ports: Option<PortLookup>) -> Self {
        self.configure(|inner| inner.ports = ports)
    }

    /// `log`.
    pub fn with_log(self, log: JobLog) -> Self {
        self.configure(|inner| inner.log = Some(log))
    }

    /// `newBackgroundJobId`: `job_` and eight lowercase hex characters.
    pub fn new_job_id(&self) -> String {
        let uuid: String =
            self.inner.ids.uuid().chars().filter(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()).collect();
        format!("job_{}", uuid.chars().take(8).collect::<String>().to_lowercase())
    }

    /// The ledger path.
    pub fn ledger_path(&self) -> PathBuf {
        crate::follow_through::running_jobs_path(&self.inner.user_data)
    }

    /// The log a job's later output goes to.
    pub fn log_path(&self, id: &str) -> PathBuf {
        self.inner.log_path(id)
    }

    /// Running jobs, with groups that have ended dropped from the ledger.
    pub fn running(&self) -> Vec<RunningJobEntry> {
        let mut live = Vec::new();
        update_running_jobs(&self.inner.user_data, |entries| {
            entries.retain(|entry| !process_group_members(entry.pid).is_empty());
            live.clone_from(entries);
        })
        .ok();
        live
    }

    /// The jobs this process adopted and that still run.
    pub fn adopted(&self) -> Vec<AdoptedJob> {
        self.inner
            .lock()
            .jobs
            .iter()
            .filter(|job| job.adopted && job.running() && group_exists(job.view.pid))
            .map(LiveJob::as_adopted)
            .collect()
    }

    /// `adopt`: track what a `run_command` call left running (a server started with a trailing
    /// `&`) as a job of the chat, so it is listed, can be stopped, and ends with the chat or with
    /// Aiden. Only a live group carrying this command's marker counts. Adopted jobs have no exit
    /// code, and their end is not announced to the chat. `None` when the group already ended, what
    /// was left exits after a short wait, the marker is nowhere in it, or the id is not a job id.
    pub fn adopt(&self, input: AdoptInput<'_>) -> Result<Option<AdoptedJob>, BackgroundJobLimitError> {
        let inner = &self.inner;
        let group = input.group.max(0) as u32;
        let open = || {
            let state = inner.lock();
            !state.closed && !state.jobs.iter().any(|job| job.view.id == input.id)
        };
        if !is_background_job_id(input.id) || !open() || !group_exists(group) {
            return Ok(None);
        }
        if !inner.settle.is_zero() {
            pause(inner.settle);
        }
        if !open() || !group_exists(group) {
            return Ok(None);
        }
        match marked_members(&inner.lookups, group, input.id) {
            Ok(members) if !members.is_empty() => {}
            Ok(_) => return Ok(None),
            Err(error) => {
                inner.note("What a command left running could not be looked at.", &error);
                return Ok(None);
            }
        }
        let process_start = (inner.lookups.start_time)(group);
        let job = {
            let mut state = inner.lock();
            if state.closed || state.jobs.iter().any(|job| job.view.id == input.id) {
                return Ok(None);
            }
            inner.assert_room_for(&state, input.chat_id)?;
            state.jobs.push(LiveJob {
                view: BackgroundJobView {
                    id: input.id.to_owned(),
                    chat_id: input.chat_id.to_owned(),
                    workspace_id: input.workspace_id.to_owned(),
                    state: JobState::Running,
                    command: one_line(input.command, MAX_JOB_COMMAND_CHARS),
                    description: label(input.description),
                    started_at: inner.clock.now_ms(),
                    ended_at: None,
                    exit_code: None,
                    signal: None,
                    stop_when_chat_settles: false,
                    end_reason: None,
                    origin: Some("command".to_owned()),
                    ports: Vec::new(),
                    pid: group,
                },
                process_start,
                stop_requested: None,
                watched: false,
                unreported: false,
                adopted: true,
                has_output: input.output.is_some(),
            });
            state.jobs.last().map(LiveJob::as_adopted)
        };
        if let Some(output) = input.output {
            Inner::drain(inner, output, input.id);
        }
        inner.write_record().ok();
        Inner::watch_adopted(inner, input.id, group);
        inner.notify_change(input.chat_id);
        Ok(job)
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
    /// `stop` was called, without saying by whom.
    Stopped,
    /// The person pressed Stop.
    Person,
    /// The agent's `stop` action.
    Agent,
    /// Aiden quit.
    AppQuit,
    /// Its chat was deleted.
    ChatDeleted,
    /// The workspace's folder access changed.
    AccessChanged,
    /// The chat settled (`stop_when_chat_settles`).
    ChatSettled,
    /// Its output passed [`MAX_JOB_LOG_BYTES`] (`output-limit`).
    OutputLimit,
}

impl JobEndReason {
    /// The TS string (`BackgroundJobEndReason`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped | Self::Person => "person",
            Self::Agent => "agent",
            Self::AppQuit => "app-quit",
            Self::ChatDeleted => "chat-deleted",
            Self::AccessChanged => "access-changed",
            Self::ChatSettled => "chat-settled",
            Self::OutputLimit => "output-limit",
        }
    }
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
    /// The job's process group (`pid`).
    pub pid: u32,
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
            // Aiden never saw an adopted job's exit code.
            _ if self.origin.as_deref() == Some("command") => "ended".to_owned(),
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

/// A job of this process. A started job's child belongs to its watcher thread, which records the
/// end as soon as the shell exits (`finish` in TS); an adopted one is only a process group.
struct LiveJob {
    view: BackgroundJobView,
    process_start: Option<String>,
    /// Set by `stop` (or the output limit) before the group is signalled.
    stop_requested: Option<JobEndReason>,
    /// Someone is waiting on this job (`settle`) and reports its end themselves.
    watched: bool,
    /// It ended by itself while someone waited on it, and nobody has been told yet.
    unreported: bool,
    /// What a command left running.
    adopted: bool,
    /// An adopted job whose later output Aiden reads.
    has_output: bool,
}

impl LiveJob {
    fn running(&self) -> bool {
        self.view.state == JobState::Running
    }

    fn as_adopted(&self) -> AdoptedJob {
        AdoptedJob {
            id: self.view.id.clone(),
            chat_id: self.view.chat_id.clone(),
            workspace_id: self.view.workspace_id.clone(),
            command: self.view.command.clone(),
            description: self.view.description.clone(),
            group: self.view.pid as i32,
            started_at: self.view.started_at,
            has_output: self.has_output,
        }
    }
}

/// `oneLine(description)`, when anything is left of it.
fn label(description: Option<&str>) -> Option<String> {
    description.map(|value| one_line(value, MAX_JOB_DESCRIPTION_CHARS)).filter(|value| !value.is_empty())
}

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
    /// All of the child's environment: this process's own may hold keys.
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
        let inner = &self.inner;
        let refuse = |message: &str| BackgroundJobLimitError { message: message.to_owned() };
        const CLOSING: &str = "Aiden is closing; background jobs cannot start now.";
        {
            let state = inner.lock();
            if state.closed {
                return Err(refuse(CLOSING));
            }
            let command = input.command.trim();
            if command.is_empty() {
                return Err(refuse(r#"Give the command to run with action "start"."#));
            }
            if command.chars().count() > MAX_JOB_COMMAND_CHARS {
                return Err(refuse("The command is too long."));
            }
            inner.assert_room_for(&state, input.chat_id)?;
        }
        let id = self.new_job_id();
        let log_path = inner.log_path(&id);
        let file =
            open_owner_only_log(&log_path).ok_or_else(|| refuse("Aiden could not open the background job's log."))?;
        let mut command_builder = std::process::Command::new("/bin/sh");
        command_builder
            .args(["-c", input.command])
            .current_dir(input.cwd)
            .env_clear()
            .envs(input.env.iter().map(|(name, value)| (name, value)))
            .env(BACKGROUND_JOB_MARKER, &id)
            .stdin(std::process::Stdio::null())
            .stdout(file.try_clone().map_err(|error| refuse(&error.to_string()))?)
            .stderr(file);
        {
            use std::os::unix::process::CommandExt as _;
            command_builder.process_group(0);
        }
        let mut child =
            aiden_core::spawn_lock::spawn(&mut command_builder).map_err(|error| refuse(&error.to_string()))?;
        let group = child.id();
        let view = BackgroundJobView {
            id: id.clone(),
            chat_id: input.chat_id.to_owned(),
            workspace_id: input.workspace_id.to_owned(),
            state: JobState::Running,
            command: one_line(input.command, MAX_JOB_COMMAND_CHARS),
            description: label(input.description),
            started_at: inner.clock.now_ms(),
            ended_at: None,
            exit_code: None,
            signal: None,
            stop_when_chat_settles: input.stop_when_chat_settles,
            end_reason: None,
            origin: None,
            ports: Vec::new(),
            pid: group,
        };
        let process_start = (inner.lookups.start_time)(group);
        {
            let mut state = inner.lock();
            if state.closed {
                // Quitting already looked at the running jobs: this one must not outlive it.
                drop(state);
                signal_group(group, true);
                child.wait().ok();
                return Err(refuse(CLOSING));
            }
            // The starter is waiting on it until its first `settle` returns (TS starts and settles
            // in one tick), so a job that ends at once is reported there and never announced.
            state.jobs.push(LiveJob {
                view: view.clone(),
                process_start,
                stop_requested: None,
                watched: true,
                unreported: false,
                adopted: false,
                has_output: true,
            });
        }
        inner.write_record().ok();
        let watcher = JobWatcher { inner: Arc::clone(inner), id: id.clone(), group, log_path };
        let spawned = std::thread::Builder::new().name(format!("aiden-job-{id}")).spawn(move || watcher.run(child));
        if spawned.is_err() {
            // Without a watcher nobody would reap it: end it now rather than leave an orphan.
            signal_group(group, true);
        }
        inner.notify_change(input.chat_id);
        Ok(view)
    }

    /// `get`: one of this chat's jobs.
    pub fn get(&self, chat_id: &str, job_id: &str) -> Option<BackgroundJobView> {
        self.inner.view(chat_id, job_id).ok()
    }

    /// `settle`: wait up to `wait` for a job to end.
    /// A job that ends while someone waits is reported to that waiter, not through `on_ended`.
    pub fn settle(&self, chat_id: &str, job_id: &str, wait: Duration) -> Result<BackgroundJobView, String> {
        self.set_watched(job_id, true);
        let mut view = self.inner.view(chat_id, job_id);
        for _ in 0..ticks(wait, JOB_WAIT_TICK) {
            match &view {
                Ok(current) if current.state == JobState::Running => {}
                _ => break,
            }
            pause(JOB_WAIT_TICK);
            view = self.inner.view(chat_id, job_id);
        }
        // Looked at and let go in one step: a job that ends in between is either in this answer or
        // announced, never neither.
        let result = {
            let mut state = self.inner.lock();
            if let Some(job) = state.jobs.iter_mut().find(|job| job.view.id == job_id && job.view.chat_id == chat_id) {
                job.watched = false;
                job.unreported = false;
                Ok(job.view.clone())
            } else {
                view
            }
        };
        if result.as_ref().is_ok_and(|job| job.state != JobState::Running) {
            // A watcher updates in-memory state before `after_end()` saves `running.json`: flush
            // here (after dropping `state`, preserving `LEDGER -> state` lock order) so callers
            // that settled a finished job always observe it removed from the crash-recovery ledger.
            self.inner.write_record().ok();
        }
        result
    }

    /// Whether someone waits on this job and reports its end themselves. A caller that starts a
    /// job without ever settling it says so here, so the job's own end is announced, at once when it
    /// has already ended.
    pub fn set_watched(&self, job_id: &str, watched: bool) {
        let ended = {
            let mut state = self.inner.lock();
            let Some(job) = state.jobs.iter_mut().find(|job| job.view.id == job_id) else { return };
            job.watched = watched;
            (!watched && std::mem::take(&mut job.unreported)).then(|| job.view.clone())
        };
        if let (Some(view), Some(on_ended)) = (ended, &self.inner.on_ended) {
            let (tail, _) = read_log_tail(&self.log_path(job_id), (JOB_TAIL_CHARS as u64) * 4);
            on_ended(&view, &tail);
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
        let view = self.inner.view(chat_id, job_id)?;
        let limit = max_chars.clamp(1, JOB_TAIL_CHARS);
        let (mut text, cut) = read_log_tail(&self.log_path(job_id), (limit as u64) * 4);
        if view.origin.is_some() && !cut {
            let note = match self.inner.lock().jobs.iter().find(|job| job.view.id == job_id) {
                Some(job) if job.has_output => ADOPTED_JOB_OUTPUT_NOTE,
                _ => ADOPTED_JOB_NOTE,
            };
            text.insert_str(0, note);
        }
        let total = text.chars().count();
        let output: String = text.chars().skip(total.saturating_sub(limit)).collect();
        Ok((view, output, cut || total > limit))
    }

    /// `list`: this chat's jobs, newest first.
    pub fn list(&self, chat_id: &str) -> Vec<BackgroundJobView> {
        let mut jobs = self.list_all();
        jobs.retain(|job| job.chat_id == chat_id);
        jobs
    }

    /// `listAll`: every chat's jobs (TS `backgroundJobs.listAll()`), newest first.
    pub fn list_all(&self) -> Vec<BackgroundJobView> {
        let mut jobs: Vec<BackgroundJobView> = self.inner.lock().jobs.iter().map(|job| job.view.clone()).collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.started_at));
        jobs
    }

    /// `runningCount`: jobs running in the chat, or everywhere.
    pub fn running_count(&self, chat_id: Option<&str>) -> usize {
        let state = self.inner.lock();
        state.jobs.iter().filter(|job| job.running() && chat_id.is_none_or(|chat| job.view.chat_id == chat)).count()
    }

    /// `hasSettleStoppable`: whether the chat has a running job that asked to stop once the chat settles.
    pub fn has_settle_stoppable(&self, chat_id: &str) -> bool {
        !self.inner.ids_where(|job| job.view.chat_id == chat_id && job.view.stop_when_chat_settles).is_empty()
    }

    /// The process group of every running job, adopted ones included. Connect running server… never
    /// lists what runs under these (`ownedPids`), and an attach never accepts one.
    pub fn running_groups(&self) -> Vec<u32> {
        self.inner.lock().jobs.iter().filter(|job| job.running()).map(|job| job.view.pid).collect()
    }

    /// Refreshes the listening TCP ports of all running jobs synchronously (`scanPorts`).
    pub fn refresh_ports(&self) {
        for id in self.inner.ids_where(|_| true) {
            self.inner.scan_ports(&id);
        }
    }

    /// `stop`: end the job and everything it started, politely first and forced after the grace
    /// period. A job that already ended comes back as it ended, and an adopted one whose end could
    /// not be confirmed comes back still running.
    pub fn stop(&self, chat_id: &str, job_id: &str, reason: JobEndReason) -> Result<BackgroundJobView, String> {
        self.inner.view(chat_id, job_id)?;
        self.inner.stop_jobs(&[job_id.to_owned()], reason);
        self.inner.view(chat_id, job_id)
    }

    /// `stopSettled`: stop this chat's running jobs that asked to stop once the chat goes quiet.
    /// Other jobs keep running. Returns the jobs that were stopped.
    pub fn stop_settled(&self, chat_id: &str) -> Vec<BackgroundJobView> {
        let ids = self.inner.ids_where(|job| job.view.chat_id == chat_id && job.view.stop_when_chat_settles);
        self.inner.stop_jobs(&ids, JobEndReason::ChatSettled);
        ids.iter().filter_map(|id| self.get(chat_id, id)).collect()
    }

    /// `stopChat`: stop the chat's jobs; with `forget`, drop them and their logs too. A stop that
    /// could not be confirmed keeps the job, so quitting and the next launch still stop what may
    /// be running.
    pub fn stop_chat(&self, chat_id: &str, reason: JobEndReason, forget: bool) {
        let ids = self.inner.ids_where(|job| job.view.chat_id == chat_id);
        self.inner.stop_jobs(&ids, reason);
        if !forget {
            return;
        }
        let forgotten: Vec<String> = {
            let mut state = self.inner.lock();
            let (gone, kept) =
                state.jobs.drain(..).partition::<Vec<_>, _>(|job| job.view.chat_id == chat_id && !job.running());
            state.jobs = kept;
            gone.into_iter().map(|job| job.view.id).collect()
        };
        self.inner.remove_logs(&forgotten);
        self.inner.notify_change(chat_id);
    }

    /// `stopWorkspace`: stop every job and check running in the workspace's folder. `Err` when one
    /// could not be confirmed stopped.
    pub fn stop_workspace(&self, workspace_id: &str, reason: JobEndReason) -> Result<(), String> {
        let ids = self.inner.ids_where(|job| job.view.workspace_id == workspace_id);
        self.inner.stop_jobs(&ids, reason);
        self.inner.release_checks(|check| check.workspace_id == workspace_id)?;
        if self.inner.lock().jobs.iter().any(|job| ids.contains(&job.view.id) && job.running()) {
            return Err("Could not confirm the workspace’s background jobs stopped. Try again.".to_owned());
        }
        Ok(())
    }

    /// `shutdown`: stop every job (Aiden quitting); no new jobs start afterwards. Every job is
    /// asked at once, so quitting waits one grace period, not one per job.
    pub fn shutdown(&self) {
        let ids = {
            let mut state = self.inner.lock();
            state.closed = true;
            state.jobs.iter().filter(|job| job.running()).map(|job| job.view.id.clone()).collect::<Vec<_>>()
        };
        self.inner.stop_jobs(&ids, JobEndReason::AppQuit);
    }

    /// `reapPreviousLaunch`: stop what a crash left running and clear its logs; returns how many
    /// jobs were stopped ([`reap_running_jobs`]).
    pub fn reap_previous_launch(&self) -> usize {
        self.reap_previous_launch_within(self.inner.stop_grace)
    }

    /// [`Self::reap_previous_launch`] with another grace period (the window waits for this).
    pub fn reap_previous_launch_within(&self, grace: Duration) -> usize {
        let inner = &self.inner;
        let known = inner.lock().recorded.clone();
        let reaped = reap_running_jobs(&inner.user_data, &inner.lookups, grace, |entry| !known.contains(&entry.id));
        {
            let mut state = inner.lock();
            state.recorded.extend(reaped.survivors.iter().map(|entry| entry.id.clone()));
            for entry in reaped.survivors {
                if entry.check.is_some() {
                    state.checks.push(entry);
                } else {
                    state.carried_over.push(entry);
                }
            }
        }
        let live: HashSet<String> = inner.lock().jobs.iter().map(|job| job.view.id.clone()).collect();
        for item in std::fs::read_dir(inner.user_data.join("logs")).into_iter().flatten().flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_prefix("background-job-").and_then(|rest| rest.strip_suffix(".log"))
                && is_background_job_id(id)
                && !live.contains(id)
            {
                std::fs::remove_file(item.path()).ok();
            }
        }
        reaped.stopped
    }

    /// `recordCheckGroup`: notes a check's process group before its command may run, so a crash or
    /// a removed workspace can account for it. The returned release forgets it once its processes
    /// have ended.
    pub fn record_check_group(
        &self,
        id: &str,
        group: i32,
        workspace_id: &str,
        chat_id: &str,
    ) -> Result<aiden_tools::bounded_shell::ReleaseGroup, String> {
        let inner = &self.inner;
        let group = group.max(0) as u32;
        let Some(process_start) = (inner.lookups.start_time)(group) else {
            return Err("Could not verify the check process. The command was not started.".to_owned());
        };
        self.confirm_chat_checks_stopped(chat_id)?;
        {
            let mut state = inner.lock();
            state.recorded.insert(id.to_owned());
            state.checks.push(RunningJobEntry {
                id: id.to_owned(),
                pid: group,
                process_start: Some(process_start),
                check: Some(RunningCheckMeta { chat_id: chat_id.to_owned(), workspace_id: workspace_id.to_owned() }),
                design: false,
            });
        }
        if inner.write_record().is_err() {
            inner.lock().checks.retain(|entry| entry.id != id);
            return Err("Could not save the check’s recovery record. The command was not started.".to_owned());
        }
        let (inner, id) = (Arc::clone(inner), id.to_owned());
        Ok(Box::new(move || inner.release_check(&id, group)))
    }

    /// `confirmChatChecksStopped`: `Err` while an earlier check of this chat may still run.
    pub fn confirm_chat_checks_stopped(&self, chat_id: &str) -> Result<(), String> {
        self.inner.release_checks(|check| check.chat_id == chat_id)
    }
}

impl Drop for BackgroundJobs {
    /// Jobs stop when Aiden quits: whatever this registry started does not outlive it.
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note(&self, message: &str, error: &str) {
        if let Some(log) = &self.log {
            log(message, error);
        }
    }

    fn log_path(&self, id: &str) -> PathBuf {
        self.user_data.join("logs").join(format!("background-job-{id}.log"))
    }

    fn remove_logs(&self, ids: &[String]) {
        for id in ids {
            std::fs::remove_file(self.log_path(id)).ok();
        }
    }

    fn notify_change(&self, chat_id: &str) {
        let listeners = self.on_change.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener(chat_id);
        }
    }

    fn view(&self, chat_id: &str, job_id: &str) -> Result<BackgroundJobView, String> {
        self.lock()
            .jobs
            .iter()
            .find(|job| job.view.id == job_id && job.view.chat_id == chat_id)
            .map(|job| job.view.clone())
            .ok_or_else(|| format!("There is no background job \"{job_id}\" in this chat."))
    }

    /// The running jobs `pick` accepts.
    fn ids_where(&self, pick: impl Fn(&LiveJob) -> bool) -> Vec<String> {
        self.lock().jobs.iter().filter(|job| job.running() && pick(job)).map(|job| job.view.id.clone()).collect()
    }

    fn is_running(&self, id: &str) -> bool {
        self.lock().jobs.iter().any(|job| job.view.id == id && job.running())
    }

    /// `assertRoomFor`: the chat's limit is said before Aiden's.
    fn assert_room_for(&self, state: &State, chat_id: &str) -> Result<(), BackgroundJobLimitError> {
        let running = || state.jobs.iter().filter(|job| job.running());
        let refuse = |who: &str, limit: usize| BackgroundJobLimitError {
            message: format!("{who} already has {limit} background jobs running. Stop one before starting another."),
        };
        if running().filter(|job| job.view.chat_id == chat_id).count() >= self.limits.running_per_chat {
            return Err(refuse("This chat", self.limits.running_per_chat));
        }
        if running().count() >= self.limits.running {
            return Err(refuse("Aiden", self.limits.running));
        }
        Ok(())
    }

    /// `writeRecord`: what still runs, for a launch after a crash.
    fn write_record(&self) -> std::io::Result<()> {
        let written = update_running_jobs(&self.user_data, |entries| {
            // Read inside the ledger's lock, so the newest state is always the last one written.
            let mut state = self.lock();
            let state = &mut *state;
            let running: Vec<RunningJobEntry> = state
                .jobs
                .iter()
                .filter(|job| job.running())
                .map(|job| RunningJobEntry {
                    id: job.view.id.clone(),
                    pid: job.view.pid,
                    process_start: job.process_start.clone(),
                    check: None,
                    design: false,
                })
                .collect();
            state.recorded.extend(running.iter().map(|entry| entry.id.clone()));
            let others: Vec<RunningJobEntry> =
                entries.drain(..).filter(|entry| !state.recorded.contains(&entry.id)).collect();
            entries.extend(state.carried_over.iter().cloned());
            entries.extend(state.checks.iter().cloned());
            entries.extend(running);
            entries.extend(others);
        });
        if let Err(error) = &written {
            self.note("The background job record could not be saved.", &error.to_string());
        }
        written
    }

    /// Asks every one of these jobs to end and waits until each has, or could not be confirmed.
    fn stop_jobs(&self, ids: &[String], reason: JobEndReason) {
        let (mut started, mut adopted) = (Vec::new(), Vec::new());
        for job in self.lock().jobs.iter_mut().filter(|job| job.running() && ids.contains(&job.view.id)) {
            job.stop_requested.get_or_insert(reason);
            if job.adopted { &mut adopted } else { &mut started }.push((job.view.id.clone(), job.view.pid));
        }
        if started.is_empty() && adopted.is_empty() {
            return;
        }
        std::thread::scope(|scope| {
            for (id, group) in &adopted {
                scope.spawn(move || self.stop_adopted(id, *group));
            }
            self.end_started(&started);
        });
        // A watcher records the end before it saves the ledger: who stopped a job finds it gone there.
        self.write_record().ok();
    }

    /// TERM the groups, wait for their watchers to record the end, KILL what is left.
    fn end_started(&self, jobs: &[(String, u32)]) {
        if jobs.is_empty() {
            return;
        }
        let ended = || !jobs.iter().any(|(id, _)| self.is_running(id));
        for (_, group) in jobs {
            signal_group(*group, false);
        }
        if wait_until(ended, self.stop_grace) {
            return;
        }
        for (id, group) in jobs {
            if self.is_running(id) {
                signal_group(*group, true);
            }
        }
        wait_until(ended, JOB_STOP_GRACE);
    }

    /// `stopAdopted`: polite, then forced, and only ever to processes carrying the job's marker.
    /// The job ends only once its group is gone or a look finds none of them left; otherwise it
    /// stays running and listed, and Stop can be tried again.
    fn stop_adopted(&self, id: &str, group: u32) {
        let left = if group_exists(group) {
            end_marked(&self.lookups, group, id, self.stop_grace).map(|ended| ended.remaining)
        } else {
            Ok(0)
        };
        if left == Ok(0) || !group_exists(group) {
            self.finish_adopted(id);
            return;
        }
        self.note(
            "An adopted background job could not be confirmed stopped; it stays listed.",
            left.err().as_deref().unwrap_or("its processes still run"),
        );
        // Not stopping any more: a later end of its own reads as one, and the output limit still applies.
        if let Some(job) = self.lock().jobs.iter_mut().find(|job| job.view.id == id && job.running()) {
            job.stop_requested = None;
        }
    }

    fn finish_adopted(&self, id: &str) {
        let (chat_id, forgotten) = {
            let mut state = self.lock();
            let Some(job) = state.jobs.iter_mut().find(|job| job.view.id == id && job.running()) else { return };
            job.view.state = if job.stop_requested.is_some() { JobState::Stopped } else { JobState::Exited };
            job.view.end_reason = job.stop_requested;
            job.view.ended_at = Some(self.clock.now_ms());
            job.view.ports.clear();
            let chat_id = job.view.chat_id.clone();
            let forgotten = forget_old_finished(&mut state.jobs, &chat_id, self.limits.finished);
            (chat_id, forgotten)
        };
        self.after_end(&chat_id, forgotten);
    }

    /// Saves the ledger, drops forgotten jobs' logs, and tells every chat whose list changed.
    fn after_end(&self, chat_id: &str, forgotten: Vec<LiveJob>) {
        self.write_record().ok();
        self.notify_change(chat_id);
        let mut others = HashSet::new();
        for job in forgotten {
            self.remove_logs(&[job.view.id]);
            if job.view.chat_id != chat_id && others.insert(job.view.chat_id.clone()) {
                self.notify_change(&job.view.chat_id);
            }
        }
    }

    /// Looks up the ports one running job listens on.
    fn scan_ports(&self, id: &str) {
        let Some(look_up) = &self.ports else { return };
        let Some(group) = self.lock().jobs.iter().find(|job| job.view.id == id).map(|job| job.view.pid) else {
            return;
        };
        let members = match (self.lookups.group_members)(group) {
            Ok(members) => members,
            Err(error) => return self.note("Background job ports could not be read.", &error),
        };
        let mut ports = look_up(&members);
        ports.retain(|port| !UNLISTED_PORTS.contains(port));
        ports.sort_unstable();
        ports.dedup();
        ports.truncate(MAX_BACKGROUND_JOB_PORTS);
        let changed = {
            let mut state = self.lock();
            match state.jobs.iter_mut().find(|job| job.view.id == id && job.running() && job.view.ports != ports) {
                Some(job) => {
                    job.view.ports = ports;
                    Some(job.view.chat_id.clone())
                }
                None => None,
            }
        };
        if let Some(chat_id) = changed {
            self.notify_change(&chat_id);
        }
    }

    /// `AdoptedJob`'s output goes on being read (into its log) so a full pipe never stalls it.
    fn drain(inner: &Arc<Self>, output: &LeftoverOutput, id: &str) {
        if output.is_draining() {
            return;
        }
        let (weak, output, job_id, path) = (Arc::downgrade(inner), output.clone(), id.to_owned(), inner.log_path(id));
        let limit = inner.max_log_bytes;
        let reader = std::thread::Builder::new().name(format!("aiden-job-{id}")).spawn(move || {
            use std::io::Write as _;
            let mut log = open_owner_only_log(&path);
            let mut bytes = 0_u64;
            // A process that left the group can hold the output open after the job ended.
            while let Some(chunk) = output.next_chunk() {
                let Some(inner) = weak.upgrade().filter(|inner| inner.is_running(&job_id)) else { break };
                let within = bytes <= limit;
                bytes += chunk.bytes.len() as u64;
                if bytes <= limit {
                    if let Some(file) = log.as_mut() {
                        file.write_all(&chunk.bytes).ok();
                    }
                } else if within {
                    if let Some(file) = log.as_mut() {
                        file.write_all(output_limit_note(limit).as_bytes()).ok();
                    }
                    let (inner, job_id) = (Arc::clone(&inner), job_id.clone());
                    std::thread::spawn(move || inner.stop_jobs(&[job_id], JobEndReason::OutputLimit));
                }
            }
        });
        if let Err(error) = reader {
            inner.note("A background job's output could not be read.", &error.to_string());
        }
    }

    /// The group can outlive the job: a helper started without the marker, or ended processes
    /// nobody has reaped yet. So every few polls, look for live marked processes too; a failed look
    /// proves nothing and changes nothing.
    fn watch_adopted(inner: &Arc<Self>, id: &str, group: u32) {
        let (weak, id, poll): (Weak<Self>, _, _) = (Arc::downgrade(inner), id.to_owned(), inner.adopted_poll);
        let watcher = std::thread::Builder::new().name(format!("aiden-job-{id}-end")).spawn(move || {
            for polls in 1_u64.. {
                pause(poll);
                let Some(inner) = weak.upgrade() else { return };
                let Some(stopping) = inner
                    .lock()
                    .jobs
                    .iter()
                    .find(|job| job.view.id == id && job.running())
                    .map(|job| job.stop_requested)
                else {
                    return;
                };
                if !group_exists(group) {
                    inner.finish_adopted(&id);
                    return;
                }
                if polls.is_multiple_of(ADOPTED_JOB_OWNER_CHECK_POLLS)
                    && stopping.is_none()
                    && marked_members(&inner.lookups, group, &id).is_ok_and(|left| left.is_empty())
                {
                    inner.finish_adopted(&id);
                    return;
                }
                if port_scan_due(poll.saturating_mul(u32::try_from(polls).unwrap_or(u32::MAX)), poll) {
                    inner.scan_ports(&id);
                }
            }
        });
        if let Err(error) = watcher {
            inner.note("An adopted background job could not be watched.", &error.to_string());
        }
    }

    /// Releases every check `pick` accepts, in order; the first that may still run is the answer.
    fn release_checks(&self, pick: impl Fn(&RunningCheckMeta) -> bool) -> Result<(), String> {
        let checks: Vec<(String, u32)> = self
            .lock()
            .checks
            .iter()
            .filter(|entry| entry.check.as_ref().is_some_and(&pick))
            .map(|entry| (entry.id.clone(), entry.pid))
            .collect();
        checks.iter().try_for_each(|(id, group)| self.release_check(id, *group))
    }

    /// `releaseCheckGroup`. SIGKILL is asynchronous and can be denied: the durable record and the
    /// workspace guard stay until the exit is observable.
    fn release_check(&self, id: &str, group: u32) -> Result<(), String> {
        wait_until(|| !group_exists(group), Duration::from_millis(250));
        if aiden_tools::bounded_shell::process_group_still_runs(group as i32) {
            return Err(
                "Could not confirm the workspace’s check stopped. Try again once its processes have ended.".to_owned()
            );
        }
        self.lock().checks.retain(|entry| entry.id != id);
        // Exit is confirmed. A failed ledger update is logged; the previous entry on disk is safe
        // for crash recovery to inspect again.
        self.write_record().ok();
        Ok(())
    }
}

/// `JOB_PORT_SCAN_MS` in a job's first minute (a dev server takes a moment to bind), then
/// `JOB_SETTLED_PORT_SCAN_MS`.
fn port_scan_due(age: Duration, tick: Duration) -> bool {
    let every = if age <= Duration::from_secs(60) { Duration::from_secs(3) } else { Duration::from_secs(30) };
    let first = Duration::from_millis(250);
    let crossed = |mark: Duration| age >= mark && age.saturating_sub(tick) < mark;
    crossed(first) || age.as_millis() / every.as_millis() > age.saturating_sub(tick).as_millis() / every.as_millis()
}

fn output_limit_note(max_log_bytes: u64) -> String {
    let megabytes = (max_log_bytes as f64 / (1024.0 * 1024.0)).round();
    format!("\n[Aiden stopped this job: its output passed {megabytes} MB.]\n")
}

/// Owns one started job's child: records its end once the shell has exited, ends what the group
/// left, and stops a job whose log passed the limit.
struct JobWatcher {
    inner: Arc<Inner>,
    id: String,
    group: u32,
    log_path: PathBuf,
}

impl JobWatcher {
    fn run(self, mut child: std::process::Child) {
        let mut limit_ticks: Option<u128> = None;
        let mut age = Duration::ZERO;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.finish(Some(status));
                    return;
                }
                Ok(None) => {}
                Err(_) => {
                    signal_group(self.group, true);
                    self.finish(child.wait().ok());
                    return;
                }
            }
            age += JOB_WATCH_TICK;
            if port_scan_due(age, JOB_WATCH_TICK) {
                self.inner.scan_ports(&self.id);
            }
            match limit_ticks.as_mut() {
                Some(count) => {
                    *count += 1;
                    if *count == ticks(self.inner.stop_grace, JOB_WATCH_TICK) {
                        signal_group(self.group, true);
                    }
                }
                None => {
                    if std::fs::metadata(&self.log_path).is_ok_and(|meta| meta.len() > self.inner.max_log_bytes)
                        && self.request_stop(JobEndReason::OutputLimit)
                    {
                        signal_group(self.group, false);
                        limit_ticks = Some(0);
                    }
                }
            }
            pause(JOB_WATCH_TICK);
        }
    }

    /// Mark the job as being stopped; false when someone already did.
    fn request_stop(&self, reason: JobEndReason) -> bool {
        match self.inner.lock().jobs.iter_mut().find(|job| job.view.id == self.id) {
            Some(job) if job.running() && job.stop_requested.is_none() => {
                job.stop_requested = Some(reason);
                true
            }
            _ => false,
        }
    }

    fn finish(&self, status: Option<std::process::ExitStatus>) {
        let inner = &self.inner;
        // `endLeftovers`: what the shell started in the background ends with it, politely first.
        if group_exists(self.group) {
            signal_group(self.group, false);
            if !wait_until(|| !group_exists(self.group), inner.stop_grace) {
                signal_group(self.group, true);
                wait_until(|| !group_exists(self.group), Duration::from_millis(1_000));
            }
        }
        let over_limit = inner
            .lock()
            .jobs
            .iter()
            .any(|job| job.view.id == self.id && job.stop_requested == Some(JobEndReason::OutputLimit));
        if over_limit && let Some(mut log) = open_owner_only_log(&self.log_path) {
            // Written once nothing in the group can write any more, so it is the log's last line.
            use std::io::Write as _;
            log.write_all(output_limit_note(inner.max_log_bytes).as_bytes()).ok();
        }
        let (tail, _) = read_log_tail(&self.log_path, (JOB_TAIL_CHARS as u64) * 4);
        let (view, announce, forgotten) = {
            let mut state = inner.lock();
            let Some(job) = state.jobs.iter_mut().find(|job| job.view.id == self.id) else { return };
            job.view.ended_at = Some(inner.clock.now_ms());
            job.view.exit_code = status.and_then(|status| status.code());
            job.view.signal = status.and_then(|status| {
                use std::os::unix::process::ExitStatusExt as _;
                status.signal()
            });
            job.view.ports.clear();
            job.view.end_reason = job.stop_requested;
            job.view.state = match job.stop_requested {
                Some(_) => JobState::Stopped,
                None if job.view.exit_code == Some(0) => JobState::Exited,
                None => JobState::Failed,
            };
            let own_end = matches!(job.stop_requested, None | Some(JobEndReason::OutputLimit));
            let announce = own_end && !job.watched;
            job.unreported = own_end && job.watched;
            let view = job.view.clone();
            let forgotten = forget_old_finished(&mut state.jobs, &view.chat_id, inner.limits.finished);
            (view, announce, forgotten)
        };
        inner.after_end(&view.chat_id, forgotten);
        if announce && let Some(on_ended) = &inner.on_ended {
            on_ended(&view, &tail);
        }
    }
}

/// `forgetOldFinished`: a chat keeps its [`MAX_FINISHED_JOBS_PER_CHAT`] newest finished jobs, and
/// past `max_finished` in all the chat with the most gives up its oldest; ties go to the older job.
fn forget_old_finished(jobs: &mut Vec<LiveJob>, chat_id: &str, max_finished: usize) -> Vec<LiveJob> {
    let mut finished: Vec<(i64, String, String)> = jobs
        .iter()
        .filter(|job| !job.running())
        .map(|job| (job.view.ended_at.unwrap_or_default(), job.view.id.clone(), job.view.chat_id.clone()))
        .collect();
    finished.sort_by_key(|(ended_at, ..)| *ended_at);
    let mut forget = HashSet::new();
    let in_chat = finished.iter().filter(|(.., chat)| chat == chat_id).count();
    let mut extra = in_chat.saturating_sub(MAX_FINISHED_JOBS_PER_CHAT);
    finished.retain(|(_, id, chat)| {
        let drop = extra > 0 && chat == chat_id;
        if drop {
            extra -= 1;
            forget.insert(id.clone());
        }
        !drop
    });
    while finished.len() > max_finished {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (.., chat) in &finished {
            *counts.entry(chat).or_default() += 1;
        }
        let most = counts.values().copied().max().unwrap_or_default();
        let Some(oldest) = finished.iter().position(|(.., chat)| counts.get(chat.as_str()) == Some(&most)) else {
            break;
        };
        forget.insert(finished.remove(oldest).1);
    }
    let (gone, kept) = jobs.drain(..).partition(|job| forget.contains(&job.view.id));
    *jobs = kept;
    gone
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
        "Read its output with background_job action \"read\"."
    } else {
        "Its output went elsewhere, so Aiden does not capture it."
    };
    format!(
        "[Aiden: this command left processes running. They are now background job {}: the person sees it beside the chat with a Stop button, and it stops when the chat is deleted or Aiden quits. {output} Next time, start servers and watchers with the background_job tool.]",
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
            jobs.get(&self.chat_id, &self.id).map_or(self.pid, |job| job.pid)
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
    fn repeated_fast_self_exiting_jobs_leave_the_ledger_empty_before_settle_returns() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = registry(dir.path());
        for i in 0..10 {
            let code = if i % 2 == 0 { 0 } else { 3 };
            let job = start(&jobs, dir.path(), &format!("exit {code}"));
            let settled = jobs.settle("chat-1", &job.id, Duration::from_secs(5)).unwrap();
            assert_eq!(settled.state, if code == 0 { JobState::Exited } else { JobState::Failed });
            assert!(
                crate::follow_through::load_running_jobs(dir.path()).is_empty(),
                "ledger still held {} after settle returned on iteration {i}",
                job.id
            );
        }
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
        let job = start(&jobs, dir.path(), "while [ -d \"$PWD\" ]; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done");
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
        // The end is visible just before its watcher saves the ledger.
        for _ in 0..250 {
            if crate::follow_through::load_running_jobs(dir.path()).is_empty() {
                break;
            }
            pause(Duration::from_millis(20));
        }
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
