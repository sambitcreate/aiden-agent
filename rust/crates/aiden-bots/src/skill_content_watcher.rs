//! Narrow directory watcher for admitted discovered skill files:
//! `main/services/bot-skill-content-watcher.ts`.
//!
//! The TypeScript uses `fs.watch`. Here one thread per watcher compares the files' metadata a few times a
//! second: it reads no contents, and it runs only while something is watched.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::runtime_inventory_lease::{BotRuntimeInventoryMutation, invalidate_bot_runtime_inventory_authority};

const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// What changes whenever a file is edited, replaced or removed. The change time moves even when an
/// editor keeps the modification time.
#[derive(Clone, PartialEq, Eq)]
struct FileFingerprint {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn fingerprint_file(path: &Path) -> Option<FileFingerprint> {
    let metadata = fs::symlink_metadata(path).ok()?;
    Some(FileFingerprint {
        device: metadata.dev(),
        inode: metadata.ino(),
        size: metadata.size(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    })
}

struct WatchedDirectory {
    files: HashMap<String, Option<FileFingerprint>>,
    closed_count: Arc<AtomicUsize>,
}

#[derive(Default)]
struct Watched {
    directories: HashMap<PathBuf, WatchedDirectory>,
    polling: bool,
}

struct Shared {
    on_changed: Arc<dyn Fn() + Send + Sync>,
    watched: Mutex<Watched>,
    wake: Condvar,
    disposed: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Watched> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn poll(&self) {
        let mut watched = self.lock();
        loop {
            watched = self.wake.wait_timeout(watched, POLL_INTERVAL).unwrap_or_else(PoisonError::into_inner).0;
            if self.disposed.load(Ordering::SeqCst) {
                return;
            }
            let mut changed = 0;
            for (directory, entry) in &mut watched.directories {
                let mut differs = false;
                for (name, known) in &mut entry.files {
                    let current = fingerprint_file(&directory.join(name));
                    differs |= *known != current;
                    *known = current;
                }
                changed += usize::from(differs);
            }
            drop(watched);
            for _ in 0..changed {
                if !self.disposed.load(Ordering::SeqCst) {
                    (self.on_changed)();
                }
            }
            watched = self.lock();
        }
    }
}

/// Watches only directories that contain discovered `SKILL.md` files.
pub struct BotSkillContentWatcher {
    shared: Arc<Shared>,
}

impl Default for BotSkillContentWatcher {
    fn default() -> Self {
        Self::new_default()
    }
}

impl BotSkillContentWatcher {
    /// Create a watcher wired to the process-wide runtime inventory authority.
    pub fn new_default() -> Self {
        Self::new(Arc::new(|| {
            aiden_skills::invalidate_skill_discovery_cache();
            invalidate_bot_runtime_inventory_authority(BotRuntimeInventoryMutation::SkillContent);
        }))
    }

    /// Create a watcher with a custom `on_changed` callback.
    pub fn new(on_changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            shared: Arc::new(Shared {
                on_changed,
                watched: Mutex::default(),
                wake: Condvar::new(),
                disposed: AtomicBool::new(false),
            }),
        }
    }

    /// Watch the directories of each regular, non-symlink absolute `SKILL.md` path.
    pub fn watch_skill_files(&self, skill_files: &[PathBuf]) {
        self.watch_skill_files_with_hook(skill_files, || {});
    }

    /// Same as `watch_skill_files`, with a hook invoked after `lstat` (for testing mid-flight disposal).
    pub fn watch_skill_files_with_hook(&self, skill_files: &[PathBuf], after_lstat: impl Fn()) {
        let disposed = || self.shared.disposed.load(Ordering::SeqCst);
        if disposed() {
            return;
        }
        let unique: HashSet<&PathBuf> = skill_files.iter().collect();
        for skill_file in unique {
            if !skill_file.is_absolute() || skill_file.file_name().is_none_or(|name| name != "SKILL.md") {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(skill_file) else { continue };
            after_lstat();
            if disposed() {
                return;
            }
            let Some(directory) = skill_file.parent().filter(|_| metadata.is_file()) else { continue };

            let mut watched = self.shared.lock();
            // `dispose` takes this lock after it sets the flag, so nothing is added behind it.
            if disposed() {
                return;
            }
            watched
                .directories
                .entry(directory.to_owned())
                .or_insert_with(|| WatchedDirectory { files: HashMap::new(), closed_count: Arc::default() })
                .files
                .entry("SKILL.md".to_owned())
                .or_insert_with(|| fingerprint_file(skill_file));
            if !watched.polling {
                let shared = Arc::clone(&self.shared);
                let poller = std::thread::Builder::new().name("bot-skill-watch".to_owned());
                // Without a poller, revalidation at discovery remains the fail-closed fallback.
                watched.polling = poller.spawn(move || shared.poll()).is_ok();
            }
        }
    }

    /// Synchronously deliver a directory event (`filename = None` conservatively fires).
    pub fn deliver_event(&self, directory: &Path, filename: Option<&str>) {
        if self.shared.disposed.load(Ordering::SeqCst) {
            return;
        }
        let fires = self
            .shared
            .lock()
            .directories
            .get(directory)
            .is_some_and(|entry| filename.is_none_or(|name| entry.files.contains_key(name)));
        if fires {
            (self.shared.on_changed)();
        }
    }

    /// Number of actively watched directories.
    pub fn watched_directory_count(&self) -> usize {
        self.shared.lock().directories.len()
    }

    /// Close counter for a watched directory (for verifying idempotent disposal).
    pub fn close_counter(&self, directory: &Path) -> Option<Arc<AtomicUsize>> {
        self.shared.lock().directories.get(directory).map(|entry| Arc::clone(&entry.closed_count))
    }

    /// Stop watching and prevent future registrations.
    pub fn dispose(&self) {
        self.shared.disposed.store(true, Ordering::SeqCst);
        for (_, entry) in self.shared.lock().directories.drain() {
            entry.closed_count.fetch_add(1, Ordering::SeqCst);
        }
        self.shared.wake.notify_all();
    }
}

impl Drop for BotSkillContentWatcher {
    fn drop(&mut self) {
        self.dispose();
    }
}
