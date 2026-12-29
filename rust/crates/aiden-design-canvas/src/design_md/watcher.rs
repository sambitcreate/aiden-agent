//! Confined, pinned `DESIGN.md` folder watcher (5b & 6b, S238, S397)
//! (`main/services/design-canvas/design-md/watcher.ts`).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::future::Future;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::canvas_store::watch::end_os_watcher;
use crate::design_md::component_refs::ComponentRefWatchTarget;
use crate::design_md::locate::{
    DESIGN_MD_NAME, DesignMdInvalidReason, DesignMdSource, LocatedDesignMd, OverrideWait, folders_up, locate_design_md,
};
use crate::design_md::support::{
    CANVAS_CONFIG_PATH, ConfineRefusal, ConfinedRoot, O_NOFOLLOW_ANY, OS_O_DIRECTORY, PIN_RACE_CODES, code_of_io_error,
    confined_folder, linux_pin_folder_handle, open_dir_with_flags, read_canvas_config, sanitize_error_code, still_at,
};
use crate::file_change::{changed_at_ms, now_ms};

/// IPC channel name broadcast when an app root's `DESIGN.md` changes or its watch fails.
pub const DESIGN_SYSTEM_CHANGED_CHANNEL: &str = "designCanvas:designSystemChanged";

/// Debounce duration after a burst of filesystem events (150 ms).
pub const DESIGN_MD_WATCH_DEBOUNCE_MS: u64 = 150;
/// Maximum lookup folders watched per app root.
pub const DESIGN_MD_WATCH_LOOKUP_FOLDERS: usize = 8;
/// Maximum app roots watched per chat.
pub const DESIGN_MD_WATCH_APP_ROOTS_PER_CHAT: usize = 8;
/// Maximum total folder watches held across the watcher.
pub const DESIGN_MD_WATCH_MAX_FOLDERS: usize = 64;
/// Maximum best-effort component-ref folders watched per app root.
pub const DESIGN_MD_WATCH_REF_FOLDERS_PER_ROOT: usize = 8;

/// Change or failure broadcast event (`DesignSystemChanged`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSystemChanged {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Workspace-relative app root.
    pub app_root: String,
    /// Present and true when an already-open watch failed later.
    pub watch_failed: bool,
}

/// Platform identifier matching Node's `process.platform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchPlatform {
    /// macOS (`darwin`).
    Darwin,
    /// Linux (`linux`).
    Linux,
    /// Any other platform (watches fail with `"platform"`).
    Other,
}

impl WatchPlatform {
    /// Current host platform.
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Darwin
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            Self::Other
        }
    }
}

/// A folder's `(dev, ino)` identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderIdentity {
    /// Device id (`st_dev`).
    pub dev: u64,
    /// Inode number (`st_ino`).
    pub ino: u64,
}

/// Async pin verification hook (used on macOS to verify the inode after starting FSEvents).
pub type VerifyAfterFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;
/// Async pin close hook.
pub type ClosePinFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A pinned folder handle ready to watch (`WatchedFolderPin`).
pub struct WatchedFolderPin {
    /// Path passed to `watch` (`/proc/self/fd/N` on Linux, real folder path on macOS).
    pub watch_path: PathBuf,
    /// Canonical real path of the pinned folder.
    pub real: PathBuf,
    /// Optional post-watch identity verification (macOS).
    pub verify_after: Option<VerifyAfterFn>,
    /// Optional pre-captured folder identity.
    pub id: Option<FolderIdentity>,
    /// Close the held pin descriptor.
    pub close: ClosePinFn,
}

/// Answer from pinning a folder (`WatchedFolderPinAnswer`).
pub enum WatchedFolderPinAnswer {
    /// Successfully pinned.
    Pinned(WatchedFolderPin),
    /// Folder is refused (symlink, gone, moved, etc.).
    Refused(String),
    /// Pin failed (EMFILE, etc.).
    Failed(String),
}

/// Error listener registered on a [`WatchHandle`].
pub type WatchErrorListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Abstract non-recursive directory watch handle.
pub trait WatchHandle: Send + Sync {
    /// Close the watch handle.
    fn close(&self);
    /// Register an asynchronous watch error callback (e.g. `ENOSPC`).
    fn on_error(&self, listener: WatchErrorListener);
}

/// Callback fired by a directory watch on rename/change.
pub type WatchEventListener = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

/// Directory watch factory (`watch(path, listener)`).
pub type WatchFn = Arc<dyn Fn(&Path, WatchEventListener) -> Result<Arc<dyn WatchHandle>, String> + Send + Sync>;

/// Folder pin factory (`pinFolder(folder)`).
pub type PinFolderFn =
    Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Result<WatchedFolderPinAnswer, String>> + Send>> + Send + Sync>;

/// Folder confinement factory (`confine(workspaceReal, relative)`).
pub type ConfineFolderFn = Arc<
    dyn Fn(PathBuf, String) -> Pin<Box<dyn Future<Output = Result<ConfinedRoot, ConfineRefusal>> + Send>> + Send + Sync,
>;

/// Workspace root lookup callback (`workspaceRoot(workspaceId)`).
pub type WorkspaceRootFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<PathBuf>> + Send>> + Send + Sync>;

/// What to watch for one app root (`DesignMdWatchLocation`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignMdWatchLocation {
    /// Located `DESIGN.md` workspace-relative path.
    pub file: Option<String>,
    /// Lookup source.
    pub source: Option<DesignMdSource>,
    /// Symlink real target path (workspace-relative), if located file is a symlink.
    pub target_file: Option<String>,
    /// Lookup path folders to watch for a nearer `DESIGN.md`.
    pub lookup: Vec<String>,
    /// Explicit `.aiden/canvas.json` override path, if any.
    pub r#override: Option<String>,
    /// Nearest existing ancestor to wait on when override's folder is missing.
    pub override_wait: Option<OverrideWait>,
}

/// Location resolver callback (`locate(workspaceReal, appRoot)`).
pub type LocateWatchFn =
    Arc<dyn Fn(PathBuf, String) -> Pin<Box<dyn Future<Output = DesignMdWatchLocation> + Send>> + Send + Sync>;

