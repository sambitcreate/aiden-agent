//! One process owns every Bot session database in a profile
//! (`main/services/bot-runtime/profile-lock.ts` and `main/services/process-lifetime-lock.ts`).
//!
//! The permanent OS `flock` on `runtime.lease.lock` is authoritative; `runtime.lock` is diagnostic
//! legacy metadata. Rust can call `flock` directly on its own open descriptor, so the Node helper
//! process is unnecessary; the lock has the same lifetime (released on explicit release or death).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use rustix::fs::{FileType, FlockOperation, Mode, OFlags, flock, fstat, open};
use rustix::io::Errno;
use rustix::process::{Pid, geteuid, test_kill_process};
use serde_json::{Value, json};

use crate::error::{BotError, BotResult, now_ms, random_uuid};

/// Diagnostic metadata file name.
pub const BOT_PROFILE_LOCK_FILE: &str = "runtime.lock";
/// Authoritative process-lifetime guard file name.
pub const BOT_PROFILE_GUARD_FILE: &str = "runtime.lease.lock";

/// `ProfileLockResult`.
pub enum ProfileLockResult {
    /// The lock is held until release (or drop).
    Ok(BotProfileLock),
    /// Another live process holds the profile.
    Refused {
        /// The holder's pid, or `0` when unknown.
        pid: i64,
    },
}

impl ProfileLockResult {
    /// Whether the lock was acquired.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    /// The refusal pid, when refused.
    pub fn pid(&self) -> Option<i64> {
        match self {
            Self::Ok(_) => None,
            Self::Refused { pid } => Some(*pid),
        }
    }

    /// Take the lock when acquired.
    pub fn into_lock(self) -> Option<BotProfileLock> {
        match self {
            Self::Ok(lock) => Some(lock),
            Self::Refused { .. } => None,
        }
    }
}

struct LockRecordInfo {
    pid: i64,
    protocol: Option<String>,
}

fn reserved_profiles() -> &'static Mutex<HashSet<String>> {
    static RESERVED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    RESERVED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn reserve_profile(canonical: &str) -> bool {
    let mut reserved = reserved_profiles().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if reserved.contains(canonical) {
        false
    } else {
        reserved.insert(canonical.to_owned());
        true
    }
}

fn release_profile(canonical: &str) {
    reserved_profiles().lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(canonical);
}

fn current_pid() -> i64 {
    i64::from(std::process::id())
}

fn parse_lock_record(raw: &str) -> Option<LockRecordInfo> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let record = value.as_object()?;
    let pid_value = record.get("pid")?;
    let pid = pid_value.as_i64()?;
    if pid <= 0 || pid > 9_007_199_254_740_991 {
        return None;
    }
    record.get("startedAt").and_then(Value::as_f64)?;
    if !record.get("token").is_some_and(Value::is_string) {
        return None;
    }
    let protocol =
        record.get("protocol").and_then(Value::as_str).filter(|protocol| *protocol == "flock-v1").map(str::to_owned);
    Some(LockRecordInfo { pid, protocol })
}

fn process_is_alive(pid: i64) -> bool {
    let Ok(raw) = i32::try_from(pid) else { return false };
    let Some(pid) = Pid::from_raw(raw) else { return false };
    match test_kill_process(pid) {
        Ok(()) => true,
        Err(error) => error == Errno::PERM,
    }
}

fn read_record(file: &Path) -> BotResult<Option<LockRecordInfo>> {
    match fs::read(file) {
        Ok(bytes) => Ok(parse_lock_record(&String::from_utf8_lossy(&bytes))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(BotError::new(error.to_string())),
    }
}

fn open_guard_checked(path: &Path) -> BotResult<OwnedFd> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::RUSR | Mode::WUSR;
    let guard = open(path, flags, mode).map_err(|error| {
        BotError::new(format!("Unsafe lease guard at {}: {}", path.display(), io::Error::from(error)))
    })?;
    let stat = fstat(&guard).map_err(|error| {
        BotError::new(format!("Unsafe lease guard at {}: {}", path.display(), io::Error::from(error)))
    })?;
    let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
    #[allow(clippy::unnecessary_cast, reason = "st_nlink is u16 on macOS and u64 on Linux")]
    let single_link = (stat.st_nlink as u64) == 1;
    let private = (stat.st_mode & 0o077) == 0;
    let owner = stat.st_uid == geteuid().as_raw();
    if !regular || !single_link || !private || !owner {
        return Err(BotError::new(format!("Unsafe lease guard at {}", path.display())));
    }
    Ok(guard)
}

fn cleanup_guard(mut guard: Option<OwnedFd>, canonical: &str) {
    if let Some(fd) = guard.take() {
        let _ = flock(&fd, FlockOperation::Unlock);
        drop(fd);
    }
    release_profile(canonical);
}

