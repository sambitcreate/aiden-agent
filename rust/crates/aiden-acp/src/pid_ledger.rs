//! Durable record of live ACP agent process groups (`main/services/acp/pid-ledger.ts`).

use std::path::{Path, PathBuf};
#[cfg(all(unix, not(target_os = "linux")))]
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use async_trait::async_trait;
use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub const ACP_RUN_MARKER_ENV: &str = "AIDEN_ACP_RUN";
const MAX_ENTRIES: usize = 64;
const GROUP_EXIT_WAIT_MS: u64 = 1_000;

static RE_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{16,64}$").unwrap_or_else(|_| unreachable!()));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PidLedgerEntry {
    pub pid: u32,
    pub executable: String,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
}

#[async_trait]
pub trait PidLedgerDependencies: Send + Sync {
    fn is_alive(&self, pid: u32) -> bool;
    async fn command_of(&self, pid: u32) -> Option<String>;
    fn kill_group(&self, pid: u32);
    fn group_exists(&self, pgid: u32) -> bool;
    async fn group_members(&self, pgid: u32) -> Vec<u32>;
    async fn has_environment(&self, pid: u32, entry: &str) -> bool;
}

pub struct SystemPidLedgerDependencies;

#[cfg(unix)]
fn signal_pid_zero(pid: u32) -> bool {
    use rustix::process::{Pid, test_kill_process};
    let Some(p) = Pid::from_raw(pid as i32) else {
        return false;
    };
    match test_kill_process(p) {
        Ok(()) => true,
        Err(err) => err == rustix::io::Errno::PERM,
    }
}

#[cfg(unix)]
fn signal_pgid_zero(pgid: u32) -> bool {
    use rustix::process::{Pid, test_kill_process_group};
    let Some(p) = Pid::from_raw(pgid as i32) else {
        return false;
    };
    match test_kill_process_group(p) {
        Ok(()) => true,
        Err(err) => err == rustix::io::Errno::PERM,
    }
}

#[cfg(unix)]
fn kill_pgid_sigkill(pgid: u32) {
    use rustix::process::{Pid, Signal, kill_process, kill_process_group};
    if let Some(p) = Pid::from_raw(pgid as i32)
        && kill_process_group(p, Signal::KILL).is_err()
    {
        kill_process(p, Signal::KILL).ok();
    }
}

#[async_trait]
impl PidLedgerDependencies for SystemPidLedgerDependencies {
    fn is_alive(&self, pid: u32) -> bool {
        #[cfg(unix)]
        {
            signal_pid_zero(pid)
        }
        #[cfg(not(unix))]
        {
            drop(pid);
            false
        }
    }

