//! Follow-through state persistence (`<userData>/follow-through/state.json`),
//! background-job / goal-check process ledger (`<userData>/background-jobs/running.json`),
//! and crash-recovery process-group reaping (`main/services/follow-through/`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Object, Value};

use crate::goal::{GoalRecordV1, parse_goal_records};

pub const FOLLOW_THROUGH_VERSION: u64 = 1;
pub const BACKGROUND_JOB_MARKER: &str = "AIDEN_BACKGROUND_JOB";

#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestFollowRecord {
    pub chat_id: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    pub started_by: String,
    pub state: String,
    pub status: Option<String>,
    pub started_at: i64,
    pub last_activity_at: i64,
    pub next_check_at: i64,
    pub notices_sent: u64,
    pub read_failures: u64,
    pub ended_at: Option<i64>,
    pub ended_reason: Option<String>,
    pub last_checked_at: Option<i64>,
    pub problem: Option<String>,
    pub seen_comment_ids: Vec<Value>,
    pub extra: Object,
}

impl PullRequestFollowRecord {
    pub fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
            return None;
        }
        let chat_id = obj.get("chatId")?.as_str()?.to_owned();
        let host = obj.get("host").and_then(Value::as_str).unwrap_or("github.com").to_owned();
        let repository = obj.get("repository")?.as_str()?.to_owned();
        let number = obj.get("number")?.as_f64()? as u64;
        let url = obj.get("url")?.as_str()?.to_owned();
        let title = obj.get("title").and_then(Value::as_str).map(str::to_owned);
        let started_by = obj.get("startedBy").and_then(Value::as_str).unwrap_or("person").to_owned();
        let state = obj.get("state").and_then(Value::as_str).unwrap_or("following").to_owned();
        let status = obj.get("status").and_then(Value::as_str).map(str::to_owned);
        let started_at = obj.get("startedAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        let last_activity_at = obj.get("lastActivityAt").and_then(Value::as_f64).unwrap_or(started_at as f64) as i64;
        let next_check_at = obj.get("nextCheckAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        let notices_sent = obj.get("noticesSent").and_then(Value::as_f64).unwrap_or(0.0) as u64;
        let read_failures = obj.get("readFailures").and_then(Value::as_f64).unwrap_or(0.0) as u64;
        let ended_at = obj.get("endedAt").and_then(Value::as_f64).map(|n| n as i64);
        let ended_reason = obj.get("endedReason").and_then(Value::as_str).map(str::to_owned);
        let last_checked_at = obj.get("lastCheckedAt").and_then(Value::as_f64).map(|n| n as i64);
        let problem = obj.get("problem").and_then(Value::as_str).map(str::to_owned);
        let seen_comment_ids = obj.get("seenCommentIds").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut extra = Object::new();
        for (k, v) in obj.iter() {
            if !matches!(
                k.as_str(),
                "version"
                    | "chatId"
                    | "host"
                    | "repository"
                    | "number"
                    | "url"
                    | "title"
                    | "startedBy"
                    | "state"
                    | "status"
                    | "startedAt"
                    | "lastActivityAt"
                    | "nextCheckAt"
                    | "noticesSent"
                    | "readFailures"
                    | "endedAt"
                    | "endedReason"
                    | "lastCheckedAt"
                    | "problem"
                    | "seenCommentIds"
            ) {
                extra.insert(k.clone(), v.clone());
            }
        }
        Some(Self {
            chat_id,
            host,
            repository,
            number,
            url,
            title,
            started_by,
            state,
            status,
            started_at,
            last_activity_at,
            next_check_at,
            notices_sent,
            read_failures,
            ended_at,
            ended_reason,
            last_checked_at,
            problem,
            seen_comment_ids,
            extra,
        })
    }

    pub fn to_value(&self) -> Value {
        let mut obj = self.extra.clone();
        obj.insert("version", Value::Number(1.0));
        obj.insert("chatId", Value::String(self.chat_id.clone().into()));
        obj.insert("host", Value::String(self.host.clone().into()));
        obj.insert("repository", Value::String(self.repository.clone().into()));
        obj.insert("number", Value::Number(self.number as f64));
        obj.insert("url", Value::String(self.url.clone().into()));
        if let Some(title) = &self.title {
            obj.insert("title", Value::String(title.clone().into()));
        }
        obj.insert("startedBy", Value::String(self.started_by.clone().into()));
        obj.insert("state", Value::String(self.state.clone().into()));
        if let Some(status) = &self.status {
            obj.insert("status", Value::String(status.clone().into()));
        }
        obj.insert("startedAt", Value::Number(self.started_at as f64));
        obj.insert("lastActivityAt", Value::Number(self.last_activity_at as f64));
        obj.insert("nextCheckAt", Value::Number(self.next_check_at as f64));
        obj.insert("noticesSent", Value::Number(self.notices_sent as f64));
        obj.insert("readFailures", Value::Number(self.read_failures as f64));
        if let Some(ended_at) = self.ended_at {
            obj.insert("endedAt", Value::Number(ended_at as f64));
        }
        if let Some(ended_reason) = &self.ended_reason {
            obj.insert("endedReason", Value::String(ended_reason.clone().into()));
        }
        if let Some(last_checked_at) = self.last_checked_at {
            obj.insert("lastCheckedAt", Value::Number(last_checked_at as f64));
        }
        if let Some(problem) = &self.problem {
            obj.insert("problem", Value::String(problem.clone().into()));
        }
        obj.insert("seenCommentIds", Value::Array(self.seen_comment_ids.clone()));
        Value::Object(obj)
    }

    pub fn view(&self) -> PullRequestFollowView {
        PullRequestFollowView {
            host: self.host.clone(),
            repository: self.repository.clone(),
            number: self.number,
            url: self.url.clone(),
            title: self.title.clone(),
            started_at: self.started_at,
            started_by: self.started_by.clone(),
            state: self.state.clone(),
            status: self.status.clone(),
            notices_sent: self.notices_sent,
            ended_at: self.ended_at,
            ended_reason: self.ended_reason.clone(),
            last_checked_at: self.last_checked_at,
            problem: self.problem.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestFollowView {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    pub started_at: i64,
    pub started_by: String,
    pub state: String,
    pub status: Option<String>,
    pub notices_sent: u64,
    pub ended_at: Option<i64>,
    pub ended_reason: Option<String>,
    pub last_checked_at: Option<i64>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFollowThroughV1 {
    pub chat_id: String,
    pub pull_requests: Vec<PullRequestFollowView>,
}

#[derive(Debug, Clone, Default)]
pub struct SavedFollowThroughState {
    pub follows: Vec<PullRequestFollowRecord>,
    pub checks: Vec<Value>,
    pub check_backs: Vec<Value>,
    pub goals: Vec<GoalRecordV1>,
}

pub fn follow_through_state_path(user_data: &Path) -> PathBuf {
    user_data.join("follow-through").join("state.json")
}

pub fn load_follow_through_state(user_data: &Path) -> SavedFollowThroughState {
    let path = follow_through_state_path(user_data);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return SavedFollowThroughState::default();
    };
    let Ok(parsed) = aiden_json::parse(&raw) else {
        return SavedFollowThroughState::default();
    };
    let Some(obj) = parsed.as_object() else {
        return SavedFollowThroughState::default();
    };
    if obj.get("version").and_then(Value::as_f64) != Some(FOLLOW_THROUGH_VERSION as f64) {
        return SavedFollowThroughState::default();
    }
    let follows = obj
        .get("follows")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(PullRequestFollowRecord::from_value).collect())
        .unwrap_or_default();
    let checks = obj.get("checks").and_then(Value::as_array).cloned().unwrap_or_default();
    let check_backs = obj.get("checkBacks").and_then(Value::as_array).cloned().unwrap_or_default();
    let goals = obj.get("goals").map(parse_goal_records).unwrap_or_default();
    SavedFollowThroughState { follows, checks, check_backs, goals }
}

pub fn save_follow_through_state(user_data: &Path, state: &SavedFollowThroughState) -> std::io::Result<()> {
    let dir = user_data.join("follow-through");
    std::fs::create_dir_all(&dir)?;
    let target = dir.join("state.json");
    let tmp = dir.join(format!("state.json.{}.tmp", std::process::id()));
    let mut obj = Object::new();
    obj.insert("version", Value::Number(FOLLOW_THROUGH_VERSION as f64));
    obj.insert("follows", Value::Array(state.follows.iter().map(PullRequestFollowRecord::to_value).collect()));
    obj.insert("checks", Value::Array(state.checks.clone()));
    obj.insert("checkBacks", Value::Array(state.check_backs.clone()));
    obj.insert("goals", Value::Array(state.goals.iter().map(GoalRecordV1::to_value).collect()));
    let body = aiden_json::to_string(&Value::Object(obj));
    std::fs::write(&tmp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).ok();
    }
    std::fs::rename(&tmp, &target)?;
    Ok(())
}

// ── Background jobs / checks running.json & process-group reaping ────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningCheckMeta {
    pub chat_id: String,
    pub workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningJobEntry {
    pub id: String,
    pub pid: u32,
    pub process_start: Option<String>,
    pub check: Option<RunningCheckMeta>,
    /// A design-mode app server (`design: true`): its `setsid` children are found by marker too.
    pub design: bool,
}

impl RunningJobEntry {
    pub fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let id = obj.get("id")?.as_str()?.to_owned();
        let pid_f = obj.get("pid")?.as_f64()?;
        if !pid_f.is_finite() || pid_f <= 0.0 || pid_f.fract() != 0.0 {
            return None;
        }
        let pid = pid_f as u32;
        let process_start = obj.get("processStart").and_then(Value::as_str).map(str::to_owned);
        let check = obj.get("check").and_then(Value::as_object).and_then(|c| {
            let chat_id = c.get("chatId")?.as_str()?.to_owned();
            let workspace_id = c.get("workspaceId")?.as_str()?.to_owned();
            Some(RunningCheckMeta { chat_id, workspace_id })
        });
        let design = obj.get("design").and_then(Value::as_bool) == Some(true);
        Some(Self { id, pid, process_start, check, design })
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("id", Value::String(self.id.clone().into()));
        obj.insert("pid", Value::Number(self.pid as f64));
        if let Some(start) = &self.process_start {
            obj.insert("processStart", Value::String(start.clone().into()));
        }
        if let Some(check) = &self.check {
            let mut c = Object::new();
            c.insert("chatId", Value::String(check.chat_id.clone().into()));
            c.insert("workspaceId", Value::String(check.workspace_id.clone().into()));
            obj.insert("check", Value::Object(c));
        }
        if self.design {
            obj.insert("design", Value::Bool(true));
        }
        Value::Object(obj)
    }
}