struct ProfileLockInner {
    canonical_dir: PathBuf,
    canonical_key: String,
    lock_file: PathBuf,
    guard: Mutex<Option<OwnedFd>>,
    released: AtomicBool,
}

impl ProfileLockInner {
    fn release_inner(&self) -> BotResult<()> {
        if self.released.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let removal = match fs::remove_file(&self.lock_file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BotError::new(error.to_string())),
        };
        let _ = File::open(&self.canonical_dir).and_then(|directory| directory.sync_all());
        let guard = self.guard.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(fd) = guard {
            let _ = flock(&fd, FlockOperation::Unlock);
            drop(fd);
        }
        release_profile(&self.canonical_key);
        removal
    }
}

impl Drop for ProfileLockInner {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

/// A held profile lock; release removes the diagnostic file and unlocks the guard.
#[derive(Clone)]
pub struct BotProfileLock {
    inner: Arc<ProfileLockInner>,
}

impl BotProfileLock {
    fn new(canonical_dir: PathBuf, lock_file: PathBuf, canonical_key: String, guard: OwnedFd) -> Self {
        Self {
            inner: Arc::new(ProfileLockInner {
                canonical_dir,
                canonical_key,
                lock_file,
                guard: Mutex::new(Some(guard)),
                released: AtomicBool::new(false),
            }),
        }
    }

    /// `release()`: remove the diagnostic file and release the process-lifetime guard.
    pub fn release(&self) -> BotResult<()> {
        self.inner.release_inner()
    }

    /// Alias matching the TS async call site.
    pub async fn release_async(&self) -> BotResult<()> {
        self.release()
    }
}

/// `acquireBotProfileLock`: acquire before any Bot session database is opened.
pub fn acquire_bot_profile_lock(dir: &Path) -> BotResult<ProfileLockResult> {
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(dir).map_err(|error| BotError::new(error.to_string()))?;
    }
    let canonical_dir = fs::canonicalize(dir).map_err(|error| BotError::new(error.to_string()))?;
    let canonical_key = canonical_dir.to_string_lossy().into_owned();
    let lock_file = canonical_dir.join(BOT_PROFILE_LOCK_FILE);
    let guard_file = canonical_dir.join(BOT_PROFILE_GUARD_FILE);
    if !reserve_profile(&canonical_key) {
        return Ok(ProfileLockResult::Refused { pid: current_pid() });
    }
    let mut guard: Option<OwnedFd> = None;
    let mut published = false;
    let mut replaced_legacy = false;
    let outcome: BotResult<ProfileLockResult> = (|| {
        let fd = open_guard_checked(&guard_file)?;
        match flock(&fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(error) if error == Errno::WOULDBLOCK => {
                let owner = read_record(&lock_file)?;
                drop(fd);
                return Ok(ProfileLockResult::Refused { pid: owner.map_or(0, |record| record.pid) });
            }
            Err(error) => {
                return Err(BotError::new(format!("Cannot lock {}: {}", guard_file.display(), io::Error::from(error))));
            }
        }
        guard = Some(fd);
        let legacy = read_record(&lock_file)?;
        if let Some(record) = &legacy
            && record.protocol.as_deref() != Some("flock-v1")
            && process_is_alive(record.pid)
        {
            return Ok(ProfileLockResult::Refused { pid: record.pid });
        }
        match fs::remove_file(&lock_file) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(BotError::new(error.to_string())),
        }
        replaced_legacy = true;
        let record = json!({
            "protocol": "flock-v1",
            "pid": current_pid(),
            "startedAt": now_ms(),
            "token": random_uuid(),
        });
        let mut serialized = serde_json::to_string(&record).map_err(|error| BotError::new(error.to_string()))?;
        serialized.push('\n');
        write_file_atomic(
            &lock_file,
            serialized.as_bytes(),
            WriteAtomic { exclusive: true, mode: Some(0o600), ..WriteAtomic::default() },
        )?;
        published = true;
        let held = guard.take().ok_or_else(|| BotError::new("The profile lock guard is unavailable."))?;
        Ok(ProfileLockResult::Ok(BotProfileLock::new(
            canonical_dir.clone(),
            lock_file.clone(),
            canonical_key.clone(),
            held,
        )))
    })();
    match outcome {
        Ok(ProfileLockResult::Ok(lock)) => Ok(ProfileLockResult::Ok(lock)),
        Ok(ProfileLockResult::Refused { pid }) => {
            cleanup_guard(guard, &canonical_key);
            Ok(ProfileLockResult::Refused { pid })
        }
        Err(error) => {
            if !published && replaced_legacy {
                let _ = fs::remove_file(&lock_file);
            }
            cleanup_guard(guard, &canonical_key);
            Err(error)
        }
    }
}
