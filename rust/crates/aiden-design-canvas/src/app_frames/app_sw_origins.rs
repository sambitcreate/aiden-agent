//! Device-local list of app origins whose service workers are cleared
//! (`main/services/design-canvas/app-frames/app-sw-origins.ts`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::app_frames::support::BoxFuture;

/// Soft bound on remembered loopback origins before oldest unowned ones are evicted.
pub const APP_SW_ORIGINS_MAX: usize = 64;

/// Predicate deciding whether an origin is currently owned by a live workspace.
pub type KeepOriginFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Storage clearing seam mirroring `session.clearStorageData`.
pub trait SwStorageSession: Send + Sync {
    /// Clear the named storages (always `["serviceworkers"]`) for `origin`.
    fn clear_storage_data<'a>(&'a self, origin: &'a str, storages: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>>;
}

/// Abstract service-worker origin tracker interface used by [`crate::app_frames::app_network_main`].
pub trait AppServiceWorkerOrigins: Send + Sync {
    /// Remember an origin; evict oldest unowned origins past [`APP_SW_ORIGINS_MAX`].
    fn remember(&self, origin: String, keep: Option<KeepOriginFn>) -> BoxFuture<'static, Result<(), String>>;
    /// Clear service workers for `only` (or all remembered origins if `None`).
    fn clear(&self, only: Option<Vec<String>>, keep: Option<KeepOriginFn>) -> BoxFuture<'static, Result<(), String>>;
    /// Return currently remembered origins.
    fn list(&self) -> BoxFuture<'static, Vec<String>>;
    /// If a clear covering `origin` is queued or running, return a future resolving to whether it cleared `origin`.
    fn when_cleared(&self, origin: &str) -> Option<BoxFuture<'static, bool>>;
}

/// Checks `^http://(?:localhost|127\.0\.0\.1|\[::1\])(?::[0-9]{1,5})?$`.
pub fn is_valid_sw_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://") else {
        return false;
    };
    let tail = if let Some(after) = rest.strip_prefix("localhost") {
        after
    } else if let Some(after) = rest.strip_prefix("127.0.0.1") {
        after
    } else if let Some(after) = rest.strip_prefix("[::1]") {
        after
    } else {
        return false;
    };
    if tail.is_empty() {
        return true;
    }
    let Some(port) = tail.strip_prefix(':') else {
        return false;
    };
    !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Serialize, Deserialize)]
struct OriginsFile {
    origins: Vec<String>,
}

struct PendingClear {
    id: u64,
    only: Option<Vec<String>>,
    cleared: Arc<Mutex<HashSet<String>>>,
    done_rx: watch::Receiver<bool>,
}

type RememberReply = Result<Option<oneshot::Receiver<Result<(), String>>>, String>;

enum SwJob {
    Remember {
        origin: String,
        keep: Option<KeepOriginFn>,
        reply: oneshot::Sender<RememberReply>,
    },
    Clear {
        id: u64,
        only: Option<Vec<String>>,
        keep: Option<KeepOriginFn>,
        cleared: Arc<Mutex<HashSet<String>>>,
        done_tx: watch::Sender<bool>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    List {
        reply: oneshot::Sender<Vec<String>>,
    },
}

/// Structured logger callback `(event, fields)` for service-worker origins.
pub type SwOriginsLogFn = Arc<dyn Fn(&str, Value) + Send + Sync>;
type CoveringClear = (Arc<Mutex<HashSet<String>>>, watch::Receiver<bool>);

/// Options for [`FileAppServiceWorkerOrigins::new`].
pub struct AppSwOriginsOptions {
    /// Path to the JSON origins file.
    pub file: PathBuf,
    /// Session storage-clearing implementation.
    pub session: Arc<dyn SwStorageSession>,
    /// Optional structured logger `(event, fields)`.
    pub log: Option<SwOriginsLogFn>,
}

/// File-backed, serialized [`AppServiceWorkerOrigins`] implementation.
#[derive(Clone)]
pub struct FileAppServiceWorkerOrigins {
    tx: mpsc::UnboundedSender<SwJob>,
    pending: Arc<Mutex<Vec<PendingClear>>>,
    next_id: Arc<AtomicU64>,
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

async fn write_origins(file: &Path, origins: &[String]) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = PathBuf::from(format!("{}.{}.{}.tmp", file.display(), std::process::id(), seq));
    let body = serde_json::to_string(&OriginsFile { origins: origins.to_vec() }).map_err(|e| e.to_string())?;
    let contents = format!("{body}\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let tmp_clone = tmp.clone();
        let bytes = contents.into_bytes();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            use std::io::Write;
            let mut f =
                std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp_clone)?;
            f.write_all(&bytes)?;
            f.flush()?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        tokio::fs::write(&tmp, contents).await.map_err(|e| e.to_string())?;
    }
    tokio::fs::rename(&tmp, file).await.map_err(|e| e.to_string())?;
    Ok(())
}

