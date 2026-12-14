//! Form Fill model artifact verification, staging, atomic publish, and removal
//! (`main/services/form-fill/artifacts-core.ts`).

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::form_fill::manifest::{
    FORM_FILL_MAX_FILE_BYTES, FORM_FILL_MAX_FILE_COUNT, FORM_FILL_MAX_TOTAL_BYTES, FORM_FILL_MODEL_PACKAGE_DIR,
    FormFillArtifactFile, form_fill_artifact_files, form_fill_artifact_url, is_allowed_artifact_path,
};

/// `FormFillArtifactState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillArtifactState {
    /// Not downloaded yet.
    NotDownloaded,
    /// Download in progress.
    Downloading,
    /// Verifying/staging downloaded files.
    Preparing,
    /// Verified and ready.
    Ready,
    /// Update required.
    UpdateRequired,
    /// Download or verification error.
    Error,
    /// Platform/arch/OS unsupported.
    Unsupported,
}

impl FormFillArtifactState {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDownloaded => "not-downloaded",
            Self::Downloading => "downloading",
            Self::Preparing => "preparing",
            Self::Ready => "ready",
            Self::UpdateRequired => "update-required",
            Self::Error => "error",
            Self::Unsupported => "unsupported",
        }
    }
}

/// `FormFillArtifactStatus`.
#[derive(Debug, Clone, PartialEq)]
pub struct FormFillArtifactStatus {
    /// State.
    pub state: FormFillArtifactState,
    /// 0.0..=1.0 download progress.
    pub progress: f64,
    /// Downloaded bytes.
    pub downloaded_bytes: u64,
    /// Expected total bytes.
    pub total_bytes: u64,
    /// Optional safe error message.
    pub error: Option<String>,
}

/// Support check result (`isFormFillSupported`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillSupport {
    /// Whether this host supports on-device Form Fill.
    pub supported: bool,
    /// Human-readable reason when unsupported.
    pub reason: Option<String>,
}

static MACOS_RELEASE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]+)\.([0-9]+)").unwrap_or_else(|e| panic!("valid regex: {e}")));

/// Checks Apple silicon + macOS 14.4+ support (`isFormFillSupported`). `os_release` is the
/// macOS product version (Electron's `process.getSystemVersion()`), not the Darwin version.
#[must_use]
pub fn is_form_fill_supported(platform: &str, arch: &str, os_release: &str) -> FormFillSupport {
    if platform != "darwin" || arch != "arm64" {
        return FormFillSupport {
            supported: false,
            reason: Some("Form fill needs a Mac with Apple silicon.".to_owned()),
        };
    }
    let Some(caps) = MACOS_RELEASE_RE.captures(os_release) else {
        return FormFillSupport { supported: false, reason: Some("Could not verify the macOS version.".to_owned()) };
    };
    // `Number(...)` semantics: an overlong digit run is a huge number, never a parse failure.
    let major: f64 = caps[1].parse().unwrap_or(f64::INFINITY);
    let minor: f64 = caps[2].parse().unwrap_or(f64::INFINITY);
    if major < 14.0 || (major == 14.0 && minor < 4.0) {
        return FormFillSupport { supported: false, reason: Some("Form fill needs macOS 14.4 or later.".to_owned()) };
    }
    FormFillSupport { supported: true, reason: None }
}

/// `isFormFillSupported()` with no overrides: the running host's platform, architecture, and
/// macOS product version.
#[must_use]
pub fn host_form_fill_support() -> FormFillSupport {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    if platform != "darwin" || arch != "arm64" {
        return is_form_fill_supported(platform, arch, "");
    }
    is_form_fill_supported(platform, arch, host_macos_product_version())
}

fn host_macos_product_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .unwrap_or_default()
    })
}

/// Absolute path to the `.mlpackage` inside `root` (`formFillPackagePath`).
#[must_use]
pub fn form_fill_package_path(root: &Path) -> PathBuf {
    root.join(FORM_FILL_MODEL_PACKAGE_DIR)
}