/// Component-ref target resolver callback (`refTargets(workspaceReal, appRoot, location)`).
pub type RefTargetsFn = Arc<
    dyn Fn(
            PathBuf,
            String,
            DesignMdWatchLocation,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<ComponentRefWatchTarget>, String>> + Send>>
        + Send
        + Sync,
>;

/// Debounce sleep callback (`sleep(ms)`), defaults to real `tokio::time::sleep`.
pub type SleepFn = Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Dependencies for [`DesignMdWatcher`].
pub struct DesignMdWatcherDeps {
    /// Host platform (`Darwin`, `Linux`, `Other`).
    pub platform: WatchPlatform,
    /// Optional watch factory (must be provided for filesystem notifications; tests inject a fake).
    pub watch: Option<WatchFn>,
    /// Optional folder pin hook (defaults to `linux_pin` on Linux, `mac_pin_folder` on macOS).
    pub pin_folder: Option<PinFolderFn>,
    /// Optional confinement hook (defaults to [`confined_folder`]).
    pub confine: Option<ConfineFolderFn>,
    /// Workspace root resolver by `workspaceId`.
    pub workspace_root: WorkspaceRootFn,
    /// Optional watch location resolver (defaults to [`design_md_watch_location`]).
    pub locate: Option<LocateWatchFn>,
    /// Optional best-effort component-ref target resolver.
    pub ref_targets: Option<RefTargetsFn>,
    /// Broadcast callback on change or late failure.
    pub on_changed: Arc<dyn Fn(DesignSystemChanged) + Send + Sync>,
    /// Code-only logger (never receives paths).
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
    /// Live-frames enabled flag.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Optional debounce sleep hook (defaults to `tokio::time::sleep`).
    pub sleep: Option<SleepFn>,
}

fn is_pin_race_code(code: &str) -> bool {
    PIN_RACE_CODES.contains(&code)
}

/// Custom inner pin callback for [`linux_pin`] tests.
pub type LinuxPinInnerFn =
    Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Result<WatchedFolderPin, String>> + Send>> + Send + Sync>;

/// Linux folder pin wrapper (`linuxPin`): race codes -> `Refused`, other errors -> `Failed`.
pub async fn linux_pin(folder: &Path, inner: Option<LinuxPinInnerFn>) -> WatchedFolderPinAnswer {
    if let Some(custom) = inner {
        return match custom(folder.to_path_buf()).await {
            Ok(pin) => WatchedFolderPinAnswer::Pinned(pin),
            Err(code) => {
                let clean = sanitize_error_code(Some(&code));
                if is_pin_race_code(&clean) {
                    WatchedFolderPinAnswer::Refused(clean)
                } else {
                    WatchedFolderPinAnswer::Failed(clean)
                }
            }
        };
    }

    let folder_buf = folder.to_path_buf();
    let pinned = tokio::task::spawn_blocking(move || linux_pin_folder_handle(&folder_buf)).await;
    let pin_res = match pinned {
        Ok(res) => res,
        Err(_) => return WatchedFolderPinAnswer::Failed("error".to_owned()),
    };
    match pin_res {
        Ok((file, watch_path, real)) => {
            let held_file = Arc::new(Mutex::new(Some(file)));
            let close_ref = Arc::clone(&held_file);
            WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
                watch_path,
                real,
                verify_after: None,
                id: None,
                close: Arc::new(move || {
                    let close_ref = Arc::clone(&close_ref);
                    Box::pin(async move {
                        if let Ok(mut slot) = close_ref.lock() {
                            slot.take();
                        }
                    })
                }),
            })
        }
        Err(err) => {
            let code = code_of_io_error(&err);
            if is_pin_race_code(&code) {
                WatchedFolderPinAnswer::Refused(code)
            } else {
                WatchedFolderPinAnswer::Failed(code)
            }
        }
    }
}

/// Custom directory opener hook for testing [`mac_pin_folder`].
pub type MacOpenDirFn = Arc<dyn Fn(&Path, i32) -> Result<File, std::io::Error> + Send + Sync>;

/// macOS folder pin (`macPinFolder`): opens `O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY` (never `O_NOFOLLOW`)
/// and verifies inode identity before and after watching via `verify_after`.
pub async fn mac_pin_folder(folder: &Path, custom_open: Option<MacOpenDirFn>) -> WatchedFolderPinAnswer {
    let flags = OS_O_DIRECTORY | O_NOFOLLOW_ANY;
    let folder_buf = folder.to_path_buf();
    let opened = tokio::task::spawn_blocking(move || {
        let file = match custom_open {
            Some(open_fn) => open_fn(&folder_buf, flags),
            None => open_dir_with_flags(&folder_buf, flags),
        };
        let file = match file {
            Ok(f) => f,
            Err(err) => {
                let code = code_of_io_error(&err);
                return Err(if is_pin_race_code(&code) {
                    WatchedFolderPinAnswer::Refused(code)
                } else {
                    WatchedFolderPinAnswer::Failed(code)
                });
            }
        };
        if !still_at(&file, &folder_buf) {
            drop(file);
            return Err(WatchedFolderPinAnswer::Refused("moved".to_owned()));
        }
        let id = match file.metadata() {
            Ok(meta) => FolderIdentity { dev: meta.dev(), ino: meta.ino() },
            Err(err) => {
                drop(file);
                return Err(WatchedFolderPinAnswer::Failed(code_of_io_error(&err)));
            }
        };
        Ok((file, id))
    })
    .await;

    let (file, id) = match opened {
        Ok(Ok(pair)) => pair,
        Ok(Err(answer)) => return answer,
        Err(_) => return WatchedFolderPinAnswer::Failed("error".to_owned()),
    };

    let held = Arc::new(Mutex::new(Some(file)));
    let verify_held = Arc::clone(&held);
    let verify_dir = folder.to_path_buf();
    let close_held = Arc::clone(&held);

    WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
        watch_path: folder.to_path_buf(),
        real: folder.to_path_buf(),
        id: Some(id),
        verify_after: Some(Arc::new(move || {
            let verify_held = Arc::clone(&verify_held);
            let dir = verify_dir.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    let Ok(guard) = verify_held.lock() else { return false };
                    guard.as_ref().is_some_and(|f| still_at(f, &dir))
                })
                .await
                .unwrap_or(false)
            })
        })),
        close: Arc::new(move || {
            let close_held = Arc::clone(&close_held);
            Box::pin(async move {
                if let Ok(mut slot) = close_held.lock() {
                    slot.take();
                }
            })
        }),
    })
}

fn identity_at(target: &Path, follow: bool) -> Option<FolderIdentity> {
    let meta = if follow { std::fs::metadata(target).ok()? } else { std::fs::symlink_metadata(target).ok()? };
    meta.is_dir().then(|| FolderIdentity { dev: meta.dev(), ino: meta.ino() })
}

