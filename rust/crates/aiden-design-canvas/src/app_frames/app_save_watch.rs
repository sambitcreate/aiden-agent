//! File-save watcher for running design apps and component boards
//! (`main/services/design-canvas/app-frames/app-save-watch.ts`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use aiden_design_core::app_saved::{DesignAppSaved, DesignAppSavedLimits, DesignAppSavedOwn};
use aiden_design_core::design_app::{DesignAppPhase, DesignAppStatus};
use aiden_design_core::page_text::page_text_str;
use aiden_json::Value;

use crate::app_frames::support::{BoxFuture, DesignBoardStatus, TimerHandle, TimerScheduler, TokioTimerScheduler};
use crate::app_server_b::mock_app_core::{alias_path_shape_refused, alias_target_refused};

/// Limits for [`DesignAppSaveWatcher`].
pub struct AppSaveWatchLimits;

impl AppSaveWatchLimits {
    /// Debounce quiet period after the last file event.
    pub const QUIET_MS: u64 = 300;
    /// Maximum burst duration from first event before forcing flush.
    pub const CAP_MS: u64 = 2000;
    /// Maximum per-folder inotify watches on Linux.
    pub const FOLDERS: usize = 2000;
    /// Maximum directory walk depth on Linux.
    pub const DEPTH: usize = 12;
    /// Maximum aliases read from `aiden.mock.json`.
    pub const ALIASES: usize = 20;
    /// Window during which Aiden's own writes match a burst.
    pub const OWN_WRITE_MS: i64 = 3000;
    /// Maximum bytes read from `aiden.mock.json`.
    pub const MOCK_BYTES: u64 = 65_536;
}

/// Folder names never watched or reported (S150).
pub const APP_SAVE_EXCLUDED_NAMES: [&str; 6] = ["node_modules", "dist", "build", "out", "coverage", "storybook-static"];

/// Linux pin error codes indicating a lost race with the folder's own deletion or replacement.
pub const PIN_RACE_CODES: [&str; 3] = ["ENOENT", "ENOTDIR", "ELOOP"];

/// Whether a workspace-relative path is excluded from save watching/reporting (S150, 6a m5/m-D).
pub fn app_save_excluded(relative_path: &str) -> bool {
    let segments: Vec<&str> = relative_path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    for (i, segment) in segments.iter().enumerate() {
        if *segment == ".aiden" && segments.get(i + 1) == Some(&"canvas") {
            continue;
        }
        if segment.starts_with('.')
            || segment.eq_ignore_ascii_case("node_modules")
            || APP_SAVE_EXCLUDED_NAMES.contains(segment)
        {
            return true;
        }
    }
    let name = segments.last().copied().unwrap_or("");
    name.ends_with('~') || name.starts_with('#') || name == "4913"
}

/// Normalize an error code string to `^[A-Z0-9_]{1,24}$` or `"error"`.
pub fn code_of(code: Option<&str>) -> String {
    let Some(c) = code else {
        return "error".to_owned();
    };
    if !c.is_empty() && c.len() <= 24 && c.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
        c.to_owned()
    } else {
        "error".to_owned()
    }
}

/// Map a `std::io::Error` to its POSIX errno code name where known.
pub fn io_error_code(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::NotFound => return "ENOENT".to_owned(),
        std::io::ErrorKind::PermissionDenied => return "EACCES".to_owned(),
        std::io::ErrorKind::NotADirectory => return "ENOTDIR".to_owned(),
        _ => {}
    }
    if let Some(raw) = err.raw_os_error() {
        #[cfg(target_os = "macos")]
        match raw {
            2 => return "ENOENT".to_owned(),
            13 => return "EACCES".to_owned(),
            20 => return "ENOTDIR".to_owned(),
            23 => return "ENFILE".to_owned(),
            24 => return "EMFILE".to_owned(),
            28 => return "ENOSPC".to_owned(),
            62 => return "ELOOP".to_owned(),
            _ => {}
        }
        #[cfg(target_os = "linux")]
        match raw {
            2 => return "ENOENT".to_owned(),
            13 => return "EACCES".to_owned(),
            20 => return "ENOTDIR".to_owned(),
            23 => return "ENFILE".to_owned(),
            24 => return "EMFILE".to_owned(),
            28 => return "ENOSPC".to_owned(),
            40 => return "ELOOP".to_owned(),
            _ => {}
        }
    }
    "error".to_owned()
}

/// One watched root: its absolute folder path and workspace-relative POSIX path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRoot {
    /// Absolute real path.
    pub absolute: PathBuf,
    /// Workspace-relative POSIX path (`"."` for workspace root).
    pub relative: String,
}

/// Refusal reason when a folder fails confinement (S151, S314).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfineRefusal {
    /// Short refusal code.
    pub refused: String,
    /// Whether this is a config-level refusal (an alias may be skipped; an app root never is).
    pub config: bool,
}