async fn read_origins(file: &Path) -> Vec<String> {
    let text = match tokio::fs::read_to_string(file).await {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(_) => {
            drop(write_origins(file, &[]).await);
            return Vec::new();
        }
    };
    let parsed: Result<Value, _> = serde_json::from_str(&text);
    let valid_array =
        parsed.ok().and_then(|v| v.as_object().and_then(|o| o.get("origins")).and_then(Value::as_array).cloned());
    let Some(arr) = valid_array else {
        drop(write_origins(file, &[]).await);
        return Vec::new();
    };
    arr.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).filter(|origin| is_valid_sw_origin(origin)).collect()
}

async fn clear_each(
    session: &Arc<dyn SwStorageSession>,
    log: Option<&SwOriginsLogFn>,
    origins: &[String],
    keep: Option<&KeepOriginFn>,
    cleared: &Arc<Mutex<HashSet<String>>>,
) -> HashSet<String> {
    let mut failed = HashSet::new();
    for origin in origins {
        if keep.is_some_and(|k| k(origin)) {
            failed.insert(origin.clone());
            continue;
        }
        match session.clear_storage_data(origin, &["serviceworkers"]).await {
            Ok(()) => {
                match cleared.lock() {
                    Ok(mut g) => {
                        g.insert(origin.clone());
                    }
                    Err(p) => {
                        p.into_inner().insert(origin.clone());
                    }
                }
                if keep.is_some_and(|k| k(origin)) {
                    failed.insert(origin.clone());
                }
            }
            Err(err) => {
                failed.insert(origin.clone());
                if let Some(logger) = log {
                    let name = if err.is_empty() { "unknown" } else { "Error" };
                    logger("design-live-sw-clear-failed", aiden_json::json!({ "error": name }));
                }
            }
        }
    }
    failed
}

impl FileAppServiceWorkerOrigins {
    /// Create a new file-backed service-worker origins manager. Must be called inside a Tokio runtime.
    pub fn new(options: AppSwOriginsOptions) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<SwJob>();
        let weak_tx = tx.downgrade();
        let pending: Arc<Mutex<Vec<PendingClear>>> = Arc::new(Mutex::new(Vec::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let pending_worker = Arc::clone(&pending);
        let next_id_worker = Arc::clone(&next_id);
        let file = options.file;
        let session = options.session;
        let log = options.log;

        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                match job {
                    SwJob::Remember { origin, keep, reply } => {
                        match handle_remember(&file, &origin, keep.as_ref()).await {
                            Err(err) => {
                                drop(reply.send(Err(err)));
                            }
                            Ok(evicted) if evicted.is_empty() => {
                                drop(reply.send(Ok(None)));
                            }
                            Ok(evicted) => {
                                // Register and enqueue the eviction clear inside the worker so it runs
                                // even if the caller never polls the returned `remember()` future.
                                let id = next_id_worker.fetch_add(1, Ordering::Relaxed);
                                let cleared = Arc::new(Mutex::new(HashSet::new()));
                                let (done_tx, done_rx) = watch::channel(false);
                                let (clear_reply_tx, clear_reply_rx) = oneshot::channel();
                                {
                                    let mut guard = match pending_worker.lock() {
                                        Ok(g) => g,
                                        Err(p) => p.into_inner(),
                                    };
                                    guard.push(PendingClear {
                                        id,
                                        only: Some(evicted.clone()),
                                        cleared: Arc::clone(&cleared),
                                        done_rx,
                                    });
                                }
                                if let Some(tx_up) = weak_tx.upgrade() {
                                    drop(tx_up.send(SwJob::Clear {
                                        id,
                                        only: Some(evicted),
                                        keep,
                                        cleared,
                                        done_tx,
                                        reply: clear_reply_tx,
                                    }));
                                    drop(reply.send(Ok(Some(clear_reply_rx))));
                                } else {
                                    let res = run_clear(
                                        &file,
                                        &session,
                                        log.as_ref(),
                                        &pending_worker,
                                        id,
                                        Some(evicted),
                                        keep.as_ref(),
                                        &cleared,
                                        done_tx,
                                    )
                                    .await;
                                    drop(clear_reply_tx.send(res.clone()));
                                    drop(reply.send(res.map(|()| None)));
                                }
                            }
                        }
                    }
                    SwJob::Clear { id, only, keep, cleared, done_tx, reply } => {
                        let res = run_clear(
                            &file,
                            &session,
                            log.as_ref(),
                            &pending_worker,
                            id,
                            only,
                            keep.as_ref(),
                            &cleared,
                            done_tx,
                        )
                        .await;
                        let _sent_reply = reply.send(res);
                    }
                    SwJob::List { reply } => {
                        let origins = read_origins(&file).await;
                        drop(reply.send(origins));
                    }
                }
            }
        });

        Self { tx, pending, next_id }
    }

    fn enqueue_clear(
        &self,
        only: Option<Vec<String>>,
        keep: Option<KeepOriginFn>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cleared = Arc::new(Mutex::new(HashSet::new()));
        let (done_tx, done_rx) = watch::channel(false);
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut guard = match self.pending.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.push(PendingClear { id, only: only.clone(), cleared: Arc::clone(&cleared), done_rx });
        }
        drop(self.tx.send(SwJob::Clear { id, only, keep, cleared, done_tx, reply: reply_tx }));
        reply_rx
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_clear(
    file: &Path,
    session: &Arc<dyn SwStorageSession>,
    log: Option<&SwOriginsLogFn>,
    pending_worker: &Arc<Mutex<Vec<PendingClear>>>,
    id: u64,
    only: Option<Vec<String>>,
    keep: Option<&KeepOriginFn>,
    cleared: &Arc<Mutex<HashSet<String>>>,
    done_tx: watch::Sender<bool>,
) -> Result<(), String> {
    let origins = read_origins(file).await;
    let targets: Vec<String> = match &only {
        Some(subset) => origins.iter().filter(|o| subset.contains(o)).cloned().collect(),
        None => origins.clone(),
    };
    let failed = clear_each(session, log, &targets, keep, cleared).await;
    let write_res = if !targets.is_empty() || !origins.is_empty() {
        let remaining: Vec<String> =
            origins.into_iter().filter(|origin| !targets.contains(origin) || failed.contains(origin)).collect();
        write_origins(file, &remaining).await
    } else {
        Ok(())
    };
    {
        let mut guard = match pending_worker.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.retain(|entry| entry.id != id);
    }
    let _sent_done = done_tx.send(true);
    write_res
}