async fn identity_at_async(target: PathBuf, follow: bool) -> Option<FolderIdentity> {
    tokio::task::spawn_blocking(move || identity_at(&target, follow)).await.ok().flatten()
}

fn parent_of(relative: &str) -> &str {
    match relative.rfind('/') {
        None => ".",
        Some(idx) => &relative[..idx],
    }
}

fn name_of(relative: &str) -> &str {
    match relative.rfind('/') {
        None => relative,
        Some(idx) => &relative[idx + 1..],
    }
}

/// Compute what folders/files to watch for `app_root`, from `.aiden/canvas.json` and `locate_design_md`.
pub async fn design_md_watch_location(workspace_root: &Path, app_root: &str) -> DesignMdWatchLocation {
    let ws = workspace_root.to_path_buf();
    let config = tokio::task::spawn_blocking(move || read_canvas_config(&ws)).await.ok().flatten();
    let override_path = config
        .as_ref()
        .and_then(|c| c.apps.iter().find(|entry| entry.root == app_root && entry.design_md.is_some()))
        .and_then(|entry| entry.design_md.clone());
    let located = match locate_design_md(workspace_root, app_root, config.as_ref(), None).await {
        Ok(loc) => loc,
        Err(_) => return DesignMdWatchLocation::default(),
    };
    let cap = |folders: Vec<String>| folders.into_iter().take(DESIGN_MD_WATCH_LOOKUP_FOLDERS).collect::<Vec<_>>();
    match located {
        LocatedDesignMd::Invalid { reason } => {
            if override_path.is_some() || reason == DesignMdInvalidReason::UnsafePath {
                DesignMdWatchLocation {
                    lookup: Vec::new(),
                    r#override: override_path,
                    ..DesignMdWatchLocation::default()
                }
            } else {
                DesignMdWatchLocation { lookup: cap(folders_up(app_root)), ..DesignMdWatchLocation::default() }
            }
        }
        LocatedDesignMd::Missing { searched, override_wait } => {
            if let Some(ov) = override_path {
                DesignMdWatchLocation {
                    lookup: Vec::new(),
                    r#override: Some(ov),
                    override_wait,
                    ..DesignMdWatchLocation::default()
                }
            } else {
                DesignMdWatchLocation { lookup: cap(searched), ..DesignMdWatchLocation::default() }
            }
        }
        LocatedDesignMd::Found { path, source, searched, target_file } => DesignMdWatchLocation {
            file: Some(path),
            source: Some(source),
            target_file,
            lookup: if source == DesignMdSource::Config { Vec::new() } else { cap(searched) },
            r#override: override_path,
            override_wait: None,
        },
    }
}

fn code_of_notify_error(err: &notify::Error) -> String {
    match &err.kind {
        notify::ErrorKind::Io(io_err) => code_of_io_error(io_err),
        notify::ErrorKind::MaxFilesWatch => "ENOSPC".to_owned(),
        notify::ErrorKind::PathNotFound => "ENOENT".to_owned(),
        _ => "error".to_owned(),
    }
}

struct NotifyWatchHandle {
    watcher: Mutex<Option<RecommendedWatcher>>,
    error_listener: Arc<Mutex<Option<WatchErrorListener>>>,
}

impl WatchHandle for NotifyWatchHandle {
    fn close(&self) {
        end_os_watcher(&self.watcher);
        let listener = self.error_listener.lock().ok().and_then(|mut slot| slot.take());
        drop(listener);
    }

    fn on_error(&self, listener: WatchErrorListener) {
        if let Ok(mut slot) = self.error_listener.lock() {
            *slot = Some(listener);
        }
    }
}

impl Drop for NotifyWatchHandle {
    fn drop(&mut self) {
        end_os_watcher(&self.watcher);
    }
}

/// The listener closes its watch, which takes the listener out of `slot`: it is called with the slot free.
fn report_watch_error(slot: &Mutex<Option<WatchErrorListener>>, code: &str) {
    let on_error = slot.lock().ok().and_then(|slot| slot.clone());
    if let Some(on_error) = on_error {
        on_error(code);
    }
}

/// Maps a `notify::EventKind` onto the `fs.watch` event string (`"rename"` / `"change"`),
/// returning `None` for read/open `Access` events (which inotify emits on Linux when reading
/// the watched folder itself) and non-rescan `Other` events.
pub fn classify_notify_event_kind(kind: EventKind, need_rescan: bool) -> Option<&'static str> {
    match kind {
        EventKind::Access(_) => None,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)) => Some("rename"),
        EventKind::Modify(_) | EventKind::Any => Some("change"),
        EventKind::Other => need_rescan.then_some("change"),
    }
}

/// Real native OS non-recursive directory watcher powered by `notify` (FSEvents on macOS, inotify on Linux).
/// Its close does not wait for an event that is being delivered, so one may still arrive after it.
pub fn native_notify_watch(path: &Path, listener: WatchEventListener) -> Result<Arc<dyn WatchHandle>, String> {
    // inotify names events under the path it was given (`/proc/self/fd/N` for a pinned folder on
    // Linux), FSEvents under the real path, so an event may arrive under either.
    let watched_dirs = [std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()), path.to_path_buf()];
    let error_listener: Arc<Mutex<Option<WatchErrorListener>>> = Arc::new(Mutex::new(None));
    let err_slot = Arc::clone(&error_listener);
    let rt_handle = tokio::runtime::Handle::try_current().ok();

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let _enter = rt_handle.as_ref().map(tokio::runtime::Handle::enter);
        match res {
            Ok(event) => {
                let Some(kind_str) = classify_notify_event_kind(event.kind, event.need_rescan()) else {
                    return;
                };
                if event.paths.is_empty() {
                    listener(kind_str, None);
                    return;
                }
                for ev_path in &event.paths {
                    if watched_dirs.contains(ev_path) {
                        listener(kind_str, None);
                    } else if ev_path.parent().is_some_and(|p| watched_dirs.iter().any(|dir| dir == p)) {
                        let name = ev_path.file_name().map(|n| n.to_string_lossy().into_owned());
                        listener(kind_str, name.as_deref());
                    }
                }
            }
            Err(err) => report_watch_error(&err_slot, &code_of_notify_error(&err)),
        }
    })
    .map_err(|err| code_of_notify_error(&err))?;

    watcher.watch(path, RecursiveMode::NonRecursive).map_err(|err| code_of_notify_error(&err))?;

    Ok(Arc::new(NotifyWatchHandle { watcher: Mutex::new(Some(watcher)), error_listener }))
}