/// Check that `relative` under `workspace_real` has valid shape, no symlink segments, is a directory,
/// and canonicalizes back to itself (S151).
pub async fn confined_folder(workspace_real: &Path, relative: &str) -> Result<WatchRoot, ConfineRefusal> {
    if relative != "." && alias_path_shape_refused(Some(relative)) {
        return Err(ConfineRefusal { refused: "shape".to_owned(), config: true });
    }
    let segments: Vec<&str> = if relative == "." { Vec::new() } else { relative.split('/').collect() };
    let mut current = workspace_real.to_path_buf();
    for segment in &segments {
        if *segment == "." || *segment == ".." {
            return Err(ConfineRefusal { refused: "shape".to_owned(), config: true });
        }
        current.push(segment);
        match tokio::fs::symlink_metadata(&current).await {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ConfineRefusal { refused: "link".to_owned(), config: true });
                }
                if !meta.is_dir() {
                    return Err(ConfineRefusal { refused: "not-folder".to_owned(), config: true });
                }
            }
            Err(err) => {
                let code = io_error_code(&err);
                let config = matches!(code.as_str(), "ENOENT" | "ENOTDIR");
                return Err(ConfineRefusal { refused: code, config });
            }
        }
    }
    match tokio::fs::canonicalize(&current).await {
        Ok(real) if real == current => Ok(WatchRoot {
            absolute: current,
            relative: if relative == "." { ".".to_owned() } else { segments.join("/") },
        }),
        Ok(_) => Err(ConfineRefusal { refused: "moved".to_owned(), config: true }),
        Err(err) => {
            let code = io_error_code(&err);
            let config = matches!(code.as_str(), "ENOENT" | "ENOTDIR");
            Err(ConfineRefusal { refused: code, config })
        }
    }
}

fn read_mock_aliases_sync(app_root_absolute: &Path) -> Vec<String> {
    let expected = app_root_absolute.join("aiden.mock.json");
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
        let nonblock = rustix::fs::OFlags::NONBLOCK.bits() as i32;
        opts.custom_flags(O_NOFOLLOW_ANY | nonblock);
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32;
        opts.custom_flags(flags);
    }

    let Ok(mut file) = opts.open(&expected) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > AppSaveWatchLimits::MOCK_BYTES {
        return Vec::new();
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let fd_path = format!("/proc/self/fd/{}", file.as_raw_fd());
        let Ok(real) = std::fs::canonicalize(fd_path) else {
            return Vec::new();
        };
        if real != expected {
            return Vec::new();
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let Ok(real) = std::fs::canonicalize(&expected) else {
            return Vec::new();
        };
        if real != expected {
            return Vec::new();
        }
    }

    let cap = AppSaveWatchLimits::MOCK_BYTES + 1;
    let mut buf = Vec::new();
    if (&mut file).take(cap).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    if (buf.len() as u64) > AppSaveWatchLimits::MOCK_BYTES {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let Ok(data) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(aliases) = data.as_object().and_then(|o| o.get("aliases")).and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (_, val) in aliases.iter().take(AppSaveWatchLimits::ALIASES) {
        if alias_path_shape_refused(val.as_str()) {
            continue;
        }
        let Some(s) = val.as_str() else {
            continue;
        };
        if alias_target_refused(s) {
            continue;
        }
        if !out.iter().any(|existing| existing == s) {
            out.push(s.to_owned());
        }
    }
    out
}

/// Read validated workspace-relative alias folders from `aiden.mock.json` as hostile input (S174).
pub async fn read_mock_aliases(app_root_absolute: &Path) -> Vec<String> {
    let dir = app_root_absolute.to_path_buf();
    tokio::task::spawn_blocking(move || read_mock_aliases_sync(&dir)).await.unwrap_or_default()
}

/// Directory entry yielded by the watch walker's directory lister.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryEntry {
    /// Entry basename.
    pub name: String,
    /// True if entry is a directory.
    pub is_directory: bool,
    /// True if entry is a symbolic link.
    pub is_symbolic_link: bool,
}

/// A folder held open without following links (Linux `/proc/self/fd/N`).
pub struct PinnedFolder {
    /// Path used for watching and listing (`/proc/self/fd/N` on Linux).
    pub watch_path: PathBuf,
    /// Real path resolved from the open handle.
    pub real: PathBuf,
    /// Optional cleanup hook (e.g. closing the underlying file descriptor).
    pub close: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for PinnedFolder {
    fn drop(&mut self) {
        if let Some(close) = self.close.take() {
            close();
        }
    }
}

/// Linux folder pin: opens `folder` with `O_RDONLY | O_DIRECTORY | O_NOFOLLOW` and resolves `/proc/self/fd/N`.
#[cfg(target_os = "linux")]
pub async fn linux_pin_folder(folder: &Path) -> Result<PinnedFolder, String> {
    let target = folder.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let flags = (rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW).bits() as i32;

        let file =
            std::fs::OpenOptions::new().read(true).custom_flags(flags).open(&target).map_err(|e| io_error_code(&e))?;
        let watch_path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let real = std::fs::read_link(&watch_path).map_err(|e| io_error_code(&e))?;
        Ok(PinnedFolder {
            watch_path,
            real,
            close: Some(Box::new(move || {
                drop(file);
            })),
        })
    })
    .await
    .map_err(|_| "error".to_owned())?
}

/// Non-Linux stub for `linux_pin_folder` (returns `ENOSYS`).
#[cfg(not(target_os = "linux"))]
pub async fn linux_pin_folder(_folder: &Path) -> Result<PinnedFolder, String> {
    Err("ENOSYS".to_owned())
}

/// Options passed to a [`WatchFn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchOptions {
    /// Recursive watch (macOS / Windows).
    pub recursive: bool,
    /// Persistent flag (always `false`).
    pub persistent: bool,
}

/// Event callback passed to [`WatchFn`]: `(event_kind, optional_filename)`.
pub type WatchEventCallback = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;
/// Error callback registered on a [`WatchHandle`]: `(error_code)`.
pub type WatchErrorCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Active directory watcher handle.
pub trait WatchHandle: Send + Sync {
    /// Close the watch handle.
    fn close(&self);
    /// Register an error listener.
    fn on_error(&self, listener: WatchErrorCallback);
}

/// Factory function opening a watch on `folder`.
pub type WatchFn =
    Arc<dyn Fn(&Path, WatchOptions, WatchEventCallback) -> Result<Arc<dyn WatchHandle>, String> + Send + Sync>;

struct NativeWatch(Arc<dyn crate::canvas_store::watch::WatchHandle>);