    async fn command_of(&self, pid: u32) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let parts: Vec<String> = raw
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect();
            let joined = parts.join(" ");
            return (!joined.is_empty()).then_some(joined);
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            let output = Command::new("/bin/ps").args(["-o", "command=", "-p", &pid.to_string()]).output().ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            (!text.is_empty()).then_some(text)
        }
        #[cfg(not(unix))]
        {
            drop(pid);
            None
        }
    }

    fn kill_group(&self, pid: u32) {
        #[cfg(unix)]
        {
            kill_pgid_sigkill(pid);
        }
        #[cfg(not(unix))]
        {
            drop(pid);
        }
    }

    fn group_exists(&self, pgid: u32) -> bool {
        #[cfg(unix)]
        {
            signal_pgid_zero(pgid)
        }
        #[cfg(not(unix))]
        {
            drop(pgid);
            false
        }
    }

    async fn group_members(&self, pgid: u32) -> Vec<u32> {
        #[cfg(target_os = "linux")]
        {
            let Ok(entries) = std::fs::read_dir("/proc") else {
                return Vec::new();
            };
            let mut members = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(pid) = name.parse::<u32>() else {
                    continue;
                };
                let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                    continue;
                };
                if let Some(rparen) = stat.rfind(')') {
                    let fields: Vec<&str> = stat[rparen + 2..].split(' ').collect();
                    if fields.get(2).and_then(|s| s.parse::<u32>().ok()) == Some(pgid) {
                        members.push(pid);
                    }
                }
            }
            return members;
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            let Ok(output) = Command::new("/bin/ps").args(["-A", "-o", "pid=,pgid="]).output() else {
                return Vec::new();
            };
            if !output.status.success() {
                return Vec::new();
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut members = Vec::new();
            for line in stdout.lines() {
                let mut cols = line.split_whitespace();
                let Some(pid) = cols.next().and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                let Some(group) = cols.next().and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                if group == pgid && pid > 1 {
                    members.push(pid);
                }
            }
            members
        }
        #[cfg(not(unix))]
        {
            drop(pgid);
            Vec::new()
        }
    }

    async fn has_environment(&self, pid: u32, entry: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            let Ok(raw) = std::fs::read(format!("/proc/{pid}/environ")) else {
                return false;
            };
            return raw.split(|b| *b == 0).any(|part| part == entry.as_bytes());
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            let Ok(output) =
                Command::new("/bin/ps").args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()]).output()
            else {
                return false;
            };
            if !output.status.success() {
                return false;
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            stdout.split_whitespace().any(|tok| tok == entry)
        }
        #[cfg(not(unix))]
        {
            drop((pid, entry));
            false
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedLedger {
    version: u64,
    entries: Vec<PidLedgerEntry>,
}

pub struct AcpPidLedger {
    file: PathBuf,
    deps: Arc<dyn PidLedgerDependencies>,
    clock: Arc<dyn Clock>,
    entries: Mutex<Vec<PidLedgerEntry>>,
}

impl AcpPidLedger {
    pub fn new(
        file: impl Into<PathBuf>,
        deps: Option<Arc<dyn PidLedgerDependencies>>,
        clock: Option<Arc<dyn Clock>>,
    ) -> Self {
        let file = file.into();
        let entries = read_entries(&file);
        Self {
            file,
            deps: deps.unwrap_or_else(|| Arc::new(SystemPidLedgerDependencies)),
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            entries: Mutex::new(entries),
        }
    }

    pub fn record(&self, pid: u32, executable: &str, marker: Option<&str>) {
        let valid_marker = marker.filter(|m| RE_MARKER.is_match(m)).map(str::to_owned);
        let now = self.clock.now_ms();
        let snapshot = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|e| e.pid != pid);
            entries.push(PidLedgerEntry {
                pid,
                executable: executable.to_owned(),
                started_at: now,
                marker: valid_marker,
            });
            if entries.len() > MAX_ENTRIES {
                let drop_count = entries.len() - MAX_ENTRIES;
                entries.drain(0..drop_count);
            }
            entries.clone()
        };
        persist_entries(&self.file, &snapshot);
    }

    pub fn release(&self, pid: Option<u32>) {
        let Some(pid) = pid else {
            return;
        };
        let snapshot = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let before = entries.len();
            entries.retain(|e| e.pid != pid);
            if entries.len() == before {
                return;
            }
            entries.clone()
        };
        persist_entries(&self.file, &snapshot);
    }

    pub async fn sweep(&self) -> usize {
        let survivors = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *entries)
        };
        let mut killed: Vec<PidLedgerEntry> = Vec::new();
        for entry in survivors {
            if self.deps.is_alive(entry.pid) {
                let Some(command) = self.deps.command_of(entry.pid).await else {
                    continue;
                };
                if !command.contains(&entry.executable) {
                    continue;
                }
            } else {
                if !self.deps.group_exists(entry.pid) {
                    continue;
                }
                if !self.owns_leaderless_group(&entry).await {
                    continue;
                }
            }
            self.deps.kill_group(entry.pid);
            killed.push(entry);
        }

        let mut retained = Vec::new();
        for entry in &killed {
            if !self.group_gone(entry.pid).await {
                retained.push(entry.clone());
            }
        }
        let stopped = killed.len();
        let snapshot = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            retained.extend(entries.drain(..));
            if retained.len() > MAX_ENTRIES {
                let drop_count = retained.len() - MAX_ENTRIES;
                retained.drain(0..drop_count);
            }
            *entries = retained;
            entries.clone()
        };
        persist_entries(&self.file, &snapshot);
        stopped
    }

    async fn owns_leaderless_group(&self, entry: &PidLedgerEntry) -> bool {
        let runtime_dir =
            Path::new(&entry.executable).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let marker_entry = entry.marker.as_ref().map(|m| format!("{ACP_RUN_MARKER_ENV}={m}"));
        for member in self.deps.group_members(entry.pid).await {
            if let Some(ref marker_str) = marker_entry
                && self.deps.has_environment(member, marker_str).await
            {
                return true;
            }
            if runtime_dir.len() > 1
                && let Some(cmd) = self.deps.command_of(member).await
                && cmd.contains(&runtime_dir)
            {
                return true;
            }
        }
        false
    }

    async fn group_gone(&self, pgid: u32) -> bool {
        let mut waited = 0u64;
        while waited < GROUP_EXIT_WAIT_MS {
            if !self.deps.group_exists(pgid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            waited += 50;
        }
        !self.deps.group_exists(pgid)
    }

    pub fn snapshot(&self) -> Vec<PidLedgerEntry> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn persist_entries(file: &Path, entries: &[PidLedgerEntry]) {
    let payload = PersistedLedger { version: 1, entries: entries.to_vec() };
    let Ok(mut body) = serde_json::to_string(&payload) else {
        return;
    };
    body.push('\n');
    if let Some(parent) = file.parent() {
        drop(std::fs::create_dir_all(parent));
        #[cfg(unix)]
        drop(std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)));
    }
    let tmp = file.with_extension(format!("json.{}.{}.tmp", std::process::id(), Uuid::new_v4().simple()));
    if std::fs::write(&tmp, body).is_ok() {
        #[cfg(unix)]
        drop(std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)));
        drop(std::fs::rename(&tmp, file));
    }
}

fn read_entries(file: &Path) -> Vec<PidLedgerEntry> {
    let Ok(raw) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<PersistedLedger>(&raw) else {
        return Vec::new();
    };
    if parsed.version != 1 {
        return Vec::new();
    }
    let mut valid: Vec<PidLedgerEntry> = parsed
        .entries
        .into_iter()
        .filter(|e| e.pid > 1 && !e.executable.is_empty() && e.marker.as_deref().is_none_or(|m| RE_MARKER.is_match(m)))
        .collect();
    if valid.len() > MAX_ENTRIES {
        let drop_count = valid.len() - MAX_ENTRIES;
        valid.drain(0..drop_count);
    }
    valid
}