async fn handle_remember(file: &Path, origin: &str, keep: Option<&KeepOriginFn>) -> Result<Vec<String>, String> {
    let Ok(parsed) = Url::parse(origin) else {
        return Ok(Vec::new());
    };
    let canonical = parsed.origin().ascii_serialization();
    if !is_valid_sw_origin(&canonical) {
        return Ok(Vec::new());
    }
    let mut origins: Vec<String> = read_origins(file).await.into_iter().filter(|k| k != &canonical).collect();
    origins.push(canonical.clone());
    write_origins(file, &origins).await?;
    if origins.len() <= APP_SW_ORIGINS_MAX {
        return Ok(Vec::new());
    }
    let over = origins.len() - APP_SW_ORIGINS_MAX;
    Ok(origins.into_iter().filter(|known| known != &canonical && !keep.is_some_and(|k| k(known))).take(over).collect())
}

impl AppServiceWorkerOrigins for FileAppServiceWorkerOrigins {
    fn remember(&self, origin: String, keep: Option<KeepOriginFn>) -> BoxFuture<'static, Result<(), String>> {
        // Eagerly enqueue the remember step on the serial worker, matching JS Promise semantics.
        let (reply_tx, reply_rx) = oneshot::channel();
        drop(self.tx.send(SwJob::Remember { origin, keep, reply: reply_tx }));
        Box::pin(async move {
            let Ok(res) = reply_rx.await else {
                return Err("service worker origins worker stopped".to_owned());
            };
            match res? {
                None => Ok(()),
                Some(clear_rx) => clear_rx.await.unwrap_or_else(|_| Err("clear worker stopped".to_owned())),
            }
        })
    }

    fn clear(&self, only: Option<Vec<String>>, keep: Option<KeepOriginFn>) -> BoxFuture<'static, Result<(), String>> {
        let reply_rx = self.enqueue_clear(only, keep);
        Box::pin(
            async move { reply_rx.await.unwrap_or_else(|_| Err("service worker origins worker stopped".to_owned())) },
        )
    }

    fn list(&self) -> BoxFuture<'static, Vec<String>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        drop(self.tx.send(SwJob::List { reply: reply_tx }));
        Box::pin(async move { reply_rx.await.unwrap_or_default() })
    }

    fn when_cleared(&self, origin: &str) -> Option<BoxFuture<'static, bool>> {
        let mut covering: Vec<CoveringClear> = {
            let guard = match self.pending.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard
                .iter()
                .filter(|entry| entry.only.as_ref().is_none_or(|list| list.iter().any(|o| o == origin)))
                .map(|entry| (Arc::clone(&entry.cleared), entry.done_rx.clone()))
                .collect()
        };
        if covering.is_empty() {
            return None;
        }
        let target = origin.to_owned();
        Some(Box::pin(async move {
            for (_, rx) in &mut covering {
                while !*rx.borrow() {
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            covering.iter().any(|(cleared, _)| match cleared.lock() {
                Ok(g) => g.contains(&target),
                Err(p) => p.into_inner().contains(&target),
            })
        }))
    }
}

/// Convenience constructor matching `createAppServiceWorkerOrigins`.
pub fn create_app_service_worker_origins(options: AppSwOriginsOptions) -> Arc<FileAppServiceWorkerOrigins> {
    Arc::new(FileAppServiceWorkerOrigins::new(options))
}