impl WatchHandle for NativeWatch {
    fn close(&self) {
        self.0.close();
    }
    /// The native backend reports an error as a change with no name, which counts as a save.
    fn on_error(&self, _listener: WatchErrorCallback) {}
}

/// The platform's own folder watcher (`fs.watch`). Call it on the runtime the timers run on.
pub fn native_app_save_watch() -> WatchFn {
    let backend = crate::canvas_store::watch::default_native_watch_backend();
    Arc::new(move |folder, options, listener| {
        let runtime = tokio::runtime::Handle::try_current().ok();
        let handle = backend(
            folder,
            crate::canvas_store::watch::WatchFolderOptions {
                recursive: options.recursive,
                persistent: options.persistent,
            },
            Arc::new(move |event, name| {
                // The watcher's own thread has no runtime for the burst's timers.
                let _entered = runtime.as_ref().map(tokio::runtime::Handle::enter);
                listener(event, name);
            }),
        )?;
        Ok(Arc::new(NativeWatch(handle)) as Arc<dyn WatchHandle>)
    })
}

/// Directory listing function seam.
pub type ListDirectoryFn = Arc<dyn Fn(&Path) -> BoxFuture<'static, Result<Vec<DirectoryEntry>, String>> + Send + Sync>;

/// Linux folder-pinning function seam.
pub type PinFolderFn = Arc<dyn Fn(&Path) -> BoxFuture<'static, Result<PinnedFolder, String>> + Send + Sync>;

/// Notification emitted when an app's save watch gives up for the current run (S312).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveWatchStopped {
    /// Workspace id.
    pub workspace_id: String,
    /// App root.
    pub app_root: String,
    /// Run's `since` timestamp.
    pub since: u64,
}

/// Workspace root lookup seam for [`DesignAppSaveWatcherDeps`].
pub type WorkspaceRootFn = Arc<dyn Fn(&str) -> BoxFuture<'static, Option<PathBuf>> + Send + Sync>;
/// Mock aliases reader seam for [`DesignAppSaveWatcherDeps`].
pub type ReadMockAliasesFn = Arc<dyn Fn(&Path) -> BoxFuture<'static, Vec<String>> + Send + Sync>;

/// Dependencies for [`DesignAppSaveWatcher`].
pub struct DesignAppSaveWatcherDeps {
    /// Target platform (`"darwin"`, `"win32"`, `"linux"`).
    pub platform: String,
    /// Watch factory.
    pub watch: WatchFn,
    /// Optional directory lister override (defaults to `tokio::fs::read_dir`).
    pub list_directory: Option<ListDirectoryFn>,
    /// Optional Linux folder pinner override.
    pub pin_folder: Option<PinFolderFn>,
    /// Workspace root lookup.
    pub workspace_root: WorkspaceRootFn,
    /// Mock aliases reader (`aiden.mock.json`).
    pub read_mock_aliases: ReadMockAliasesFn,
    /// Callback when a debounced save burst flushes.
    pub on_saved: Arc<dyn Fn(DesignAppSaved) + Send + Sync>,
    /// Optional callback when a watch gives up for its current run.
    pub on_stopped: Option<Arc<dyn Fn(SaveWatchStopped) + Send + Sync>>,
    /// Logger receiving one short code (`save-watch-<code>`).
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
    /// Live-frames feature flag reader.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Clock seam.
    pub clock: Option<Arc<dyn Clock>>,
    /// Timer scheduler seam.
    pub scheduler: Option<Arc<dyn TimerScheduler>>,
}

struct FolderWatch {
    handle: Arc<dyn WatchHandle>,
}

struct Burst {
    first: i64,
    paths: Vec<String>,
    quiet: Option<Box<dyn TimerHandle>>,
    cap: Option<Box<dyn TimerHandle>>,
}

struct AppWatch {
    workspace_id: String,
    app_root: String,
    generation: u64,
    since: u64,
    roots: Vec<WatchRoot>,
    folders: HashMap<PathBuf, FolderWatch>,
    burst: Option<Burst>,
    /// Whether all its folders are open.
    opened: bool,
    closed: bool,
    logged: bool,
}

/// A placed watch whose folders are still to open.
struct OpeningWatch {
    key: String,
    workspace_id: String,
    app_root: String,
    mock: bool,
    canvas_setup: bool,
    generation: u64,
    watch: Arc<Mutex<AppWatch>>,
}

struct OwnWrite {
    workspace_id: String,
    path: String,
    at: i64,
}

#[derive(Clone, Copy)]
struct RunningAppMeta {
    mock: bool,
    since: u64,
}

#[derive(Clone, Copy)]
struct RunningBoardMeta {
    since: u64,
}

#[derive(Default)]
struct WatcherState {
    apps: HashMap<String, Arc<Mutex<AppWatch>>>,
    phases: HashMap<String, DesignAppPhase>,
    running_apps: HashMap<String, RunningAppMeta>,
    running_boards: HashMap<String, RunningBoardMeta>,
    generations: HashMap<String, u64>,
    off: HashMap<String, SaveWatchStopped>,
    own_writes: VecDeque<OwnWrite>,
}

/// Watches running design apps' and component boards' source folders for saves.
#[derive(Clone)]
pub struct DesignAppSaveWatcher {
    deps: Arc<DesignAppSaveWatcherDeps>,
    list_directory: ListDirectoryFn,
    pin_folder: Option<PinFolderFn>,
    clock: Arc<dyn Clock>,
    scheduler: Arc<dyn TimerScheduler>,
    state: Arc<Mutex<WatcherState>>,
}

fn key_of(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\0{app_root}")
}

fn join_relative(base: &str, rest: &str) -> String {
    if base == "." || base.is_empty() {
        rest.to_owned()
    } else if rest.is_empty() {
        base.to_owned()
    } else {
        format!("{base}/{rest}")
    }
}