struct FolderWatch {
    id_token: u64,
    absolute: PathBuf,
    names: HashSet<String>,
    handle: Arc<dyn WatchHandle>,
    id: Option<FolderIdentity>,
    self_name: Option<String>,
    stale: bool,
    is_ref: bool,
}

struct AppWatch {
    key: String,
    workspace_id: String,
    app_root: String,
    chats: HashSet<String>,
    folders: IndexMap<String, FolderWatch>,
    opened: bool,
    closed: bool,
    failure: Option<String>,
    timer: Option<JoinHandle<()>>,
    timer_gen: u64,
    running: bool,
    again: bool,
    open_rx: watch::Receiver<Option<Option<String>>>,
    /// When this was asked for; whoever asked may have read the files from then on.
    asked_at_ms: i64,
}

struct WatcherState {
    apps: IndexMap<String, Arc<Mutex<AppWatch>>>,
    chats: HashMap<String, HashSet<String>>,
    seqs: HashMap<String, u64>,
    next_folder_id: u64,
    reserved_folders: usize,
}

/// Answer from [`DesignMdWatcher::set`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchSetResult {
    /// App roots that could not be watched (including those past the per-chat cap of 8).
    pub failed: Vec<String>,
}

/// Multi-chat, pinned `DESIGN.md` folder watcher with 64-folder cap, ref-watch eviction, and 150ms debounce.
#[derive(Clone)]
pub struct DesignMdWatcher {
    inner: Arc<WatcherInner>,
}

struct WatcherInner {
    platform: WatchPlatform,
    watch_fn: WatchFn,
    pin_folder: Option<PinFolderFn>,
    confine: ConfineFolderFn,
    workspace_root: WorkspaceRootFn,
    locate: LocateWatchFn,
    ref_targets: Option<RefTargetsFn>,
    on_changed: Arc<dyn Fn(DesignSystemChanged) + Send + Sync>,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    sleep: SleepFn,
    state: Mutex<WatcherState>,
}

fn key_of(workspace_id: &str, app_root: &str) -> String {
    format!("{workspace_id}\u{0000}{app_root}")
}

impl DesignMdWatcher {
    /// Construct a new [`DesignMdWatcher`].
    pub fn new(deps: DesignMdWatcherDeps) -> Self {
        let watch_fn = deps.watch.unwrap_or_else(|| Arc::new(native_notify_watch));
        let pin_folder: Option<PinFolderFn> = deps.pin_folder.or_else(|| match deps.platform {
            WatchPlatform::Linux => {
                Some(Arc::new(|folder| Box::pin(async move { Ok(linux_pin(&folder, None).await) })))
            }
            WatchPlatform::Darwin => {
                Some(Arc::new(|folder| Box::pin(async move { Ok(mac_pin_folder(&folder, None).await) })))
            }
            WatchPlatform::Other => None,
        });
        let confine = deps.confine.unwrap_or_else(|| {
            Arc::new(|ws_real, rel| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || confined_folder(&ws_real, &rel))
                        .await
                        .unwrap_or_else(|_| Err(ConfineRefusal { refused: "error".to_owned(), config: false }))
                })
            })
        });
        let locate = deps.locate.unwrap_or_else(|| {
            Arc::new(|ws_root, app_root| Box::pin(async move { design_md_watch_location(&ws_root, &app_root).await }))
        });

        let sleep =
            deps.sleep.unwrap_or_else(|| Arc::new(|ms| Box::pin(tokio::time::sleep(Duration::from_millis(ms)))));

        Self {
            inner: Arc::new(WatcherInner {
                platform: deps.platform,
                watch_fn,
                pin_folder,
                confine,
                workspace_root: deps.workspace_root,
                locate,
                ref_targets: deps.ref_targets,
                on_changed: deps.on_changed,
                log: deps.log,
                enabled: deps.enabled,
                sleep,
                state: Mutex::new(WatcherState {
                    apps: IndexMap::new(),
                    chats: HashMap::new(),
                    seqs: HashMap::new(),
                    next_folder_id: 1,
                    reserved_folders: 0,
                }),
            }),
        }
    }

    /// Replace one chat's watched app roots; older/equal `seq` values are ignored.
    pub async fn set(&self, chat_id: &str, workspace_id: &str, seq: u64, app_roots: &[&str]) -> WatchSetResult {
        if !(self.inner.enabled)() {
            self.clear_chat(chat_id);
            return WatchSetResult { failed: Vec::new() };
        }

        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for &r in app_roots {
            if seen.insert(r) {
                unique.push(r.to_owned());
            }
        }
        let split_at = unique.len().min(DESIGN_MD_WATCH_APP_ROOTS_PER_CHAT);
        let kept = unique[..split_at].to_vec();
        let over = unique[split_at..].to_vec();

        // Take ownership of seq and membership synchronously before any await.
        // Newly created app watches share one opening result owned by a spawned task so
        // concurrent callers observe the exact open result and dropping a caller never aborts opening.
        type OpenTx = watch::Sender<Option<Option<String>>>;
        type OpenRx = watch::Receiver<Option<Option<String>>>;
        let mut new_apps_to_spawn: Vec<(Arc<Mutex<AppWatch>>, OpenTx)> = Vec::new();
        let mut wait_list: Vec<(String, OpenRx)> = Vec::new();
        {
            let Ok(mut st) = self.inner.state.lock() else {
                return WatchSetResult { failed: Vec::new() };
            };
            if st.seqs.get(chat_id).is_some_and(|&last| seq <= last) {
                return WatchSetResult { failed: Vec::new() };
            }
            st.seqs.insert(chat_id.to_owned(), seq);

            let wanted: HashSet<String> = kept.iter().map(|r| key_of(workspace_id, r)).collect();
            let existing_keys: Vec<String> =
                st.chats.get(chat_id).map(|s| s.iter().cloned().collect()).unwrap_or_default();
            for key in existing_keys {
                if !wanted.contains(&key) {
                    release_locked(&mut st, chat_id, &key);
                }
            }
            st.chats.entry(chat_id.to_owned()).or_default();

            for app_root in &kept {
                let key = key_of(workspace_id, app_root);
                let (app_arc, open_rx) = if let Some(existing) = st.apps.get(&key) {
                    let rx = existing
                        .lock()
                        .ok()
                        .map(|a| a.open_rx.clone())
                        .unwrap_or_else(|| watch::channel(Some(Some("error".to_owned()))).1);
                    (Arc::clone(existing), rx)
                } else {
                    let (open_tx, open_rx) = watch::channel(None);
                    let created = Arc::new(Mutex::new(AppWatch {
                        key: key.clone(),
                        workspace_id: workspace_id.to_owned(),
                        app_root: app_root.clone(),
                        chats: HashSet::new(),
                        folders: IndexMap::new(),
                        opened: false,
                        closed: false,
                        failure: None,
                        timer: None,
                        timer_gen: 0,
                        running: false,
                        again: false,
                        open_rx: open_rx.clone(),
                        asked_at_ms: now_ms(),
                    }));
                    st.apps.insert(key.clone(), Arc::clone(&created));
                    new_apps_to_spawn.push((Arc::clone(&created), open_tx));
                    (created, open_rx)
                };
                if let Ok(mut app) = app_arc.lock() {
                    app.chats.insert(chat_id.to_owned());
                }
                if let Some(chat_set) = st.chats.get_mut(chat_id) {
                    chat_set.insert(key);
                }
                wait_list.push((app_root.clone(), open_rx));
            }
        }

        // Spawn one task owning sequential opening of all newly created roots so the 64-folder cap
        // stays deterministic and dropping this future never aborts opening for concurrent chats.
        if !new_apps_to_spawn.is_empty() {
            let inner = Arc::clone(&self.inner);
            tokio::spawn(async move {
                for (app_arc, open_tx) in new_apps_to_spawn {
                    let res = inner.open_app(&app_arc).await;
                    drop(open_tx.send(Some(res)));
                }
            });
        }

        let mut failed = Vec::new();
        for (app_root, mut open_rx) in wait_list {
            let fail_code = loop {
                if let Some(result) = open_rx.borrow().clone() {
                    break result;
                }
                if open_rx.changed().await.is_err() {
                    break Some("error".to_owned());
                }
            };
            if fail_code.is_some() {
                failed.push(app_root);
            }
        }
        failed.extend(over);
        WatchSetResult { failed }
    }

    /// The app roots of `workspace_id` whose folders are open by now: a save from here on is told by the system.
    pub fn open_apps(&self, workspace_id: &str) -> Vec<String> {
        let apps: Vec<_> = self.inner.state.lock().map(|st| st.apps.values().cloned().collect()).unwrap_or_default();
        let open = |app: &AppWatch| app.workspace_id == workspace_id && app.opened && !app.closed;
        let open =
            apps.iter().filter_map(|app| app.lock().ok().filter(|app| open(app)).map(|app| app.app_root.clone()));
        open.collect()
    }

    /// Drop all watches held only by `chat_id` (preserving its last `seq`).
    pub fn clear_chat(&self, chat_id: &str) {
        let Ok(mut st) = self.inner.state.lock() else { return };
        if let Some(held) = st.chats.remove(chat_id) {
            for key in held {
                release_locked(&mut st, chat_id, &key);
            }
        }
    }

    /// Close every watch belonging to `workspace_id`.
    pub fn forget_workspace(&self, workspace_id: &str) {
        let Ok(mut st) = self.inner.state.lock() else { return };
        let matching: Vec<Arc<Mutex<AppWatch>>> = st
            .apps
            .values()
            .filter(|a| a.lock().ok().is_some_and(|g| g.workspace_id == workspace_id))
            .cloned()
            .collect();
        for app in matching {
            drop_app_locked(&mut st, &app);
        }
    }

    /// Close all watches and reset all chats and sequence numbers.
    pub fn close_all(&self) {
        let Ok(mut st) = self.inner.state.lock() else { return };
        let all: Vec<Arc<Mutex<AppWatch>>> = st.apps.values().cloned().collect();
        for app in all {
            drop_app_locked(&mut st, &app);
        }
        st.chats.clear();
        st.seqs.clear();
    }
}