/// Verifies a staged or installed package against `files` (`verifyFormFillPackage`).
/// Returns `None` when valid, or `Some(reason)` on failure.
#[must_use]
pub fn verify_form_fill_package(root: &Path, files: &[FormFillArtifactFile]) -> Option<String> {
    let root_meta = match fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(_) => return Some("The model directory is unreadable.".to_owned()),
    };
    if root_meta.file_type().is_symlink() {
        return Some("The model package must not contain links.".to_owned());
    }
    if !root_meta.is_dir() {
        return Some("The model directory is unreadable.".to_owned());
    }
    let mut relative_paths: Vec<String> = Vec::new();
    let mut entry_count: usize = 0;

    fn walk(root: &Path, dir: &Path, entry_count: &mut usize, out: &mut Vec<String>) -> Result<(), &'static str> {
        let entries = fs::read_dir(dir).map_err(|_| "unreadable")?;
        for entry in entries {
            let entry = entry.map_err(|_| "unreadable")?;
            *entry_count += 1;
            if *entry_count > FORM_FILL_MAX_FILE_COUNT {
                return Err("too_many");
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|_| "unreadable")?;
            let rel = path.strip_prefix(root).map_err(|_| "unreadable")?.to_string_lossy().replace('\\', "/");
            if meta.file_type().is_symlink() {
                out.push(format!("symlink:{rel}"));
            } else if meta.is_dir() {
                walk(root, &path, entry_count, out)?;
            } else if meta.is_file() {
                out.push(rel);
            } else {
                out.push(format!("special:{rel}"));
            }
        }
        Ok(())
    }

    match walk(root, root, &mut entry_count, &mut relative_paths) {
        Ok(()) => {}
        Err("too_many") => return Some("The model contains too many files.".to_owned()),
        Err(_) => return Some("The model directory is unreadable.".to_owned()),
    }
    if entry_count > FORM_FILL_MAX_FILE_COUNT {
        return Some("The model contains too many files.".to_owned());
    }
    for rel in &relative_paths {
        if rel.starts_with("symlink:") {
            return Some("The model package must not contain links.".to_owned());
        }
        if rel.starts_with("special:") {
            return Some("The model package contains an unexpected entry.".to_owned());
        }
        if !is_allowed_artifact_path(rel, files) {
            return Some("The model package contains an unexpected file.".to_owned());
        }
    }
    for file in files {
        let full = root.join(&file.path);
        let Ok(meta) = fs::metadata(&full) else {
            return Some(format!("The model file {} is missing.", file.path));
        };
        if !meta.is_file() {
            return Some(format!("The model file {} is not a regular file.", file.path));
        }
        if meta.len() != file.bytes {
            return Some(format!("The model file {} has an unexpected size.", file.path));
        }
        let Ok(bytes) = fs::read(&full) else {
            return Some("The model directory is unreadable.".to_owned());
        };
        let digest = Sha256::digest(&bytes);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if hex != file.sha256 {
            return Some(format!("The model file {} failed its checksum.", file.path));
        }
    }
    None
}

/// Chunked downloader trait so tests inject deterministic/loopback downloads without real network.
#[async_trait]
pub trait FormFillArtifactFetcher: Send + Sync {
    /// Downloads `url` and invokes `on_chunk` for each received byte slice.
    async fn fetch_chunks(
        &self,
        url: &str,
        cancel: CancellationToken,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> Result<(), String> + Send),
    ) -> Result<(), String>;
}

/// Boxed future returned by a [`RenameFn`].
pub type RenameFuture = Pin<Box<dyn Future<Output = std::io::Result<()>> + Send>>;

/// Rename seam (`deps.rename`, an async `fsp.rename`) used for the atomic publish swap.
pub type RenameFn = Arc<dyn Fn(PathBuf, PathBuf) -> RenameFuture + Send + Sync>;

