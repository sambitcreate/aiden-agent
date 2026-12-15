//! Durable per-profile transport lease with stale-owner recovery.
//! Port of `main/services/telegram/telegram-ownership.ts`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use aiden_fs::{WriteAtomic, write_file_atomic};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnershipRecord {
    pid: u32,
    generation: String,
    acquired_at: i64,
    heartbeat_at: i64,
}

/// Result of attempting to acquire a Telegram profile ownership lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipAcquireResult {
    pub acquired: bool,
    pub recovered: bool,
    pub owner_pid: Option<u32>,
}

/// Configuration for [`TelegramOwnershipLease`].
pub struct TelegramOwnershipOptions {
    pub root: PathBuf,
    pub profile: String,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub stale_ms: u64,
}

impl TelegramOwnershipOptions {
    pub fn new(root: PathBuf, profile: impl Into<String>) -> Self {
        Self { root, profile: profile.into(), now: None, stale_ms: 10_000 }
    }
}

fn system_now_ms() -> i64 {
    SystemClock::new().now_ms()
}

fn read_record(file: &Path) -> Option<OwnershipRecord> {
    let text = fs::read_to_string(file).ok()?;
    serde_json::from_str::<OwnershipRecord>(&text).ok()
}

fn process_alive(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return false;
    };
    // A process of another user answers EPERM: it is alive.
    matches!(rustix::process::test_kill_process(pid), Ok(()) | Err(rustix::io::Errno::PERM))
}

fn ensure_dir_0700(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(dir)
}

type HeartbeatStop = Arc<(AtomicBool, Mutex<bool>, Condvar)>;

/// Durable per-profile transport lease with stale-owner recovery.
pub struct TelegramOwnershipLease {
    directory: PathBuf,
    file: PathBuf,
    profile: String,
    generation: String,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    stale_ms: u64,
    epoch: Arc<AtomicU64>,
    active: Arc<AtomicBool>,
    heartbeat_stop: Mutex<Option<HeartbeatStop>>,
}

impl TelegramOwnershipLease {
    pub fn new(options: TelegramOwnershipOptions) -> Self {
        let directory = options.root.join("telegram-owners");
        let file = directory.join(format!("{}.json", options.profile));
        let now = options.now.unwrap_or_else(|| Arc::new(system_now_ms));
        Self {
            directory,
            file,
            profile: options.profile,
            generation: Uuid::new_v4().to_string(),
            now,
            stale_ms: options.stale_ms,
            epoch: Arc::new(AtomicU64::new(0)),
            active: Arc::new(AtomicBool::new(false)),
            heartbeat_stop: Mutex::new(None),
        }
    }

    pub fn owns(&self) -> bool {
        let Some(record) = read_record(&self.file) else {
            return false;
        };
        record.pid == std::process::id() && record.generation == self.generation
    }

    fn claim(&self, record: &OwnershipRecord) -> std::io::Result<()> {
        ensure_dir_0700(&self.directory)?;
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&self.file)?;
        let payload = serde_json::to_string(record).map_err(std::io::Error::other)?;
        f.write_all(payload.as_bytes())?;
        f.sync_all()?;
        Ok(())
    }

    pub fn acquire(&self) -> std::io::Result<OwnershipAcquireResult> {
        ensure_dir_0700(&self.directory)?;
        let mut recovered = false;
        if self.file.exists() {
            let current = read_record(&self.file);
            let stale = match &current {
                None => true,
                Some(rec) => {
                    let age = (self.now)().saturating_sub(rec.heartbeat_at);
                    age > self.stale_ms as i64 && !process_alive(rec.pid)
                }
            };
            if !stale {
                return Ok(OwnershipAcquireResult {
                    acquired: false,
                    recovered: false,
                    owner_pid: current.map(|r| r.pid),
                });
            }
            let recovered_path =
                self.directory.join(format!("{}.recovered-{}-{}.json", self.profile, (self.now)(), Uuid::new_v4()));
            fs::rename(&self.file, recovered_path)?;
            recovered = true;
        }

        let timestamp = (self.now)();
        let record = OwnershipRecord {
            pid: std::process::id(),
            generation: self.generation.clone(),
            acquired_at: timestamp,
            heartbeat_at: timestamp,
        };
        self.claim(&record)?;
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.active.store(true, Ordering::SeqCst);

        // Start background heartbeat thread (detached via stop flag + condvar, never blocks release).
        let stop = Arc::new((AtomicBool::new(false), Mutex::new(false), Condvar::new()));
        if let Ok(mut guard) = self.heartbeat_stop.lock()
            && let Some(prev) = guard.replace(Arc::clone(&stop))
        {
            prev.0.store(true, Ordering::SeqCst);
            if let Ok(mut done) = prev.1.lock() {
                *done = true;
                prev.2.notify_all();
            }
        }
        let interval = Duration::from_millis((self.stale_ms / 4).max(1_000));
        let file = self.file.clone();
        let generation = self.generation.clone();
        let now = Arc::clone(&self.now);
        let epoch = Arc::clone(&self.epoch);
        let active = Arc::clone(&self.active);
        let _ignored = std::thread::Builder::new().name(format!("tg-lease-{}", self.profile)).spawn(move || {
            while !stop.0.load(Ordering::SeqCst) {
                let Ok(done) = stop.1.lock() else {
                    break;
                };
                if *done {
                    break;
                }
                let _wait = stop.2.wait_timeout(done, interval);
                if stop.0.load(Ordering::SeqCst) {
                    break;
                }
                let started_in = epoch.load(Ordering::SeqCst);
                let Some(mut current) = read_record(&file) else {
                    continue;
                };
                if current.pid != std::process::id() || current.generation != generation {
                    continue;
                }
                current.heartbeat_at = (now)();
                if let Ok(json) = serde_json::to_string(&current) {
                    let _ignored = write_file_atomic(
                        &file,
                        json.as_bytes(),
                        WriteAtomic { mode: Some(0o600), no_fsync: true, ..Default::default() },
                    );
                }
                if epoch.load(Ordering::SeqCst) != started_in
                    && !active.load(Ordering::SeqCst)
                    && read_record(&file).is_some_and(|r| r.pid == std::process::id() && r.generation == generation)
                {
                    let _ignored = fs::remove_file(&file);
                }
            }
        });

        Ok(OwnershipAcquireResult { acquired: true, recovered, owner_pid: None })
    }

    pub fn release(&self) {
        if let Ok(mut guard) = self.heartbeat_stop.lock()
            && let Some(stop) = guard.take()
        {
            stop.0.store(true, Ordering::SeqCst);
            if let Ok(mut done) = stop.1.lock() {
                *done = true;
                stop.2.notify_all();
            }
        }
        self.active.store(false, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if self.owns() {
            let _ignored = fs::remove_file(&self.file);
        }
    }
}

impl Drop for TelegramOwnershipLease {
    fn drop(&mut self) {
        self.release();
    }
}