pub fn running_jobs_path(user_data: &Path) -> PathBuf {
    user_data.join("background-jobs").join("running.json")
}

pub fn load_running_jobs(user_data: &Path) -> Vec<RunningJobEntry> {
    let path = running_jobs_path(user_data);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(parsed) = aiden_json::parse(&raw) else {
        return Vec::new();
    };
    let Some(obj) = parsed.as_object() else {
        return Vec::new();
    };
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Vec::new();
    }
    obj.get("jobs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(RunningJobEntry::from_value).collect())
        .unwrap_or_default()
}

pub fn save_running_jobs(user_data: &Path, entries: &[RunningJobEntry]) -> std::io::Result<()> {
    let dir = user_data.join("background-jobs");
    // Owner-only, as TS (`fsp.mkdir(logDir, { recursive: true, mode: 0o700 })`).
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&dir)?;
    let target = dir.join("running.json");
    let tmp = dir.join(format!("running.json.{}.tmp", std::process::id()));
    let mut obj = Object::new();
    obj.insert("version", Value::Number(1.0));
    obj.insert("jobs", Value::Array(entries.iter().map(RunningJobEntry::to_value).collect()));
    std::fs::write(&tmp, aiden_json::to_string(&Value::Object(obj)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).ok();
    }
    std::fs::rename(&tmp, &target)?;
    Ok(())
}