fn is_inside_relative(parent: &str, child: &str) -> bool {
    parent == "." || child == parent || child.starts_with(&format!("{parent}/"))
}

fn default_list_directory(folder: &Path) -> BoxFuture<'static, Result<Vec<DirectoryEntry>, String>> {
    let dir = folder.to_path_buf();
    Box::pin(async move {
        let mut rd = tokio::fs::read_dir(&dir).await.map_err(|e| io_error_code(&e))?;
        let mut out = Vec::new();
        while let Some(entry) = rd.next_entry().await.map_err(|e| io_error_code(&e))? {
            let ft = entry.file_type().await.map_err(|e| io_error_code(&e))?;
            if let Some(name) = entry.file_name().to_str() {
                out.push(DirectoryEntry {
                    name: name.to_owned(),
                    is_directory: ft.is_dir(),
                    is_symbolic_link: ft.is_symlink(),
                });
            }
        }
        Ok(out)
    })
}

impl DesignAppSaveWatcher {
    /// Create a new [`DesignAppSaveWatcher`].
    pub fn new(deps: DesignAppSaveWatcherDeps) -> Self {
        let list_directory = deps.list_directory.clone().unwrap_or_else(|| Arc::new(default_list_directory));
        let pin_folder = deps.pin_folder.clone().or_else(|| {
            if deps.platform == "linux" {
                Some(Arc::new(|p: &Path| {
                    let owned = p.to_path_buf();
                    Box::pin(async move { linux_pin_folder(&owned).await }) as BoxFuture<'static, _>
                }))
            } else {
                None
            }
        });
        let clock = deps.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        let scheduler = deps.scheduler.clone().unwrap_or_else(|| Arc::new(TokioTimerScheduler));
        Self {
            deps: Arc::new(deps),
            list_directory,
            pin_folder,
            clock,
            scheduler,
            state: Arc::new(Mutex::new(WatcherState::default())),
        }
    }