fn shut_app_locked(app: &mut AppWatch) {
    app.closed = true;
    if let Some(timer) = app.timer.take() {
        timer.abort();
    }
    for (_, folder) in app.folders.drain(..) {
        folder.handle.close();
    }
}

fn drop_app_locked(st: &mut WatcherState, app_arc: &Arc<Mutex<AppWatch>>) {
    let (key, chats) = {
        let Ok(mut app) = app_arc.lock() else { return };
        shut_app_locked(&mut app);
        (app.key.clone(), app.chats.iter().cloned().collect::<Vec<_>>())
    };
    if st.apps.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, app_arc)) {
        st.apps.shift_remove(&key);
    }
    for chat_id in chats {
        if let Some(set) = st.chats.get_mut(&chat_id) {
            set.remove(&key);
        }
    }
}

fn release_locked(st: &mut WatcherState, chat_id: &str, key: &str) {
    if let Some(set) = st.chats.get_mut(chat_id) {
        set.remove(key);
    }
    let Some(app_arc) = st.apps.get(key).cloned() else {
        return;
    };
    let should_drop = {
        let Ok(mut app) = app_arc.lock() else { return };
        app.chats.remove(chat_id);
        app.chats.is_empty()
    };
    if should_drop {
        drop_app_locked(st, &app_arc);
    }
}

impl WatcherInner {
    fn folder_count(&self) -> usize {
        let Ok(st) = self.state.lock() else { return 0 };
        st.apps.values().map(|a| a.lock().ok().map_or(0, |g| g.folders.len())).sum()
    }

    fn evict_one_ref_folder(&self) -> bool {
        let Ok(st) = self.state.lock() else { return false };
        for app_arc in st.apps.values() {
            let Ok(mut app) = app_arc.lock() else { continue };
            let target_key = app.folders.iter().find(|(_, f)| f.is_ref).map(|(k, _)| k.clone());
            if let Some(rel) = target_key
                && let Some(removed) = app.folders.shift_remove(&rel)
            {
                removed.handle.close();
                return true;
            }
        }
        false
    }

    fn fail_app(&self, app_arc: &Arc<Mutex<AppWatch>>, code: &str) {
        let notify = {
            let Ok(mut st) = self.state.lock() else { return };
            let (was_closed, was_opened, workspace_id, app_root) = {
                let Ok(mut app) = app_arc.lock() else { return };
                if app.closed {
                    return;
                }
                app.failure = Some(code.to_owned());
                (false, app.opened, app.workspace_id.clone(), app.app_root.clone())
            };
            if was_closed {
                return;
            }
            (self.log)(code);
            drop_app_locked(&mut st, app_arc);
            was_opened.then_some(DesignSystemChanged { workspace_id, app_root, watch_failed: true })
        };
        if let Some(ev) = notify {
            (self.on_changed)(ev);
        }
    }