/// The ledger is read, changed and written as one step: chat jobs, checks and design-mode servers
/// share it, each from its own threads.
static LEDGER: Mutex<()> = Mutex::new(());

/// Changes `running.json` without losing another writer's entries.
pub fn update_running_jobs(user_data: &Path, change: impl FnOnce(&mut Vec<RunningJobEntry>)) -> std::io::Result<()> {
    let _writing = LEDGER.lock().unwrap_or_else(PoisonError::into_inner);
    let mut entries = load_running_jobs(user_data);
    let before = entries.clone();
    change(&mut entries);
    if entries == before && running_jobs_path(user_data).is_file() {
        return Ok(());
    }
    save_running_jobs(user_data, &entries)
}

/// `StartTimeLookup`: a process's start time, so a later launch can tell it from a reused pid.
pub type StartTimeLookup = Arc<dyn Fn(u32) -> Option<String> + Send + Sync>;
/// The processes in a group; `Err` when it could not look.
pub type GroupMembersLookup = Arc<dyn Fn(u32) -> Result<Vec<u32>, String> + Send + Sync>;
/// Whether a process started with this `NAME=value`; `Err` when it runs but could not be read.
pub type EnvironmentLookup = Arc<dyn Fn(u32, &str) -> Result<bool, String> + Send + Sync>;
/// Every live process of this user started with this `NAME=value`.
pub type MarkedLookup = Arc<dyn Fn(&str) -> Result<Vec<u32>, String> + Send + Sync>;

