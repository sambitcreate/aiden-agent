//! Follow-through state persistence (`<userData>/follow-through/state.json`),
//! background-job / goal-check process ledger (`<userData>/background-jobs/running.json`),
//! and crash-recovery process-group reaping (`main/services/follow-through/`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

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
        Some(Self { id, pid, process_start, check })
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

/// Lists all live PIDs currently in process group `pgid`.
pub fn process_group_members(pgid: u32) -> Vec<u32> {
    #[cfg(unix)]
    {
        let Ok(out) = Command::new("ps").args(["-eo", "pid=,pgid=,stat="]).output() else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut members = Vec::new();
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let (Some(pid_s), Some(pgid_s), Some(stat_s)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            if stat_s.starts_with('Z') {
                continue;
            }
            if let (Ok(pid), Ok(group)) = (pid_s.parse::<u32>(), pgid_s.parse::<u32>())
                && group == pgid
            {
                members.push(pid);
            }
        }
        members
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        Vec::new()
    }
}

/// Reads a process's OS start timestamp (`ps -o lstart= -p <pid>`) so crash recovery can
/// distinguish a live job leader from a reused pid even for Apple platform binaries where
/// `ps -E` omits the environment.
pub fn process_start_time(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let out = Command::new("ps").args(["-o", "lstart=", "-p", &pid.to_string()]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if s.is_empty() { None } else { Some(s) }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

/// Returns whether `pid` has `entry` (e.g. `AIDEN_BACKGROUND_JOB=job_...`) in its environment.
pub fn process_has_environment(pid: u32, entry: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        let Ok(out) = Command::new("ps").args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()]).output() else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace().any(|tok| tok == entry)
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(bytes) = std::fs::read(format!("/proc/{pid}/environ")) else {
            return false;
        };
        bytes.split(|b| *b == 0).any(|slice| slice == entry.as_bytes())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (pid, entry);
        false
    }
}

/// Sends `SIGTERM` then `SIGKILL` (after `grace_ms`) to the entire Unix process group `pgid`.
#[expect(clippy::disallowed_methods, reason = "waiting on real OS process-group SIGTERM/SIGKILL exit")]
pub fn reap_process_group(pgid: u32, grace_ms: u64) {
    #[cfg(unix)]
    {
        let target = format!("-{pgid}");
        Command::new("/bin/kill").args(["-TERM", "--", &target]).status().ok();
        let deadline = Instant::now() + Duration::from_millis(grace_ms);
        while Instant::now() < deadline {
            if process_group_members(pgid).is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if !process_group_members(pgid).is_empty() {
            Command::new("/bin/kill").args(["-KILL", "--", &target]).status().ok();
            let kill_deadline = Instant::now() + Duration::from_millis(1_000);
            while Instant::now() < kill_deadline {
                if process_group_members(pgid).is_empty() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pgid, grace_ms);
    }
}

/// Crash recovery for `<userData>/background-jobs/running.json`.
///
/// Reaps every live process group that can be attributed via `AIDEN_BACKGROUND_JOB=<id>` and
/// returns any unattributed live check entries that must be retained until their last process exits.
pub fn recover_running_jobs(user_data: &Path) -> Vec<RunningJobEntry> {
    let entries = load_running_jobs(user_data);
    let mut retained = Vec::new();
    for entry in entries {
        let members = process_group_members(entry.pid);
        if members.is_empty() {
            continue;
        }
        let marker = format!("{BACKGROUND_JOB_MARKER}={}", entry.id);
        let attributed = members.iter().any(|&pid| process_has_environment(pid, &marker))
            || entry
                .process_start
                .as_deref()
                .is_some_and(|expected| process_start_time(entry.pid).as_deref() == Some(expected));
        if attributed {
            reap_process_group(entry.pid, 200);
        } else if entry.check.is_some() {
            retained.push(entry);
        }
    }
    save_running_jobs(user_data, &retained).ok();
    retained
}

/// Retries a retained check entry: returns `true` if its process group has now exited.
pub fn retained_check_exited(entry: &RunningJobEntry) -> bool {
    process_group_members(entry.pid).is_empty()
}