    async fn open_app(self: &Arc<Self>, app_arc: &Arc<Mutex<AppWatch>>) -> Option<String> {
        {
            let Ok(mut app) = app_arc.lock() else { return None };
            if app.closed {
                return app.failure.clone();
            }
            app.running = true;
        }
        let code = self.apply(app_arc).await;
        if let Some(ref c) = code {
            self.fail_app(app_arc, c);
        }
        let (again, closed, failure) = {
            let Ok(mut app) = app_arc.lock() else { return code };
            app.running = false;
            app.opened = true;
            let again = app.again;
            app.again = false;
            (again, app.closed, app.failure.clone())
        };
        // Its folders open one after the other, and nothing tells of a change made before that.
        if !closed && (again || Self::changed_while_opening(app_arc).await) {
            self.flush(app_arc);
        }
        failure
    }

    async fn changed_while_opening(app_arc: &Arc<Mutex<AppWatch>>) -> bool {
        let (asked_at_ms, paths) = {
            let Ok(app) = app_arc.lock() else { return false };
            let paths: Vec<PathBuf> = app
                .folders
                .values()
                .flat_map(|folder| {
                    // The folder's own time tells of a file that came or went.
                    let names = folder.names.iter().map(|name| folder.absolute.join(name));
                    names.chain([folder.absolute.clone()])
                })
                .collect();
            (app.asked_at_ms, paths)
        };
        let changed = move || paths.iter().any(|path| changed_at_ms(path).is_some_and(|at| at > asked_at_ms));
        tokio::task::spawn_blocking(changed).await.unwrap_or(false)
    }