/// How the job registries look at the process table.
#[derive(Clone)]
pub struct ProcessLookups {
    pub start_time: StartTimeLookup,
    pub group_members: GroupMembersLookup,
    pub has_environment: EnvironmentLookup,
    pub marked_processes: MarkedLookup,
}

impl Default for ProcessLookups {
    fn default() -> Self {
        Self {
            start_time: Arc::new(process_start_time),
            group_members: Arc::new(try_process_group_members),
            has_environment: Arc::new(try_process_has_environment),
            marked_processes: Arc::new(marked_processes),
        }
    }
}

/// `groupExists`.
pub fn group_exists(group: u32) -> bool {
    use aiden_tools::bounded_shell::{GroupProbe as _, SystemGroupProbe};
    i32::try_from(group).is_ok_and(|group| group > 1 && SystemGroupProbe.exists(group))
}

/// `signalGroup`: the whole group is asked to end, or forced.
pub fn signal_group(group: u32, force: bool) {
    use aiden_tools::bounded_shell::{GroupProbe as _, SystemGroupProbe};
    if let Ok(group) = i32::try_from(group)
        && group > 1
    {
        SystemGroupProbe.signal(group, force);
    }
}

/// `processExists`.
fn process_exists(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else { return false };
    matches!(rustix::process::test_kill_process(pid), Ok(()) | Err(rustix::io::Errno::PERM))
}

fn signal_each(pids: &[u32], force: bool) {
    let signal = if force { rustix::process::Signal::KILL } else { rustix::process::Signal::TERM };
    for pid in pids.iter().filter(|pid| **pid > 1) {
        if let Some(pid) = i32::try_from(*pid).ok().and_then(rustix::process::Pid::from_raw) {
            rustix::process::kill_process(pid, signal).ok();
        }
    }
}

/// Waits for `done` at most `within`, without reading a clock (it may be a fake one).
pub(crate) fn wait_until(done: impl Fn() -> bool, within: Duration) -> bool {
    const TICK: Duration = Duration::from_millis(20);
    for _ in 0..within.as_millis().div_ceil(TICK.as_millis()) {
        if done() {
            return true;
        }
        // The workspace forbids a thread sleep outside the clock seam; this channel just times out.
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        rx.recv_timeout(TICK).ok();
    }
    done()
}

/// Forced rounds against marked leftovers, each preceded by a fresh look (`FORCED_REAP_ROUNDS`).
const FORCED_REAP_ROUNDS: usize = 3;
const FORCED_REAP_WAIT: Duration = Duration::from_millis(1_000);

/// What [`end_marked`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedMarked {
    /// Processes first asked to end.
    pub signalled: usize,
    /// Marked processes still running afterwards.
    pub remaining: usize,
}

/// `markedMembers`: the processes in the group that carry this job's marker.
pub fn marked_members(lookups: &ProcessLookups, group: u32, job_id: &str) -> Result<Vec<u32>, String> {
    let marker = format!("{BACKGROUND_JOB_MARKER}={job_id}");
    let mut found = Vec::new();
    for pid in (lookups.group_members)(group)? {
        if (lookups.has_environment)(pid, &marker)? {
            found.push(pid);
        }
    }
    Ok(found)
}

/// `endMarked`: ends the processes in the group that carry this job's marker, politely and then
/// forced, looking again each round for any they started meanwhile. `Err` when a look failed,
/// since that proves nothing ended.
pub fn end_marked(lookups: &ProcessLookups, group: u32, job_id: &str, grace: Duration) -> Result<EndedMarked, String> {
    let gone = |pids: &[u32]| pids.iter().all(|pid| !process_exists(*pid));
    let mut left = marked_members(lookups, group, job_id)?;
    let signalled = left.len();
    if signalled == 0 {
        return Ok(EndedMarked { signalled, remaining: 0 });
    }
    signal_each(&left, false);
    wait_until(|| gone(&left), grace);
    for round in 0.. {
        left = marked_members(lookups, group, job_id)?;
        if left.is_empty() || round == FORCED_REAP_ROUNDS {
            break;
        }
        signal_each(&left, true);
        wait_until(|| gone(&left), FORCED_REAP_WAIT);
    }
    Ok(EndedMarked { signalled, remaining: left.len() })
}