    /// Feed an app status snapshot. What it says holds when this returns, so snapshots count in the
    /// order they were fed; the future only opens the folders, and may run whenever it gets to.
    pub fn sync(&self, workspace_id: &str, apps: &[DesignAppStatus]) -> BoxFuture<'static, ()> {
        if !(self.deps.enabled)() {
            self.forget_workspace(workspace_id);
            return Box::pin(std::future::ready(()));
        }
        let reopened: HashSet<String> = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let mut reopened = HashSet::new();
            let mut seen = HashSet::new();
            for app in apps {
                let key = key_of(workspace_id, &app.app_root);
                seen.insert(key.clone());
                let before = st.phases.get(&key).copied();
                st.phases.insert(key.clone(), app.phase);
                if app.phase != DesignAppPhase::Running {
                    st.running_apps.remove(&key);
                    continue;
                }
                st.running_apps.insert(key.clone(), RunningAppMeta { mock: app.mock == Some(true), since: app.since });
                if before != Some(DesignAppPhase::Running) {
                    reopened.insert(key);
                }
            }
            let prefix = format!("{workspace_id}\0");
            let gone: Vec<String> =
                st.phases.keys().filter(|k| k.starts_with(&prefix) && !seen.contains(*k)).cloned().collect();
            for key in gone {
                st.phases.remove(&key);
                st.running_apps.remove(&key);
            }
            reopened
        };
        self.reconcile(workspace_id, &reopened)
    }

    /// Feed a component board status snapshot (6a), in order like [`Self::sync`].
    pub fn sync_boards(&self, workspace_id: &str, boards: &[DesignBoardStatus]) -> BoxFuture<'static, ()> {
        if !(self.deps.enabled)() {
            self.forget_workspace(workspace_id);
            return Box::pin(std::future::ready(()));
        }
        let reopened: HashSet<String> = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let mut reopened = HashSet::new();
            let mut seen = HashSet::new();
            for board in boards {
                let key = key_of(workspace_id, &board.app_root);
                seen.insert(key.clone());
                let was_running = st.running_boards.contains_key(&key);
                if board.phase != DesignAppPhase::Running {
                    st.running_boards.remove(&key);
                    continue;
                }
                st.running_boards.insert(key.clone(), RunningBoardMeta { since: board.since });
                if !was_running {
                    reopened.insert(key);
                }
            }
            let prefix = format!("{workspace_id}\0");
            let gone: Vec<String> =
                st.running_boards.keys().filter(|k| k.starts_with(&prefix) && !seen.contains(*k)).cloned().collect();
            for key in gone {
                st.running_boards.remove(&key);
            }
            reopened
        };
        self.reconcile(workspace_id, &reopened)
    }

    /// Closes the watches of what stopped and puts one in place for what runs without one.
    fn reconcile(&self, workspace_id: &str, reopened_keys: &HashSet<String>) -> BoxFuture<'static, ()> {
        let to_open: Vec<OpeningWatch> = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let prefix = format!("{workspace_id}\0");
            let mut active_keys = HashSet::new();
            for k in st.running_apps.keys() {
                if k.starts_with(&prefix) {
                    active_keys.insert(k.clone());
                }
            }
            for k in st.running_boards.keys() {
                if k.starts_with(&prefix) {
                    active_keys.insert(k.clone());
                }
            }
            let mut opens = Vec::new();
            let mut close_apps: Vec<Arc<Mutex<AppWatch>>> = Vec::new();
            for key in &active_keys {
                let app_info = st.running_apps.get(key).copied();
                let board_info = st.running_boards.get(key).copied();
                let app_root = key[prefix.len()..].to_owned();
                let mock = app_info.is_some_and(|a| a.mock);
                let since = app_info.map(|a| a.since).or_else(|| board_info.map(|b| b.since)).unwrap_or(0);
                let has_open = st.apps.contains_key(key);
                if !has_open || reopened_keys.contains(key) {
                    if let Some(old) = Self::close_locked(&mut st, key) {
                        close_apps.push(old);
                    }
                    let canvas_setup = board_info.is_some();
                    opens.push(Self::place_locked(&mut st, workspace_id, app_root, mock, since, canvas_setup));
                }
            }
            let stale_keys: Vec<String> =
                st.apps.keys().filter(|k| k.starts_with(&prefix) && !active_keys.contains(*k)).cloned().collect();
            for key in stale_keys {
                if let Some(old) = Self::close_locked(&mut st, &key) {
                    close_apps.push(old);
                }
            }
            drop(st);
            for app in close_apps {
                Self::shut(&app);
            }
            opens
        };

        let watcher = self.clone();
        Box::pin(async move {
            // A folder that is slow to open holds up no other app's.
            let mut opened = tokio::task::JoinSet::new();
            for opening in to_open {
                let watcher = watcher.clone();
                opened.spawn(async move { watcher.open(opening).await });
            }
            while opened.join_next().await.is_some() {}
        })
    }

    /// Record an Aiden-initiated file write so matching bursts include `own: { name, count }`.
    pub fn note_own_write(&self, workspace_id: &str, relative_path: &str) {
        let at = self.clock.now_ms();
        let mut st = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        Self::prune_own_writes_locked(&mut st, at);
        st.own_writes.push_back(OwnWrite {
            workspace_id: workspace_id.to_owned(),
            path: relative_path.replace('\\', "/"),
            at,
        });
    }

    /// Close all watches and forget state for `workspace_id`.
    pub fn forget_workspace(&self, workspace_id: &str) {
        let to_shut: Vec<Arc<Mutex<AppWatch>>> = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let prefix = format!("{workspace_id}\0");
            st.phases.retain(|k, _| !k.starts_with(&prefix));
            st.running_apps.retain(|k, _| !k.starts_with(&prefix));
            st.running_boards.retain(|k, _| !k.starts_with(&prefix));
            let keys: Vec<String> = st.apps.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
            let mut closed = Vec::new();
            for k in keys {
                if let Some(app) = Self::close_locked(&mut st, &k) {
                    closed.push(app);
                }
            }
            st.own_writes.retain(|w| w.workspace_id != workspace_id);
            closed
        };
        for app in to_shut {
            Self::shut(&app);
        }
    }

    /// Close every watch across all workspaces.
    pub fn close_all(&self) {
        let to_shut: Vec<Arc<Mutex<AppWatch>>> = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            st.phases.clear();
            st.running_apps.clear();
            st.running_boards.clear();
            let keys: Vec<String> = st.apps.keys().cloned().collect();
            let mut closed = Vec::new();
            for k in keys {
                if let Some(app) = Self::close_locked(&mut st, &k) {
                    closed.push(app);
                }
            }
            st.own_writes.clear();
            closed
        };
        for app in to_shut {
            Self::shut(&app);
        }
    }

    /// Running apps in `workspace_id` whose save watch gave up in their current run (S314, S325).
    pub fn stopped_apps(&self, workspace_id: &str) -> Vec<(String, u64)> {
        let st = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        st.off
            .values()
            .filter(|entry| entry.workspace_id == workspace_id)
            .map(|entry| (entry.app_root.clone(), entry.since))
            .collect()
    }

    fn prune_own_writes_locked(st: &mut WatcherState, now: i64) {
        while st.own_writes.front().is_some_and(|w| now - w.at > AppSaveWatchLimits::OWN_WRITE_MS) {
            st.own_writes.pop_front();
        }
    }

    fn close_locked(st: &mut WatcherState, key: &str) -> Option<Arc<Mutex<AppWatch>>> {
        let next_gen = st.generations.get(key).copied().unwrap_or(0) + 1;
        st.generations.insert(key.to_owned(), next_gen);
        st.off.remove(key);
        st.apps.remove(key)
    }

    fn shut(app: &Arc<Mutex<AppWatch>>) {
        let (handles, burst) = {
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.closed = true;
            let handles: Vec<Arc<dyn WatchHandle>> = guard.folders.drain().map(|(_, f)| f.handle).collect();
            let burst = guard.burst.take();
            (handles, burst)
        };
        for h in handles {
            h.close();
        }
        if let Some(b) = burst {
            if let Some(q) = b.quiet {
                q.cancel();
            }
            if let Some(c) = b.cap {
                c.cancel();
            }
        }
    }

    fn is_current(&self, key: &str, app: &Arc<Mutex<AppWatch>>, generation: u64) -> bool {
        let closed = match app.lock() {
            Ok(g) => g.closed,
            Err(p) => p.into_inner().closed,
        };
        if closed {
            return false;
        }
        let st = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        st.generations.get(key).copied().unwrap_or(0) == generation
    }

    fn give_up(&self, app: &Arc<Mutex<AppWatch>>, code: &str) {
        let notify = {
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.logged {
                None
            } else {
                guard.logged = true;
                Some(SaveWatchStopped {
                    workspace_id: guard.workspace_id.clone(),
                    app_root: guard.app_root.clone(),
                    since: guard.since,
                })
            }
        };
        if let Some(info) = notify {
            (self.deps.log)(&format!("save-watch-{code}"));
            let key = key_of(&info.workspace_id, &info.app_root);
            {
                let mut st = match self.state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                if st.apps.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, app)) {
                    st.off.insert(key, info.clone());
                }
            }
            if let Some(ref on_stopped) = self.deps.on_stopped {
                on_stopped(info);
            }
        }
        Self::shut(app);
    }

    /// The watch a run has from now on, without its folders yet.
    fn place_locked(
        st: &mut WatcherState,
        workspace_id: &str,
        app_root: String,
        mock: bool,
        since: u64,
        canvas_setup: bool,
    ) -> OpeningWatch {
        let key = key_of(workspace_id, &app_root);
        let generation = st.generations.get(&key).copied().unwrap_or(0);
        let watch = Arc::new(Mutex::new(AppWatch {
            workspace_id: workspace_id.to_owned(),
            app_root: app_root.clone(),
            generation,
            since,
            roots: Vec::new(),
            folders: HashMap::new(),
            burst: None,
            opened: false,
            closed: false,
            logged: false,
        }));
        st.apps.insert(key.clone(), Arc::clone(&watch));
        OpeningWatch { key, workspace_id: workspace_id.to_owned(), app_root, mock, canvas_setup, generation, watch }
    }

    async fn open(&self, opening: OpeningWatch) {
        let OpeningWatch { key, workspace_id, app_root, mock, canvas_setup, generation, watch: app } = opening;
        let result = self.open_inner(&key, &app, generation, &workspace_id, &app_root, mock, canvas_setup).await;
        if let Err(code) = result
            && self.is_current(&key, &app, generation)
        {
            self.give_up(&app, &code);
        }
        if !self.is_current(&key, &app, generation) {
            Self::shut(&app);
        }
        app.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).opened = true;
    }

    /// The app roots of `workspace_id` whose folders are open by now: a save from here on is told by the system.
    pub fn open_apps(&self, workspace_id: &str) -> Vec<String> {
        let apps: Vec<_> = {
            let st = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            st.apps.values().cloned().collect()
        };
        let open = |app: &Arc<Mutex<AppWatch>>| {
            let app = app.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            (app.workspace_id == workspace_id && app.opened && !app.closed).then(|| app.app_root.clone())
        };
        apps.iter().filter_map(open).collect()
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_inner(
        &self,
        key: &str,
        app: &Arc<Mutex<AppWatch>>,
        generation: u64,
        workspace_id: &str,
        app_root: &str,
        mock: bool,
        include_canvas_setup: bool,
    ) -> Result<(), String> {
        let workspace = (self.deps.workspace_root)(workspace_id).await;
        if !self.is_current(key, app, generation) {
            return Ok(());
        }
        let Some(workspace) = workspace else {
            self.give_up(app, "workspace");
            return Ok(());
        };
        let workspace_real = tokio::fs::canonicalize(&workspace).await.map_err(|e| io_error_code(&e))?;
        let root = match confined_folder(&workspace_real, app_root).await {
            Ok(r) => r,
            Err(refused) => {
                if self.is_current(key, app, generation) {
                    self.give_up(app, &refused.refused);
                }
                return Ok(());
            }
        };
        if !self.is_current(key, app, generation) {
            return Ok(());
        }

        let mut candidates = vec![root.clone()];
        let mut explicit_setup_roots = Vec::new();
        if include_canvas_setup {
            let setup_relatives: Vec<String> = if app_root == "." {
                vec![".aiden/canvas".to_owned()]
            } else {
                vec![join_relative(app_root, ".aiden/canvas"), ".aiden/canvas".to_owned()]
            };
            for setup_rel in setup_relatives {
                let confined = confined_folder(&workspace_real, &setup_rel).await;
                if !self.is_current(key, app, generation) {
                    return Ok(());
                }
                if let Ok(r) = confined {
                    explicit_setup_roots.push(r);
                }
            }
        }
        if mock {
            let aliases = (self.deps.read_mock_aliases)(&root.absolute).await;
            for alias in aliases.into_iter().take(AppSaveWatchLimits::ALIASES) {
                if !self.is_current(key, app, generation) {
                    return Ok(());
                }
                if alias_path_shape_refused(Some(&alias)) || alias_target_refused(&alias) {
                    continue;
                }
                match confined_folder(&workspace_real, &alias).await {
                    Ok(confined) => {
                        if !self.is_current(key, app, generation) {
                            return Ok(());
                        }
                        if confined.relative != "." {
                            candidates.push(confined);
                        }
                    }
                    Err(refused) => {
                        if !self.is_current(key, app, generation) {
                            return Ok(());
                        }
                        if refused.config {
                            continue;
                        }
                        self.give_up(app, &refused.refused);
                        return Ok(());
                    }
                }
            }
        }
        if !self.is_current(key, app, generation) {
            return Ok(());
        }

        let depth_of = |r: &WatchRoot| if r.relative == "." { 0 } else { r.relative.split('/').count() };
        let mut indexed: Vec<(usize, WatchRoot)> = candidates.into_iter().enumerate().collect();
        indexed.sort_by(|(ia, a), (ib, b)| depth_of(a).cmp(&depth_of(b)).then_with(|| ia.cmp(ib)));
        let mut roots: Vec<WatchRoot> = Vec::new();
        for (_, candidate) in indexed {
            if roots.iter().any(|kept| is_inside_relative(&kept.relative, &candidate.relative)) {
                continue;
            }
            roots.push(candidate);
        }
        for setup_root in explicit_setup_roots {
            if self.deps.platform == "linux" {
                if !roots.iter().any(|kept| kept.relative == setup_root.relative) {
                    roots.push(setup_root);
                }
            } else if !roots.iter().any(|kept| is_inside_relative(&kept.relative, &setup_root.relative)) {
                roots.push(setup_root);
            }
        }
        {
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.roots = roots.clone();
        }
        if self.deps.platform == "linux" {
            for kept in &roots {
                if !self.walk(key, app, generation, kept.absolute.clone(), kept.relative.clone(), 0).await {
                    return Ok(());
                }
            }
        } else {
            for kept in &roots {
                if !self.watch_folder(app, &kept.absolute, &kept.relative, 0, true, &kept.absolute) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    async fn walk(
        &self,
        key: &str,
        app: &Arc<Mutex<AppWatch>>,
        generation: u64,
        absolute: PathBuf,
        relative: String,
        depth: usize,
    ) -> bool {
        let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
        queue.push_back((absolute, relative, depth));
        while let Some((next_abs, next_rel, next_depth)) = queue.pop_front() {
            if !self.is_current(key, app, generation) {
                return false;
            }
            {
                let guard = match app.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                if guard.folders.contains_key(&next_abs) {
                    continue;
                }
                if guard.folders.len() >= AppSaveWatchLimits::FOLDERS {
                    drop(guard);
                    self.give_up(app, "cap");
                    return false;
                }
            }

            let pinned = if let Some(ref pin_fn) = self.pin_folder {
                let is_root = next_depth == 0;
                match pin_fn(&next_abs).await {
                    Ok(p) => {
                        if !self.is_current(key, app, generation) {
                            drop(p);
                            return false;
                        }
                        if p.real != next_abs {
                            drop(p);
                            if is_root {
                                self.give_up(app, "moved");
                                return false;
                            }
                            continue;
                        }
                        Some(p)
                    }
                    Err(err_code) => {
                        if !self.is_current(key, app, generation) {
                            return false;
                        }
                        let code = code_of(Some(&err_code));
                        if is_root || !PIN_RACE_CODES.contains(&code.as_str()) {
                            self.give_up(app, &code);
                            return false;
                        }
                        continue;
                    }
                }
            } else {
                None
            };

            let reach = pinned.as_ref().map_or(next_abs.as_path(), |p| p.watch_path.as_path());
            if !self.watch_folder(app, &next_abs, &next_rel, next_depth, false, reach) {
                drop(pinned);
                return false;
            }
            if next_depth >= AppSaveWatchLimits::DEPTH {
                drop(pinned);
                continue;
            }
            let entries = (self.list_directory)(reach).await.ok();
            drop(pinned);
            if !self.is_current(key, app, generation) {
                return false;
            }
            let Some(entries) = entries else {
                continue;
            };
            for entry in entries {
                if !entry.is_directory || entry.is_symbolic_link {
                    continue;
                }
                let child_rel = join_relative(&next_rel, &entry.name);
                if app_save_excluded(&child_rel) {
                    continue;
                }
                queue.push_back((next_abs.join(&entry.name), child_rel, next_depth + 1));
            }
        }
        true
    }

    fn watch_folder(
        &self,
        app: &Arc<Mutex<AppWatch>>,
        absolute: &Path,
        relative: &str,
        depth: usize,
        recursive: bool,
        reach: &Path,
    ) -> bool {
        {
            let guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed {
                return false;
            }
        }
        let this_ev = self.clone();
        let app_ev = Arc::clone(app);
        let abs_ev = absolute.to_path_buf();
        let rel_ev = relative.to_owned();
        let handle = match (self.deps.watch)(
            reach,
            WatchOptions { recursive, persistent: false },
            Arc::new(move |event, filename| {
                this_ev.on_event(&app_ev, &abs_ev, &rel_ev, depth, event, filename);
            }),
        ) {
            Ok(h) => h,
            Err(err_code) => {
                let code = code_of(Some(&err_code));
                self.give_up(app, &code);
                return false;
            }
        };

        let this_err = self.clone();
        let app_err = Arc::clone(app);
        let abs_err = absolute.to_path_buf();
        handle.on_error(Arc::new(move |err_code| {
            let code = code_of(Some(err_code));
            let watcher = this_err.clone();
            let app_clone = Arc::clone(&app_err);
            let abs_clone = abs_err.clone();
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                // On non-Linux, give up synchronously so callers observe closed immediately.
                if watcher.deps.platform != "linux" {
                    watcher.watch_error_sync(&app_clone, &code);
                } else {
                    rt.spawn(async move {
                        watcher.watch_error_linux(&app_clone, &abs_clone, &code).await;
                    });
                }
            } else {
                watcher.watch_error_sync(&app_clone, &code);
            }
        }));

        let mut guard = match app.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.closed {
            drop(guard);
            handle.close();
            return false;
        }
        guard.folders.insert(absolute.to_path_buf(), FolderWatch { handle });
        true
    }

    fn watch_error_sync(&self, app: &Arc<Mutex<AppWatch>>, code: &str) {
        let closed = match app.lock() {
            Ok(g) => g.closed,
            Err(p) => p.into_inner().closed,
        };
        if !closed {
            self.give_up(app, code);
        }
    }

    async fn watch_error_linux(&self, app: &Arc<Mutex<AppWatch>>, absolute: &Path, code: &str) {
        {
            let guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed {
                return;
            }
        }
        let gone = match tokio::fs::symlink_metadata(absolute).await {
            Ok(meta) => !meta.is_dir() || meta.file_type().is_symlink(),
            Err(_) => true,
        };
        {
            let guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed {
                return;
            }
        }
        if gone {
            self.release(app, absolute);
            return;
        }
        self.give_up(app, code);
    }

    fn release(&self, app: &Arc<Mutex<AppWatch>>, absolute: &Path) {
        let handles: Vec<Arc<dyn WatchHandle>> = {
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let keys: Vec<PathBuf> = guard
                .folders
                .keys()
                .filter(|folder| *folder == absolute || folder.starts_with(absolute))
                .cloned()
                .collect();
            let mut removed = Vec::new();
            for k in keys {
                if let Some(f) = guard.folders.remove(&k) {
                    removed.push(f.handle);
                }
            }
            removed
        };
        for h in handles {
            h.close();
        }
    }

    fn on_event(
        &self,
        app: &Arc<Mutex<AppWatch>>,
        absolute: &Path,
        relative: &str,
        depth: usize,
        event: &str,
        filename: Option<&str>,
    ) {
        {
            let guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed {
                return;
            }
        }
        let name = filename.map(|f| f.replace('\\', "/"));
        let changed = match &name {
            Some(n) => join_relative(relative, n),
            None => relative.to_owned(),
        };
        if name.is_some() && app_save_excluded(&changed) {
            return;
        }
        if self.deps.platform == "linux"
            && event == "rename"
            && let Some(ref n) = name
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let this = self.clone();
            let app_clone = Arc::clone(app);
            let parent = absolute.to_path_buf();
            let name_owned = n.clone();
            let changed_owned = changed.clone();
            rt.spawn(async move {
                this.follow_rename(&app_clone, &parent, &name_owned, &changed_owned, depth).await;
            });
        }
        let age_ms = name.as_ref().map_or(0, |name| crate::file_change::age_ms(&absolute.join(name)));
        self.note(app, name.is_some().then_some(changed), age_ms);
    }

    async fn follow_rename(&self, app: &Arc<Mutex<AppWatch>>, parent: &Path, name: &str, relative: &str, depth: usize) {
        if name.contains('/') {
            return;
        }
        let absolute = parent.join(name);
        let meta = match tokio::fs::symlink_metadata(&absolute).await {
            Ok(m) => m,
            Err(_) => {
                self.release(app, &absolute);
                return;
            }
        };
        let (key, generation) = {
            let guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed || meta.file_type().is_symlink() || !meta.is_dir() || guard.folders.contains_key(&absolute)
            {
                return;
            }
            if depth + 1 > AppSaveWatchLimits::DEPTH {
                return;
            }
            (key_of(&guard.workspace_id, &guard.app_root), guard.generation)
        };
        let _ = self.walk(&key, app, generation, absolute, relative.to_owned(), depth + 1).await;
        if !self.is_current(&key, app, generation) {
            Self::shut(app);
        }
    }

    /// Adds a change made `age_ms` ago to the burst. The page may have shown it before the system told of it, so the
    /// burst began when the file was saved, not when this heard of it.
    fn note(&self, app: &Arc<Mutex<AppWatch>>, changed: Option<String>, age_ms: i64) {
        let saved_at = self.clock.now_ms() - age_ms;
        let (old_quiet, need_cap) = {
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed {
                return;
            }
            let need_cap = guard.burst.is_none();
            if need_cap {
                guard.burst = Some(Burst { first: saved_at, paths: Vec::new(), quiet: None, cap: None });
            }
            let old_quiet = if let Some(burst) = guard.burst.as_mut() {
                burst.first = burst.first.min(saved_at);
                if let Some(path) = changed
                    && !burst.paths.iter().any(|p| p == &path)
                    && burst.paths.len() < 1000
                {
                    burst.paths.push(path);
                }
                burst.quiet.take()
            } else {
                None
            };
            (old_quiet, need_cap)
        };
        if let Some(q) = old_quiet {
            q.cancel();
        }
        if need_cap {
            let this_cap = self.clone();
            let app_cap = Arc::clone(app);
            let cap_handle =
                self.scheduler.schedule(Box::new(move || this_cap.flush(&app_cap)), AppSaveWatchLimits::CAP_MS);
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if let Some(burst) = guard.burst.as_mut() {
                burst.cap = Some(cap_handle);
            } else {
                drop(guard);
                cap_handle.cancel();
            }
        }
        let this_q = self.clone();
        let app_q = Arc::clone(app);
        let quiet_handle =
            self.scheduler.schedule(Box::new(move || this_q.flush(&app_q)), AppSaveWatchLimits::QUIET_MS);
        let mut guard = match app.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(burst) = guard.burst.as_mut() {
            burst.quiet = Some(quiet_handle);
        } else {
            drop(guard);
            quiet_handle.cancel();
        }
    }

    fn flush(&self, app: &Arc<Mutex<AppWatch>>) {
        let (workspace_id, app_root, burst) = {
            let mut guard = match app.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.closed {
                return;
            }
            let Some(burst) = guard.burst.take() else {
                return;
            };
            (guard.workspace_id.clone(), guard.app_root.clone(), burst)
        };
        if let Some(q) = burst.quiet {
            q.cancel();
        }
        if let Some(c) = burst.cap {
            c.cancel();
        }
        let now = self.clock.now_ms();
        let own: Option<DesignAppSavedOwn> = {
            let mut st = match self.state.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            Self::prune_own_writes_locked(&mut st, now);
            let matched: Vec<(&str, i64)> = st
                .own_writes
                .iter()
                .filter(|w| w.workspace_id == workspace_id && burst.paths.iter().any(|p| p == &w.path))
                .map(|w| (w.path.as_str(), w.at))
                .collect();
            if matched.is_empty() {
                None
            } else {
                let mut latest = matched[0];
                for &entry in &matched[1..] {
                    if entry.1 >= latest.1 {
                        latest = entry;
                    }
                }
                let base = latest.0.rsplit('/').next().unwrap_or("");
                let name = page_text_str(base, DesignAppSavedLimits::NAME);
                if name.is_empty() {
                    None
                } else {
                    let unique: HashSet<&str> = matched.iter().map(|(p, _)| *p).collect();
                    Some(DesignAppSavedOwn { name, count: unique.len() as i64 })
                }
            }
        };
        let elapsed_ms = (now - burst.first).clamp(0, DesignAppSavedLimits::ELAPSED_MS);
        (self.deps.on_saved)(DesignAppSaved { workspace_id, app_root, elapsed_ms, own });
    }
}