/// Per-file download timeout (`AbortSignal.timeout(120_000)`).
const FORM_FILL_DOWNLOAD_FILE_TIMEOUT: Duration = Duration::from_millis(120_000);

/// Dependencies for [`FormFillArtifactStore`].
pub struct FormFillArtifactStoreDeps {
    /// Install root directory.
    pub root_dir: PathBuf,
    /// Optional status change observer.
    pub on_status_changed: Option<Arc<dyn Fn(FormFillArtifactStatus) + Send + Sync>>,
    /// Fetcher for manual downloads.
    pub fetcher: Option<Arc<dyn FormFillArtifactFetcher>>,
    /// Manifest files (defaults to [`form_fill_artifact_files`]).
    pub files: Option<Vec<FormFillArtifactFile>>,
    /// Platform support predicate (defaults to [`host_form_fill_support`]).
    pub supported: Option<Arc<dyn Fn() -> FormFillSupport + Send + Sync>>,
    /// Clock closure in milliseconds.
    pub now_ms: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Optional rename seam (defaults to `tokio::fs::rename`).
    pub rename: Option<RenameFn>,
}

struct StoreState {
    status: FormFillArtifactStatus,
    cancel: Option<CancellationToken>,
    in_flight: bool,
    in_flight_result: Option<Result<(), String>>,
    removing: bool,
    remove_result: Option<Result<(), String>>,
    lifecycle_version: u64,
}

/// State shared between the store and the futures its methods return.
struct StoreShared {
    root_dir: PathBuf,
    /// Expected total bytes: always the pinned manifest's total (`TOTAL_BYTES`).
    total_bytes: u64,
    on_status_changed: Option<Arc<dyn Fn(FormFillArtifactStatus) + Send + Sync>>,
    state: Mutex<StoreState>,
    download_done: Notify,
    remove_done: Notify,
}

impl StoreShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn compiled_dir(&self) -> PathBuf {
        PathBuf::from(format!("{}.compiled", self.root_dir.display()))
    }

    fn not_downloaded(&self) -> FormFillArtifactStatus {
        FormFillArtifactStatus {
            state: FormFillArtifactState::NotDownloaded,
            progress: 0.0,
            downloaded_bytes: 0,
            total_bytes: self.total_bytes,
            error: None,
        }
    }

    /// `setStatus`: while a removal runs every status reads as not-downloaded.
    fn set_status(&self, next: FormFillArtifactStatus) {
        let effective = {
            let mut s = self.lock();
            s.status = if s.removing { self.not_downloaded() } else { next };
            s.status.clone()
        };
        if let Some(cb) = &self.on_status_changed {
            cb(effective);
        }
    }
}

/// Manages on-device Form Fill model staging, verification, atomic publish, and removal
/// (`FormFillArtifactStore`).
pub struct FormFillArtifactStore {
    shared: Arc<StoreShared>,
    files: Vec<FormFillArtifactFile>,
    fetcher: Option<Arc<dyn FormFillArtifactFetcher>>,
    supported: Option<Arc<dyn Fn() -> FormFillSupport + Send + Sync>>,
    now_ms: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    rename: Option<RenameFn>,
}

impl FormFillArtifactStore {
    /// Creates a new artifact store.
    #[must_use]
    pub fn new(deps: FormFillArtifactStoreDeps) -> Self {
        let FormFillArtifactStoreDeps { root_dir, on_status_changed, fetcher, files, supported, now_ms, rename } = deps;
        let files = files.unwrap_or_else(form_fill_artifact_files);
        let total_bytes: u64 = form_fill_artifact_files().iter().map(|f| f.bytes).sum();
        let shared = Arc::new(StoreShared {
            root_dir,
            total_bytes,
            on_status_changed,
            state: Mutex::new(StoreState {
                status: FormFillArtifactStatus {
                    state: FormFillArtifactState::NotDownloaded,
                    progress: 0.0,
                    downloaded_bytes: 0,
                    total_bytes,
                    error: None,
                },
                cancel: None,
                in_flight: false,
                in_flight_result: None,
                removing: false,
                remove_result: None,
                lifecycle_version: 0,
            }),
            download_done: Notify::new(),
            remove_done: Notify::new(),
        });
        Self { shared, files, fetcher, supported, now_ms, rename }
    }