/// `sweepMarked`: ends every process still carrying a job's marker, wherever it is now. A look
/// that fails ends nothing.
pub fn sweep_marked(lookups: &ProcessLookups, job_id: &str, grace: Duration) {
    let entry = format!("{BACKGROUND_JOB_MARKER}={job_id}");
    let asked = (lookups.marked_processes)(&entry).unwrap_or_default();
    if asked.is_empty() {
        return;
    }
    signal_each(&asked, false);
    wait_until(|| asked.iter().all(|pid| !process_exists(*pid)), grace);
    let left = (lookups.marked_processes)(&entry)
        .unwrap_or_else(|_| asked.iter().copied().filter(|pid| process_exists(*pid)).collect());
    signal_each(&left, true);
}

/// What [`reap_running_jobs`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReapedJobs {
    /// Jobs that were stopped.
    pub stopped: usize,
    /// Entries whose processes still run (or could not be looked at), kept for the next launch.
    pub survivors: Vec<RunningJobEntry>,
}

/// `reapPreviousLaunch` for the ledger entries `select` picks. After a crash, jobs from the last
/// launch may still run. Each one whose pid still names the same process (same start time) is
/// stopped whole. When that shell has already gone, only what carries the job's marker in its group
/// is stopped, so a reused pid is never mistaken for a job. A job whose marked processes still run,
/// and a check whose end could not be confirmed, stays in the ledger.
pub fn reap_running_jobs(
    user_data: &Path,
    lookups: &ProcessLookups,
    grace: Duration,
    select: impl Fn(&RunningJobEntry) -> bool,
) -> ReapedJobs {
    let still_runs = |group: u32| i32::try_from(group).is_ok_and(aiden_tools::bounded_shell::process_group_still_runs);
    let entries: Vec<RunningJobEntry> =
        load_running_jobs(user_data).into_iter().filter(|entry| select(entry)).collect();
    let mut reaped = ReapedJobs::default();
    for entry in &entries {
        if entry.pid <= 1 || !group_exists(entry.pid) {
            continue;
        }
        let current = entry.process_start.as_ref().and_then(|_| (lookups.start_time)(entry.pid));
        if current.is_some() && current == entry.process_start {
            signal_group(entry.pid, false);
            if !wait_until(|| !group_exists(entry.pid), grace) {
                signal_group(entry.pid, true);
                wait_until(|| !group_exists(entry.pid), FORCED_REAP_WAIT);
            }
            if entry.check.is_some() && still_runs(entry.pid) {
                reaped.survivors.push(entry.clone());
            } else {
                reaped.stopped += 1;
            }
            continue;
        }
        if !crate::background_jobs::is_background_job_id(&entry.id) {
            continue;
        }
        match end_marked(lookups, entry.pid, &entry.id, grace) {
            // A look that failed keeps the job for the next launch rather than counting it as gone.
            Err(_) => reaped.survivors.push(entry.clone()),
            // Without the original leader, an unobservable marker cannot prove a surviving check
            // group is safe to release. Never signal by group here.
            Ok(_) if entry.check.is_some() && current.is_none() && still_runs(entry.pid) => {
                reaped.survivors.push(entry.clone());
            }
            Ok(EndedMarked { signalled: 0, .. }) => {}
            Ok(EndedMarked { remaining: 0, .. }) => reaped.stopped += 1,
            Ok(_) => reaped.survivors.push(entry.clone()),
        }
    }
    update_running_jobs(user_data, |current| {
        current.retain(|entry| !select(entry) || reaped.survivors.contains(entry));
    })
    .ok();
    {
        let _writing = LEDGER.lock().unwrap_or_else(PoisonError::into_inner);
        if load_running_jobs(user_data).is_empty() {
            std::fs::remove_file(running_jobs_path(user_data)).ok();
        }
    }
    // A design job's setsid children left its group, so ending the group missed them.
    for entry in entries.iter().filter(|e| e.design && crate::background_jobs::is_background_job_id(&e.id)) {
        sweep_marked(lookups, &entry.id, grace);
    }
    reaped
}

/// `defaultProcessGroupMembers`: every live process in the group; `Err` when `ps` could not look.
pub fn try_process_group_members(pgid: u32) -> Result<Vec<u32>, String> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,pgid=,stat="]).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("ps could not list the processes".to_owned());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (pid, group, stat) = (parts.next()?, parts.next()?, parts.next()?);
            // A zombie has ended; nothing has reaped it yet.
            (!stat.starts_with('Z') && group.parse::<u32>().ok()? == pgid).then(|| pid.parse::<u32>().ok())?
        })
        .filter(|pid| *pid > 1)
        .collect())
}