    async fn apply(self: &Arc<Self>, app_arc: &Arc<Mutex<AppWatch>>) -> Option<String> {
        let (workspace_id, app_root) = {
            let Ok(app) = app_arc.lock() else { return None };
            if app.closed {
                return None;
            }
            (app.workspace_id.clone(), app.app_root.clone())
        };

        let Some(root) = (self.workspace_root)(workspace_id).await else {
            return Some("workspace".to_owned());
        };
        if is_app_closed(app_arc) {
            return None;
        }
        let workspace_real = match tokio::task::spawn_blocking(move || std::fs::canonicalize(&root)).await {
            Ok(Ok(p)) => p,
            Ok(Err(err)) => return Some(code_of_io_error(&err)),
            Err(_) => return Some("error".to_owned()),
        };

        let where_loc = (self.locate)(workspace_real.clone(), app_root.clone()).await;
        if is_app_closed(app_arc) {
            return None;
        }

        let mut wanted: IndexMap<String, HashSet<String>> = IndexMap::new();
        let mut want = |folder: &str, name: &str| {
            wanted.entry(folder.to_owned()).or_default().insert(name.to_owned());
        };
        if let Some(ref file) = where_loc.file {
            want(parent_of(file), name_of(file));
        }
        if let Some(ref target_file) = where_loc.target_file {
            want(parent_of(target_file), name_of(target_file));
        }
        for folder in where_loc.lookup.iter().take(DESIGN_MD_WATCH_LOOKUP_FOLDERS) {
            want(folder, DESIGN_MD_NAME);
        }
        if let (Some(ov), None) = (where_loc.r#override.as_deref(), where_loc.file.as_ref()) {
            if let Some(ref wait) = where_loc.override_wait {
                want(&wait.folder, &wait.name);
            } else {
                want(parent_of(ov), name_of(ov));
            }
        }
        let aiden_folder = parent_of(CANVAS_CONFIG_PATH);
        let canvas_config_name = name_of(CANVAS_CONFIG_PATH);
        want(".", aiden_folder);
        want(aiden_folder, canvas_config_name);

        let mut confined: IndexMap<String, (PathBuf, HashSet<String>)> = IndexMap::new();
        for (relative, names) in wanted {
            match (self.confine)(workspace_real.clone(), relative.clone()).await {
                Ok(root_info) => {
                    if is_app_closed(app_arc) {
                        return None;
                    }
                    confined.insert(relative, (root_info.absolute, names));
                }
                Err(refusal) => {
                    if is_app_closed(app_arc) {
                        return None;
                    }
                    if refusal.config && matches!(refusal.refused.as_str(), "ENOENT" | "ENOTDIR") {
                        continue;
                    }
                    return Some(refusal.refused);
                }
            }
        }

        // Reconcile primary DESIGN.md folders.
        let snapshot: Vec<(String, u64, PathBuf, Option<FolderIdentity>, bool, bool)> = app_arc
            .lock()
            .ok()
            .map(|a| {
                a.folders
                    .iter()
                    .map(|(k, f)| (k.clone(), f.id_token, f.absolute.clone(), f.id, f.stale, f.is_ref))
                    .collect()
            })
            .unwrap_or_default();

        for (relative, token, abs, id, stale, is_ref) in snapshot {
            if is_ref && !confined.contains_key(&relative) {
                continue;
            }
            let same = if let Some((next_abs, _)) = confined.get(&relative) {
                if next_abs == &abs && !stale {
                    if let Some(expected) = id {
                        identity_at_async(abs.clone(), false).await == Some(expected)
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if is_app_closed(app_arc) {
                return None;
            }
            let Ok(mut app) = app_arc.lock() else { return None };
            if app.folders.get(&relative).is_none_or(|f| f.id_token != token) {
                continue;
            }
            if same {
                if let (Some(folder), Some((_, next_names))) = (app.folders.get_mut(&relative), confined.get(&relative))
                {
                    folder.names = next_names.clone();
                    folder.is_ref = false;
                }
                continue;
            }
            if let Some(removed) = app.folders.shift_remove(&relative) {
                removed.handle.close();
            }
        }

        for (relative, (absolute, names)) in &confined {
            let already = app_arc.lock().ok().is_some_and(|a| a.folders.contains_key(relative));
            if already {
                continue;
            }
            while self.folder_count() >= DESIGN_MD_WATCH_MAX_FOLDERS && self.evict_one_ref_folder() {}
            if self.folder_count() >= DESIGN_MD_WATCH_MAX_FOLDERS {
                return Some("cap".to_owned());
            }
            let code = self.watch_folder(app_arc, relative, absolute, names.clone(), false).await;
            if code.is_some() || is_app_closed(app_arc) {
                return code;
            }
        }

        // Best-effort component-ref folder watches.
        let mut ref_wanted: IndexMap<String, HashSet<String>> = IndexMap::new();
        if let (Some(ref_fn), Some(_)) = (self.ref_targets.as_ref(), where_loc.file.as_ref()) {
            let targets = ref_fn(workspace_real.clone(), app_root, where_loc).await.unwrap_or_default();
            if is_app_closed(app_arc) {
                return None;
            }
            for target in targets {
                if let Some((_, primary_names)) = confined.get_mut(&target.folder) {
                    primary_names.insert(target.name.clone());
                    if let Ok(mut app) = app_arc.lock()
                        && let Some(watched_primary) = app.folders.get_mut(&target.folder)
                        && !watched_primary.is_ref
                    {
                        watched_primary.names = primary_names.clone();
                    }
                    continue;
                }
                if !ref_wanted.contains_key(&target.folder) && ref_wanted.len() >= DESIGN_MD_WATCH_REF_FOLDERS_PER_ROOT
                {
                    continue;
                }
                ref_wanted.entry(target.folder).or_default().insert(target.name);
            }
        }

        let mut ref_confined: IndexMap<String, (PathBuf, HashSet<String>)> = IndexMap::new();
        for (relative, names) in ref_wanted {
            match (self.confine)(workspace_real.clone(), relative.clone()).await {
                Ok(root_info) => {
                    if is_app_closed(app_arc) {
                        return None;
                    }
                    ref_confined.insert(relative, (root_info.absolute, names));
                }
                Err(_) => {
                    if is_app_closed(app_arc) {
                        return None;
                    }
                }
            }
        }

        let ref_snapshot: Vec<(String, u64, PathBuf, Option<FolderIdentity>, bool, bool)> = app_arc
            .lock()
            .ok()
            .map(|a| {
                a.folders
                    .iter()
                    .filter(|(_, f)| f.is_ref)
                    .map(|(k, f)| (k.clone(), f.id_token, f.absolute.clone(), f.id, f.stale, f.is_ref))
                    .collect()
            })
            .unwrap_or_default();

        for (relative, token, abs, id, stale, _) in ref_snapshot {
            let same = if let Some((next_abs, _)) = ref_confined.get(&relative) {
                if next_abs == &abs && !stale {
                    if let Some(expected) = id {
                        identity_at_async(abs.clone(), false).await == Some(expected)
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if is_app_closed(app_arc) {
                return None;
            }
            let Ok(mut app) = app_arc.lock() else { return None };
            if app.folders.get(&relative).is_none_or(|f| f.id_token != token) {
                continue;
            }
            if same {
                if let (Some(folder), Some((_, next_names))) =
                    (app.folders.get_mut(&relative), ref_confined.get(&relative))
                {
                    folder.names = next_names.clone();
                }
                continue;
            }
            if let Some(removed) = app.folders.shift_remove(&relative) {
                removed.handle.close();
            }
        }

        for (relative, (absolute, names)) in &ref_confined {
            let already = app_arc.lock().ok().is_some_and(|a| a.folders.contains_key(relative));
            if already {
                continue;
            }
            if self.folder_count() >= DESIGN_MD_WATCH_MAX_FOLDERS {
                break;
            }
            let code = self.watch_folder(app_arc, relative, absolute, names.clone(), true).await;
            if is_app_closed(app_arc) {
                return None;
            }
            if let Some(c) = code
                && c != "cap"
            {
                (self.log)(&c);
            }
        }

        None
    }

    async fn watch_folder(
        self: &Arc<Self>,
        app_arc: &Arc<Mutex<AppWatch>>,
        relative: &str,
        absolute: &Path,
        names: HashSet<String>,
        is_ref: bool,
    ) -> Option<String> {
        let Some(ref pin_fn) = self.pin_folder else {
            return Some("platform".to_owned());
        };
        let pin = match pin_fn(absolute.to_path_buf()).await {
            Ok(WatchedFolderPinAnswer::Pinned(p)) => p,
            Ok(WatchedFolderPinAnswer::Refused(code)) | Ok(WatchedFolderPinAnswer::Failed(code)) => return Some(code),
            Err(code) => return Some(sanitize_error_code(Some(&code))),
        };

        let close_pin = Arc::clone(&pin.close);
        let result = self.install_pinned_watch(app_arc, relative, absolute, names, is_ref, &pin).await;
        close_pin().await;
        result
    }

    async fn install_pinned_watch(
        self: &Arc<Self>,
        app_arc: &Arc<Mutex<AppWatch>>,
        relative: &str,
        absolute: &Path,
        names: HashSet<String>,
        is_ref: bool,
        pin: &WatchedFolderPin,
    ) -> Option<String> {
        if is_app_closed(app_arc) {
            return None;
        }
        if pin.real != absolute {
            return Some("moved".to_owned());
        }
        let id = match pin.id {
            Some(existing) => Some(existing),
            None => identity_at_async(pin.watch_path.clone(), true).await,
        };
        if is_app_closed(app_arc) {
            return None;
        }

        let id_token = {
            let Ok(mut st) = self.state.lock() else { return Some("error".to_owned()) };
            if !is_ref {
                while count_folders_locked(&st) + st.reserved_folders >= DESIGN_MD_WATCH_MAX_FOLDERS
                    && evict_ref_locked(&mut st)
                {}
            }
            if count_folders_locked(&st) + st.reserved_folders >= DESIGN_MD_WATCH_MAX_FOLDERS {
                return Some("cap".to_owned());
            }
            st.reserved_folders += 1;
            let t = st.next_folder_id;
            st.next_folder_id += 1;
            t
        };

        let self_name = if self.platform == WatchPlatform::Linux {
            pin.watch_path.file_name().map(|s| s.to_string_lossy().into_owned())
        } else {
            None
        };

        let listener_inner = Arc::clone(self);
        let listener_app = Arc::clone(app_arc);
        let listener_rel = relative.to_owned();
        let listener: WatchEventListener = Arc::new(move |_event, name| {
            listener_inner.handle_event(&listener_app, &listener_rel, id_token, name);
        });

        let handle = match (self.watch_fn)(&pin.watch_path, listener) {
            Ok(h) => h,
            Err(code) => {
                if let Ok(mut st) = self.state.lock() {
                    st.reserved_folders = st.reserved_folders.saturating_sub(1);
                }
                return Some(sanitize_error_code(Some(&code)));
            }
        };

        let err_inner = Arc::clone(self);
        let err_app = Arc::clone(app_arc);
        let err_rel = relative.to_owned();
        let err_handle = Arc::clone(&handle);
        handle.on_error(Arc::new(move |raw_code| {
            let code = sanitize_error_code(Some(raw_code));
            // A component folder can have become a DESIGN.md folder since it was opened.
            let is_ref = err_app.lock().map_or(is_ref, |mut app| {
                let Some(folder) = app.folders.get(&err_rel).filter(|f| f.id_token == id_token) else {
                    return is_ref;
                };
                let is_ref = folder.is_ref;
                if is_ref {
                    app.folders.shift_remove(&err_rel);
                }
                is_ref
            });
            if is_ref {
                err_handle.close();
                (err_inner.log)(&code);
            } else {
                err_inner.fail_app(&err_app, &code);
            }
        }));

        // Convert the reservation into the live FolderWatch atomically under state lock before `verify_after`.
        {
            let Ok(mut st) = self.state.lock() else {
                handle.close();
                return Some("error".to_owned());
            };
            st.reserved_folders = st.reserved_folders.saturating_sub(1);
            if let Ok(mut app) = app_arc.lock() {
                if app.closed {
                    handle.close();
                    return None;
                }
                app.folders.insert(
                    relative.to_owned(),
                    FolderWatch {
                        id_token,
                        absolute: absolute.to_path_buf(),
                        names,
                        handle: Arc::clone(&handle),
                        id,
                        self_name,
                        stale: false,
                        is_ref,
                    },
                );
            }
        }

        if let Some(ref verify) = pin.verify_after
            && !verify().await
        {
            handle.close();
            if let Ok(mut app) = app_arc.lock()
                && app.folders.get(relative).is_some_and(|f| f.id_token == id_token)
            {
                app.folders.shift_remove(relative);
            }
            return if is_app_closed(app_arc) { None } else { Some("moved".to_owned()) };
        }

        if is_app_closed(app_arc) {
            handle.close();
            if let Ok(mut app) = app_arc.lock()
                && app.folders.get(relative).is_some_and(|f| f.id_token == id_token)
            {
                app.folders.shift_remove(relative);
            }
        }
        None
    }

    fn handle_event(
        self: &Arc<Self>,
        app_arc: &Arc<Mutex<AppWatch>>,
        relative: &str,
        id_token: u64,
        name: Option<&str>,
    ) {
        let Ok(mut app) = app_arc.lock() else { return };
        if app.closed {
            return;
        }
        let Some(entry) = app.folders.get_mut(relative) else { return };
        if entry.id_token != id_token {
            return;
        }
        if let Some(file_name) = name {
            if entry.self_name.as_deref() == Some(file_name) {
                entry.stale = true;
            } else if !entry.names.contains(file_name) {
                return;
            }
        }
        if let Some(prev) = app.timer.take() {
            prev.abort();
        }
        app.timer_gen = app.timer_gen.wrapping_add(1);
        let timer_gen = app.timer_gen;
        let inner = Arc::clone(self);
        let app_clone = Arc::clone(app_arc);
        let sleep_fut = (self.sleep)(DESIGN_MD_WATCH_DEBOUNCE_MS);
        app.timer = Some(tokio::spawn(async move {
            sleep_fut.await;
            inner.flush_from_timer(&app_clone, timer_gen);
        }));
    }

    fn flush_from_timer(self: &Arc<Self>, app_arc: &Arc<Mutex<AppWatch>>, timer_gen: u64) {
        let matches = app_arc.lock().ok().is_some_and(|a| !a.closed && a.timer_gen == timer_gen);
        if matches {
            self.flush(app_arc);
        }
    }

    fn flush(self: &Arc<Self>, app_arc: &Arc<Mutex<AppWatch>>) {
        {
            let Ok(mut app) = app_arc.lock() else { return };
            app.timer_gen = app.timer_gen.wrapping_add(1);
            if let Some(timer) = app.timer.take() {
                timer.abort();
            }
            if app.closed {
                return;
            }
            if app.running {
                app.again = true;
                return;
            }
            app.running = true;
        }

        let inner = Arc::clone(self);
        let app_clone = Arc::clone(app_arc);
        tokio::spawn(async move {
            let code = inner.apply(&app_clone).await;
            let (closed, ws_id, app_root) = {
                let Ok(app) = app_clone.lock() else { return };
                (app.closed, app.workspace_id.clone(), app.app_root.clone())
            };
            if !closed {
                if let Some(c) = code {
                    inner.fail_app(&app_clone, &c);
                } else {
                    (inner.on_changed)(DesignSystemChanged { workspace_id: ws_id, app_root, watch_failed: false });
                }
            }
            let rerun = {
                let Ok(mut app) = app_clone.lock() else { return };
                app.running = false;
                let again = app.again && !app.closed;
                app.again = false;
                again
            };
            if rerun {
                inner.flush(&app_clone);
            }
        });
    }
}

fn is_app_closed(app_arc: &Arc<Mutex<AppWatch>>) -> bool {
    app_arc.lock().ok().is_none_or(|a| a.closed)
}

fn count_folders_locked(st: &WatcherState) -> usize {
    st.apps.values().map(|a| a.lock().ok().map_or(0, |g| g.folders.len())).sum()
}

fn evict_ref_locked(st: &mut WatcherState) -> bool {
    for app_arc in st.apps.values() {
        let Ok(mut app) = app_arc.lock() else { continue };
        let target_key = app.folders.iter().find(|(_, f)| f.is_ref).map(|(k, _)| k.clone());
        if let Some(rel) = target_key
            && let Some(removed) = app.folders.shift_remove(&rel)
        {
            removed.handle.close();
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_listener_can_close_its_watch() {
        let error_listener: Arc<Mutex<Option<WatchErrorListener>>> = Arc::default();
        let watch =
            Arc::new(NotifyWatchHandle { watcher: Mutex::new(None), error_listener: Arc::clone(&error_listener) });
        let (closes, codes) = (Arc::clone(&watch), Arc::new(Mutex::new(Vec::new())));
        let heard = Arc::clone(&codes);
        watch.on_error(Arc::new(move |code| {
            closes.close();
            heard.lock().unwrap_or_else(|e| e.into_inner()).push(code.to_owned());
        }));

        // On a thread of its own, so that a close that waits for its own listener fails the test.
        let (done, returned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            report_watch_error(&error_listener, "EIO");
            report_watch_error(&error_listener, "a closed watch is not heard");
            done.send(()).ok();
        });
        assert_eq!(returned.recv_timeout(Duration::from_secs(20)), Ok(()), "the listener closed its watch");
        assert_eq!(*codes.lock().unwrap_or_else(|e| e.into_inner()), ["EIO"]);
    }
}
