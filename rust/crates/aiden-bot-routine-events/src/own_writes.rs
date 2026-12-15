//! Short-lived journal of files written by a Bot's routine file tools
//! (`main/services/bot-routine-events/own-writes.ts`).

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use aiden_core::Clock;

use crate::util::BoxFuture;

const KEEP_MS: i64 = 60 * 60_000;

/// `BotFileFingerprint`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BotFileFingerprint {
    pub mtime_ms: f64,
    pub size: u64,
}

fn default_now() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

/// A regular file's size and modified time (`stats.mtimeMs`, nanoseconds included), following links.
pub(crate) fn stat_fingerprint(path: &Path) -> std::io::Result<Option<BotFileFingerprint>> {
    let meta = std::fs::metadata(path)?;
    let mtime_ms = meta.mtime() as f64 * 1_000.0 + meta.mtime_nsec() as f64 / 1_000_000.0;
    Ok(meta.is_file().then_some(BotFileFingerprint { mtime_ms, size: meta.len() }))
}

fn default_stat(absolute_path: String) -> BoxFuture<'static, Option<BotFileFingerprint>> {
    Box::pin(async move {
        let stat = move || stat_fingerprint(Path::new(&absolute_path)).ok().flatten();
        tokio::task::spawn_blocking(stat).await.ok().flatten()
    })
}

struct WriteEntry {
    at: i64,
    fingerprint: BotFileFingerprint,
}

/// `BotOwnWrites`.
#[derive(Clone)]
pub struct BotOwnWrites {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    stat: Arc<dyn Fn(String) -> BoxFuture<'static, Option<BotFileFingerprint>> + Send + Sync>,
    writes: Arc<Mutex<HashMap<String, WriteEntry>>>,
}

impl BotOwnWrites {
    fn key(bot_id: &str, absolute_path: &str) -> String {
        format!("{bot_id}\0{absolute_path}")
    }

    /// Journals a write that just succeeded, with the version it left on disk.
    pub async fn record(&self, bot_id: &str, absolute_path: &str) {
        let at = (self.now)();
        let fingerprint = (self.stat)(absolute_path.to_owned()).await;
        let mut writes = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        writes.retain(|_, written| at - written.at <= KEEP_MS);
        let key = Self::key(bot_id, absolute_path);
        match fingerprint {
            None => {
                writes.remove(&key);
            }
            Some(fingerprint) => {
                writes.insert(key, WriteEntry { at, fingerprint });
            }
        }
    }

    /// The version this Bot's file tools last left at `absolute_path`, when written at or after `since`.
    pub fn written_since(&self, bot_id: &str, absolute_path: &str, since: i64) -> Option<BotFileFingerprint> {
        let writes = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        let written = writes.get(&Self::key(bot_id, absolute_path))?;
        (written.at >= since).then_some(written.fingerprint)
    }
}

/// `createBotOwnWrites`.
pub fn create_bot_own_writes(
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    stat: Option<Arc<dyn Fn(String) -> BoxFuture<'static, Option<BotFileFingerprint>> + Send + Sync>>,
) -> BotOwnWrites {
    BotOwnWrites {
        now: now.unwrap_or_else(|| Arc::new(default_now)),
        stat: stat.unwrap_or_else(|| Arc::new(default_stat)),
        writes: Arc::new(Mutex::new(HashMap::new())),
    }
}

/// `botOwnWrites`: the process-wide journal. The Bot tool sources write it, the folder watch reads it.
pub fn bot_own_writes() -> &'static BotOwnWrites {
    static JOURNAL: LazyLock<BotOwnWrites> = LazyLock::new(|| create_bot_own_writes(None, None));
    &JOURNAL
}