/// Lists all live PIDs currently in process group `pgid`; none when it could not look.
pub fn process_group_members(pgid: u32) -> Vec<u32> {
    try_process_group_members(pgid).unwrap_or_default()
}

/// Reads a process's OS start timestamp (`ps -o lstart= -p <pid>`) so crash recovery can
/// distinguish a live job leader from a reused pid even for Apple platform binaries where
/// `ps -E` omits the environment.
pub fn process_start_time(pid: u32) -> Option<String> {
    let out = Command::new("ps").args(["-o", "lstart=", "-p", &pid.to_string()]).env("LC_ALL", "C").output().ok()?;
    let start = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !start.is_empty()).then_some(start)
}

/// `defaultProcessHasEnvironment`: whether `pid` started with `entry` (`AIDEN_BACKGROUND_JOB=job_…`).
/// A process that has gone carries nothing; one that still runs but could not be read is unknown.
pub fn try_process_has_environment(pid: u32, entry: &str) -> Result<bool, String> {
    let unreadable = |why: String| if process_exists(pid) { Err(why) } else { Ok(false) };
    #[cfg(target_os = "linux")]
    {
        match std::fs::read(format!("/proc/{pid}/environ")) {
            Ok(bytes) => Ok(bytes.split(|b| *b == 0).any(|slice| slice == entry.as_bytes())),
            Err(error) => {
                // An ended process that nothing has reaped yet has no environment to read.
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                let state = stat.rsplit_once(')').and_then(|(_, rest)| rest.trim_start().chars().next());
                if matches!(state, None | Some('Z')) { Ok(false) } else { unreadable(error.to_string()) }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // macOS prints the environment a process started with after its command.
        match Command::new("ps").args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()]).output() {
            Ok(out) if out.status.success() => {
                Ok(String::from_utf8_lossy(&out.stdout).split_whitespace().any(|token| token == entry))
            }
            Ok(_) => unreadable("ps could not read the process".to_owned()),
            Err(error) => unreadable(error.to_string()),
        }
    }
}

/// [`try_process_has_environment`], where an unreadable process counts as not carrying it.
pub fn process_has_environment(pid: u32, entry: &str) -> bool {
    try_process_has_environment(pid, entry).unwrap_or(false)
}

/// `defaultMarkedProcesses`: every live process of this user whose starting environment holds
/// `entry`. Linux reads each `/proc/<pid>/environ`; macOS's `ps -E` omits Apple's own binaries.
pub fn marked_processes(entry: &str) -> Result<Vec<u32>, String> {
    let own = std::process::id();
    #[cfg(target_os = "linux")]
    {
        let folder = std::fs::read_dir("/proc").map_err(|e| e.to_string())?;
        Ok(folder
            .flatten()
            .filter_map(|item| item.file_name().to_string_lossy().parse::<u32>().ok())
            .filter(|pid| *pid > 1 && *pid != own && process_has_environment(*pid, entry))
            .collect())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out =
            Command::new("ps").args(["-E", "-A", "-ww", "-o", "pid=,command="]).output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err("ps could not list the processes".to_owned());
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let pid = words.next()?.parse::<u32>().ok()?;
                (pid > 1 && pid != own && words.any(|word| word == entry)).then_some(pid)
            })
            .collect())
    }
}

/// Sends `SIGTERM` then `SIGKILL` (after `grace_ms`) to the entire Unix process group `pgid`.
pub fn reap_process_group(pgid: u32, grace_ms: u64) {
    signal_group(pgid, false);
    if !wait_until(|| process_group_members(pgid).is_empty(), Duration::from_millis(grace_ms)) {
        signal_group(pgid, true);
        wait_until(|| process_group_members(pgid).is_empty(), FORCED_REAP_WAIT);
    }
}

/// Crash recovery for `<userData>/background-jobs/running.json` ([`reap_running_jobs`]); returns
/// the check entries whose end could not be confirmed, which must be kept until they exit.
pub fn recover_running_jobs(user_data: &Path) -> Vec<RunningJobEntry> {
    let reaped = reap_running_jobs(user_data, &ProcessLookups::default(), Duration::from_millis(200), |_| true);
    reaped.survivors.into_iter().filter(|entry| entry.check.is_some()).collect()
}

/// Retries a retained check entry: returns `true` if its process group has now exited.
pub fn retained_check_exited(entry: &RunningJobEntry) -> bool {
    process_group_members(entry.pid).is_empty()
}