    /// Install root directory.
    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.shared.root_dir
    }

    /// Compiled cache directory sibling (`<rootDir>.compiled`).
    #[must_use]
    pub fn compiled_dir(&self) -> PathBuf {
        self.shared.compiled_dir()
    }

    /// Current status snapshot.
    #[must_use]
    pub fn status(&self) -> FormFillArtifactStatus {
        self.shared.lock().status.clone()
    }

    fn check_support(&self) -> FormFillSupport {
        if let Some(f) = &self.supported { f() } else { host_form_fill_support() }
    }

    /// Refreshes status from disk without touching the network (`refresh`).
    ///
    /// Like the TypeScript method, the support check, lifecycle snapshot, and package
    /// verification run when this is called; the returned future only discards the result
    /// when a removal or download started in between.
    pub fn refresh(&self) -> impl Future<Output = FormFillArtifactStatus> + Send + use<> {
        let shared = Arc::clone(&self.shared);
        let support = self.check_support();
        let pending: Option<(u64, Option<String>)> = if support.supported {
            let version = {
                let s = shared.lock();
                if s.in_flight || s.removing { None } else { Some(s.lifecycle_version) }
            };
            version.map(|v| (v, verify_form_fill_package(&shared.root_dir, &self.files)))
        } else {
            shared.set_status(FormFillArtifactStatus {
                state: FormFillArtifactState::Unsupported,
                progress: 0.0,
                downloaded_bytes: 0,
                total_bytes: shared.total_bytes,
                error: support.reason,
            });
            None
        };
        async move {
            let Some((version, failure)) = pending else {
                return shared.lock().status.clone();
            };
            if shared.lock().lifecycle_version != version {
                return shared.lock().status.clone();
            }
            let ok = failure.is_none();
            shared.set_status(FormFillArtifactStatus {
                state: if ok { FormFillArtifactState::Ready } else { FormFillArtifactState::NotDownloaded },
                progress: if ok { 1.0 } else { 0.0 },
                downloaded_bytes: if ok { shared.total_bytes } else { 0 },
                total_bytes: shared.total_bytes,
                error: None,
            });
            shared.lock().status.clone()
        }
    }

    /// Downloads the pinned manifest into a staging tree, verifies every file's size and
    /// SHA-256, then atomically swaps it into place (`download`). Never mutates a working
    /// install when any part fails.
    pub async fn download(&self) -> Result<(), String> {
        let (wait_existing, token) = {
            let mut s = self.shared.lock();
            if s.removing {
                return Err("Model removal is in progress.".to_owned());
            }
            if s.in_flight {
                (true, CancellationToken::new())
            } else {
                let support = self.check_support();
                if !support.supported {
                    let reason = support.reason.clone().unwrap_or_default();
                    let mut next = s.status.clone();
                    next.state = FormFillArtifactState::Unsupported;
                    next.error = support.reason;
                    drop(s);
                    self.shared.set_status(next);
                    return Err(reason);
                }
                s.lifecycle_version += 1;
                let token = CancellationToken::new();
                s.cancel = Some(token.clone());
                s.in_flight = true;
                s.in_flight_result = None;
                (false, token)
            }
        };

        if wait_existing {
            loop {
                let notified = self.shared.download_done.notified();
                {
                    let s = self.shared.lock();
                    if !s.in_flight {
                        return s.in_flight_result.clone().unwrap_or(Ok(()));
                    }
                }
                notified.await;
            }
        }

        let now_val = self.now_ms.as_ref().map_or_else(now_epoch_ms, |f| f());
        let staging = PathBuf::from(format!("{}.staging-{now_val}", self.shared.root_dir.display()));
        self.shared.set_status(FormFillArtifactStatus {
            state: FormFillArtifactState::Downloading,
            progress: 0.0,
            downloaded_bytes: 0,
            total_bytes: self.shared.total_bytes,
            error: None,
        });

        let result = self.do_download(&staging, now_val, token.clone()).await;
        let final_res = match result {
            Ok(()) => Ok(()),
            Err(err) => {
                let cancelled = token.is_cancelled();
                let total_bytes = self.shared.total_bytes;
                self.shared.set_status(FormFillArtifactStatus {
                    state: if cancelled { FormFillArtifactState::NotDownloaded } else { FormFillArtifactState::Error },
                    progress: 0.0,
                    downloaded_bytes: 0,
                    total_bytes,
                    error: if cancelled { None } else { Some(format!("Model download failed: {err}")) },
                });
                if cancelled { Ok(()) } else { Err(err) }
            }
        };
        drop(tokio::fs::remove_dir_all(&staging).await);
        {
            let mut s = self.shared.lock();
            s.cancel = None;
            s.in_flight = false;
            s.in_flight_result = Some(final_res.clone());
        }
        self.shared.download_done.notify_waiters();
        final_res
    }

    async fn do_download(&self, staging: &Path, now_val: u64, cancel: CancellationToken) -> Result<(), String> {
        let total_bytes = self.shared.total_bytes;
        if total_bytes > FORM_FILL_MAX_TOTAL_BYTES {
            return Err("The pinned model manifest exceeds the download byte limit.".to_owned());
        }
        let Some(fetcher) = self.fetcher.as_ref() else {
            return Err("No model download transport is configured.".to_owned());
        };
        let cancelled = || "Download cancelled.".to_owned();
        let mut downloaded: u64 = 0;
        for file in &self.files {
            let dest = staging.join(&file.path);
            let max_bytes = file.bytes.min(FORM_FILL_MAX_FILE_BYTES);
            let file_cancel = cancel.child_token();
            let mut received: u64 = 0;
            let mut buf: Vec<u8> = Vec::new();
            let shared = &self.shared;
            let mut on_chunk = |chunk: &[u8]| -> Result<(), String> {
                if file_cancel.is_cancelled() {
                    return Err(cancelled());
                }
                received = received.saturating_add(chunk.len() as u64);
                if received > max_bytes {
                    return Err("The download exceeded its size limit.".to_owned());
                }
                buf.extend_from_slice(chunk);
                shared.set_status(FormFillArtifactStatus {
                    state: FormFillArtifactState::Downloading,
                    progress: ((downloaded + received) as f64 / total_bytes as f64).min(1.0),
                    downloaded_bytes: downloaded + received,
                    total_bytes,
                    error: None,
                });
                Ok(())
            };
            let url = form_fill_artifact_url(&file.path);
            let fetched = tokio::time::timeout(
                FORM_FILL_DOWNLOAD_FILE_TIMEOUT,
                fetcher.fetch_chunks(&url, file_cancel.clone(), &mut on_chunk),
            )
            .await;
            match fetched {
                Ok(res) => res?,
                Err(_) => {
                    file_cancel.cancel();
                    return Err("The download timed out.".to_owned());
                }
            }
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
            }
            write_new_file(&dest, &buf).await.map_err(|e| e.to_string())?;
            downloaded = downloaded.saturating_add(file.bytes);
            if downloaded > FORM_FILL_MAX_TOTAL_BYTES {
                return Err("The model download exceeded the byte limit.".to_owned());
            }
        }

        let mut prep = self.status();
        prep.state = FormFillArtifactState::Preparing;
        prep.progress = 1.0;
        self.shared.set_status(prep);

        if let Some(failure) = verify_form_fill_package(staging, &self.files) {
            return Err(format!("Downloaded model is invalid: {failure}"));
        }
        if cancel.is_cancelled() {
            return Err(cancelled());
        }

        let root = self.shared.root_dir.clone();
        let backup = PathBuf::from(format!("{}.previous-{now_val}", root.display()));
        let mut moved_old = false;
        if root.exists() {
            self.rename_path(root.clone(), backup.clone()).await.map_err(|e| e.to_string())?;
            moved_old = true;
        }
        let published = if cancel.is_cancelled() {
            Err(cancelled())
        } else {
            self.rename_path(staging.to_path_buf(), root.clone()).await.map_err(|e| e.to_string())
        };
        if let Err(err) = published {
            if moved_old {
                drop(self.rename_path(backup, root).await);
            }
            return Err(err);
        }
        if moved_old {
            drop(tokio::fs::remove_dir_all(&backup).await);
        }
        self.shared.set_status(FormFillArtifactStatus {
            state: FormFillArtifactState::Ready,
            progress: 1.0,
            downloaded_bytes: total_bytes,
            total_bytes,
            error: None,
        });
        Ok(())
    }

    async fn rename_path(&self, from: PathBuf, to: PathBuf) -> std::io::Result<()> {
        if let Some(rename) = &self.rename { rename(from, to).await } else { tokio::fs::rename(from, to).await }
    }

    /// Cancels an active download if one is running.
    pub fn cancel(&self) -> bool {
        let token = self.shared.lock().cancel.clone();
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Cancels any active download, hides readiness immediately, then (in the returned future)
    /// waits for the download to settle, runs `before_delete`, and deletes the installed and
    /// compiled trees (`remove`). A second call while a removal runs joins the first.
    ///
    /// As in TypeScript, the cancellation and the not-downloaded status happen when this is
    /// called, not when the returned future is first polled.
    pub fn remove<F, Fut>(&self, before_delete: Option<F>) -> impl Future<Output = Result<(), String>> + use<F, Fut>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        let shared = Arc::clone(&self.shared);
        let joining = {
            let mut s = shared.lock();
            if s.removing {
                true
            } else {
                s.lifecycle_version += 1;
                if let Some(token) = &s.cancel {
                    token.cancel();
                }
                false
            }
        };
        if !joining {
            shared.set_status(shared.not_downloaded());
            let mut s = shared.lock();
            s.removing = true;
            s.remove_result = None;
        }
        async move {
            if joining {
                loop {
                    let notified = shared.remove_done.notified();
                    {
                        let s = shared.lock();
                        if !s.removing {
                            return s.remove_result.clone().unwrap_or(Ok(()));
                        }
                    }
                    notified.await;
                }
            }
            loop {
                let notified = shared.download_done.notified();
                if !shared.lock().in_flight {
                    break;
                }
                notified.await;
            }
            let res = async {
                if let Some(hook) = before_delete {
                    hook().await?;
                }
                rm_force(&shared.root_dir).await?;
                rm_force(&shared.compiled_dir()).await?;
                shared.set_status(shared.not_downloaded());
                Ok(())
            }
            .await;
            {
                let mut s = shared.lock();
                s.removing = false;
                s.remove_result = Some(res.clone());
            }
            shared.remove_done.notify_waiters();
            res
        }
    }
}

/// `fsp.rm(path, { recursive: true, force: true })`: a missing path is fine, any other
/// failure rejects.
async fn rm_force(path: &Path) -> Result<(), String> {
    let removed = match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(path).await,
        Ok(_) => tokio::fs::remove_file(path).await,
        Err(error) => Err(error),
    };
    match removed {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// `fsp.open(destination, "wx", 0o600)` + write + sync.
async fn write_new_file(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(dest).await?;
    file.write_all(bytes).await?;
    file.sync_all().await
}

fn now_epoch_ms() -> u64 {
    u64::try_from(aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())).unwrap_or(0)
}
