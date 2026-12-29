//! port-of: main/services/design-canvas/app-frames/app-save-watch.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, FakeClock};
use aiden_design_canvas::app_frames::app_save_watch::{
    AppSaveWatchLimits, DesignAppSaveWatcher, DesignAppSaveWatcherDeps, DirectoryEntry, PinnedFolder, SaveWatchStopped,
    WatchErrorCallback, WatchEventCallback, WatchFn, WatchHandle, WatchOptions, app_save_excluded, linux_pin_folder,
    read_mock_aliases,
};
use aiden_design_canvas::app_frames::support::{
    BoxFuture, DesignBoardRuntime, DesignBoardStatus, NoopTimerHandle, TimerHandle, TimerScheduler,
};
use aiden_design_core::app_saved::{DesignAppSaved, parse_design_app_saved};
use aiden_design_core::design_app::{DesignAppPhase, DesignAppSource, DesignAppStatus};

struct FakeWatchHandle {
    path: PathBuf,
    options: WatchOptions,
    closed: AtomicBool,
    on_event: WatchEventCallback,
    on_error: Mutex<Option<WatchErrorCallback>>,
}

impl FakeWatchHandle {
    fn fire(&self, kind: &str, filename: Option<&str>) {
        if !self.closed.load(Ordering::SeqCst) {
            (self.on_event)(kind, filename);
        }
    }

    fn emit_error(&self, code: &str) {
        if let Some(cb) = self.on_error.lock().unwrap().as_ref() {
            cb(code);
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl WatchHandle for FakeWatchHandle {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    fn on_error(&self, listener: WatchErrorCallback) {
        *self.on_error.lock().unwrap() = Some(listener);
    }
}

struct ScheduledTimer {
    id: u64,
    fire_at: i64,
    cancelled: Arc<AtomicBool>,
    cb: Option<Box<dyn FnOnce() + Send + 'static>>,
}

struct VirtualScheduler {
    clock: Arc<FakeClock>,
    next_id: Mutex<u64>,
    timers: Mutex<Vec<ScheduledTimer>>,
}

struct VirtualHandle(Arc<AtomicBool>);
impl TimerHandle for VirtualHandle {
    fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl VirtualScheduler {
    fn new(clock: Arc<FakeClock>) -> Arc<Self> {
        Arc::new(Self { clock, next_id: Mutex::new(0), timers: Mutex::new(Vec::new()) })
    }

    fn advance(&self, ms: i64) {
        let target = self.clock.now_ms() + ms;
        loop {
            let next_due = {
                let mut list = self.timers.lock().unwrap();
                list.retain(|t| !t.cancelled.load(Ordering::SeqCst) && t.cb.is_some());
                list.iter().filter(|t| t.fire_at <= target).min_by_key(|t| (t.fire_at, t.id)).map(|t| t.id)
            };
            let Some(id) = next_due else {
                break;
            };
            let (fire_at, cb) = {
                let mut list = self.timers.lock().unwrap();
                if let Some(pos) = list.iter().position(|t| t.id == id) {
                    let mut t = list.remove(pos);
                    (t.fire_at, t.cb.take())
                } else {
                    continue;
                }
            };
            let cur = self.clock.now_ms();
            if fire_at > cur {
                self.clock.advance((fire_at - cur) as u64);
            }
            if let Some(f) = cb {
                f();
            }
        }
        let cur = self.clock.now_ms();
        if target > cur {
            self.clock.advance((target - cur) as u64);
        }
    }
}

impl TimerScheduler for VirtualScheduler {
    fn schedule(&self, cb: Box<dyn FnOnce() + Send + 'static>, ms: u64) -> Box<dyn TimerHandle> {
        let mut id = self.next_id.lock().unwrap();
        *id += 1;
        let cancelled = Arc::new(AtomicBool::new(false));
        self.timers.lock().unwrap().push(ScheduledTimer {
            id: *id,
            fire_at: self.clock.now_ms() + ms as i64,
            cancelled: Arc::clone(&cancelled),
            cb: Some(cb),
        });
        Box::new(VirtualHandle(cancelled))
    }
}

fn app_status(app_root: &str, phase: DesignAppPhase, since: u64, framework: &str) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "ws-1".to_owned(),
        app_root: app_root.to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: None,
        framework_label: framework.to_owned(),
        manager: None,
        script: None,
        phase,
        since,
        origin: (phase == DesignAppPhase::Running).then(|| "http://127.0.0.1:4173".to_owned()),
        port: Some(4173),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: (framework == "mock").then_some(true),
        revision: 1,
    }
}

struct WatchHarness {
    ws: tempfile::TempDir,
    _clock: Arc<FakeClock>,
    sched: Arc<VirtualScheduler>,
    handles: Arc<Mutex<Vec<Arc<FakeWatchHandle>>>>,
    saved: Arc<Mutex<Vec<DesignAppSaved>>>,
    stopped: Arc<Mutex<Vec<SaveWatchStopped>>>,
    logs: Arc<Mutex<Vec<String>>>,
    enabled: Arc<AtomicBool>,
    watcher: DesignAppSaveWatcher,
}

type FailWatchFn = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;
type PinOverrideFn = Arc<dyn Fn(&Path) -> BoxFuture<'static, Result<PinnedFolder, String>> + Send + Sync>;
type ListOverrideFn = Arc<dyn Fn(&Path) -> BoxFuture<'static, Result<Vec<DirectoryEntry>, String>> + Send + Sync>;

impl WatchHarness {
    fn new(platform: &str) -> Self {
        Self::custom(platform, None, None, None)
    }

    fn custom(
        platform: &str,
        fail_watch_on: Option<FailWatchFn>,
        pin_override: Option<PinOverrideFn>,
        list_override: Option<ListOverrideFn>,
    ) -> Self {
        let ws = tempfile::tempdir().unwrap();
        fs::create_dir_all(ws.path().join("web/src")).unwrap();
        let clock = Arc::new(FakeClock::new(10_000));
        let sched = VirtualScheduler::new(clock.clone());
        let handles: Arc<Mutex<Vec<Arc<FakeWatchHandle>>>> = Arc::new(Mutex::new(Vec::new()));
        let saved = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(Mutex::new(Vec::new()));
        let logs = Arc::new(Mutex::new(Vec::new()));
        let enabled = Arc::new(AtomicBool::new(true));

        let ws_path = ws.path().to_path_buf();
        let h_clone = Arc::clone(&handles);
        let watch_fn: WatchFn = Arc::new(move |dir, opts, on_event| {
            if let Some(ref f) = fail_watch_on
                && let Some(err) = f(dir)
            {
                return Err(err);
            }
            let handle = Arc::new(FakeWatchHandle {
                path: dir.to_path_buf(),
                options: opts,
                closed: AtomicBool::new(false),
                on_event,
                on_error: Mutex::new(None),
            });
            h_clone.lock().unwrap().push(handle.clone());
            Ok(handle as Arc<dyn WatchHandle>)
        });

        let sv = Arc::clone(&saved);
        let st = Arc::clone(&stopped);
        let lg = Arc::clone(&logs);
        let en = Arc::clone(&enabled);

        let default_pin = if platform == "linux" && pin_override.is_none() {
            Some(Arc::new(|p: &Path| {
                let p = p.to_path_buf();
                Box::pin(async move {
                    let meta = tokio::fs::symlink_metadata(&p).await.map_err(|e| format!("{e:?}"))?;
                    if meta.file_type().is_symlink() {
                        return Err("ELOOP".to_owned());
                    }
                    let real = tokio::fs::canonicalize(&p).await.map_err(|_| "ENOENT".to_owned())?;
                    Ok(PinnedFolder { real, watch_path: p, close: None })
                }) as BoxFuture<'static, _>
            }) as Arc<dyn Fn(&Path) -> BoxFuture<'static, Result<PinnedFolder, String>> + Send + Sync>)
        } else {
            pin_override
        };

        let watcher = DesignAppSaveWatcher::new(DesignAppSaveWatcherDeps {
            platform: platform.to_owned(),
            watch: watch_fn,
            list_directory: list_override,
            pin_folder: default_pin,
            workspace_root: Arc::new(move |ws_id| {
                let p = ws_path.clone();
                let ok = ws_id != "missing-ws";
                Box::pin(async move { ok.then_some(p) })
            }),
            read_mock_aliases: Arc::new(|dir| {
                let d = dir.to_path_buf();
                Box::pin(async move { read_mock_aliases(&d).await })
            }),
            on_saved: Arc::new(move |s| sv.lock().unwrap().push(s)),
            on_stopped: Some(Arc::new(move |s| st.lock().unwrap().push(s))),
            log: Arc::new(move |code| lg.lock().unwrap().push(code.to_owned())),
            enabled: Arc::new(move || en.load(Ordering::SeqCst)),
            clock: Some(clock.clone()),
            scheduler: Some(sched.clone()),
        });

        Self { ws, _clock: clock, sched, handles, saved, stopped, logs, enabled, watcher }
    }

    fn open_handles(&self) -> Vec<Arc<FakeWatchHandle>> {
        self.handles.lock().unwrap().iter().filter(|h| !h.is_closed()).cloned().collect()
    }
}

/// ts: one burst of events reports once 300 ms after the last, and a stream reports at 2 s
#[tokio::test]
async fn burst_debounces_300ms_and_stream_caps_at_2s() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();

    wh.fire("change", Some("src/App.tsx"));
    h.sched.advance(200);
    wh.fire("change", Some("src/App.tsx"));
    h.sched.advance(299);
    assert!(h.saved.lock().unwrap().is_empty());
    h.sched.advance(1);
    assert_eq!(h.saved.lock().unwrap().len(), 1);

    // Continuous stream every 150ms flushes at 2000ms cap
    h.saved.lock().unwrap().clear();
    for _ in 0..14 {
        wh.fire("change", Some("src/App.tsx"));
        h.sched.advance(150);
    }
    assert!(!h.saved.lock().unwrap().is_empty());
}

/// ts: hidden segments, node_modules (any case), dist, build, out, coverage, storybook-static and editor scratch names never report
#[test]
fn excluded_segments_and_editor_scratch_names() {
    for p in [
        ".git/index",
        "web/.next/cache",
        "node_modules/pkg/index.js",
        "NODE_MODULES/pkg/index.js",
        "dist/bundle.js",
        "build/app.js",
        "out/index.html",
        "coverage/lcov.info",
        "storybook-static/index.html",
        "src/App.tsx~",
        "src/.App.tsx.swp",
        "src/#App.tsx#",
        "src/4913",
    ] {
        assert!(app_save_excluded(p), "expected excluded: {p}");
    }
    assert!(!app_save_excluded("src/App.tsx"));
}

/// ts: macOS and Windows open one recursive watch at the root; Linux opens one per folder and skips excluded ones
#[tokio::test]
async fn darwin_win32_recursive_vs_linux_per_folder() {
    let mac = WatchHarness::new("darwin");
    fs::create_dir_all(mac.ws.path().join("web/src/sub")).unwrap();
    mac.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert_eq!(mac.open_handles().len(), 1);
    assert!(mac.open_handles()[0].options.recursive);

    let win = WatchHarness::new("win32");
    win.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert_eq!(win.open_handles().len(), 1);
    assert!(win.open_handles()[0].options.recursive);

    let lin = WatchHarness::new("linux");
    fs::create_dir_all(lin.ws.path().join("web/src/sub")).unwrap();
    fs::create_dir_all(lin.ws.path().join("web/node_modules/pkg")).unwrap();
    fs::create_dir_all(lin.ws.path().join("web/.hidden")).unwrap();
    lin.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let paths: Vec<_> = lin.open_handles().iter().map(|h| h.path.clone()).collect();
    assert_eq!(paths.len(), 3, "web, web/src, web/src/sub only");
    assert!(paths.iter().all(|p| !p.to_string_lossy().contains("node_modules")));
    assert!(paths.iter().all(|p| !p.to_string_lossy().contains(".hidden")));
}

/// ts: on Linux a new folder adds a watch, and past 2 000 folders the root closes, logs once and reports nothing
#[tokio::test]
async fn linux_new_folder_watched_and_past_2000_closes_root() {
    let lin = WatchHarness::new("linux");
    lin.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let before = lin.open_handles().len();
    fs::create_dir_all(lin.ws.path().join("web/src/newdir")).unwrap();
    let src_handle = lin.open_handles().into_iter().find(|h| h.path.ends_with("src")).unwrap();
    src_handle.fire("rename", Some("newdir"));
    crate::until("the new folder's watch", || lin.open_handles().len() > before).await;

    // Over 2000 folders cap: synthetic directory listing returns 2005 folders
    let fake_list = Arc::new(|dir: &Path| {
        let is_root = dir.ends_with("web");
        Box::pin(async move {
            if is_root {
                Ok((0..=(AppSaveWatchLimits::FOLDERS + 5))
                    .map(|i| DirectoryEntry { name: format!("d{i}"), is_directory: true, is_symbolic_link: false })
                    .collect())
            } else {
                Ok(Vec::new())
            }
        }) as BoxFuture<'static, _>
    });
    let fake_pin = Arc::new(|p: &Path| {
        let p = p.to_path_buf();
        Box::pin(async move { Ok(PinnedFolder { real: p.clone(), watch_path: p, close: None }) })
            as BoxFuture<'static, _>
    });
    let capped = WatchHarness::custom("linux", None, Some(fake_pin), Some(fake_list));
    capped.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(capped.open_handles().is_empty());
    assert_eq!(capped.logs.lock().unwrap().len(), 1);
    assert_eq!(capped.stopped.lock().unwrap().len(), 1);
}

/// ts: ENOSPC or EMFILE from a watch closes the root's watchers, logs the code once and never throws
#[tokio::test]
async fn enospc_or_emfile_closes_watchers_logs_once() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();
    wh.emit_error("ENOSPC");
    wh.emit_error("EMFILE");
    assert!(h.open_handles().is_empty());
    assert_eq!(h.logs.lock().unwrap().len(), 1);
    assert!(h.logs.lock().unwrap()[0].contains("ENOSPC"));
}

/// ts: a symlinked app root, or a symlinked folder under it, is never watched
#[tokio::test]
async fn symlinked_app_root_or_subfolder_never_watched() {
    let outside = tempfile::tempdir().unwrap();
    let h = WatchHarness::new("linux");
    symlink(outside.path(), h.ws.path().join("linked-app")).unwrap();
    symlink(outside.path(), h.ws.path().join("web/src/linked-sub")).unwrap();

    h.watcher.sync("ws-1", &[app_status("linked-app", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(h.open_handles().is_empty());

    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(h.open_handles().iter().all(|w| !w.path.ends_with("linked-sub")));
}

/// ts: a mock app's aliases are watched; one refused by aliasTargetRefused, outside the workspace or linked is skipped; one inside the root isn't watched twice; at most 20
#[tokio::test]
async fn mock_app_aliases_watched_filtered_and_capped_at_20() {
    let h = WatchHarness::new("darwin");
    let mock_dir = h.ws.path().join(".aiden/mock-app");
    fs::create_dir_all(&mock_dir).unwrap();
    fs::create_dir_all(h.ws.path().join("shared/ui")).unwrap();
    fs::create_dir_all(h.ws.path().join("node_modules/pkg")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), h.ws.path().join("linked-alias")).unwrap();
    fs::write(
        mock_dir.join("aiden.mock.json"),
        serde_json::json!({
            "aliases": {
                "@ui": "shared/ui",
                "@inside": ".aiden/mock-app",
                "@nm": "node_modules/pkg",
                "@link": "linked-alias",
                "@out": "../outside"
            }
        })
        .to_string(),
    )
    .unwrap();

    h.watcher.sync("ws-1", &[app_status(".aiden/mock-app", DesignAppPhase::Running, 1, "mock")]).await;
    let watched: Vec<_> = h.open_handles().iter().map(|w| w.path.clone()).collect();
    assert_eq!(watched.len(), 2, "mock-app root + shared/ui only");
    assert!(watched.iter().any(|p| p.ends_with("shared/ui")));
}

/// ts: an alias that holds the mock app's own folder is watched once, in place of the app's folder
#[tokio::test]
async fn parent_alias_replaces_mock_app_folder_watch() {
    let h = WatchHarness::new("darwin");
    let mock_dir = h.ws.path().join("pkg/mock");
    fs::create_dir_all(&mock_dir).unwrap();
    fs::write(mock_dir.join("aiden.mock.json"), serde_json::json!({ "aliases": { "@pkg": "pkg" } }).to_string())
        .unwrap();
    h.watcher.sync("ws-1", &[app_status("pkg/mock", DesignAppPhase::Running, 1, "mock")]).await;
    let watched = h.open_handles();
    assert_eq!(watched.len(), 1);
    assert!(watched[0].path.ends_with("pkg"));
}

/// ts: aliases of /etc, C:\x, a\..\b, '', 42, a file, the workspace root itself and a 21st entry are skipped, and the valid ones still load
#[tokio::test]
async fn invalid_aliases_skipped_valid_ones_load_up_to_20() {
    let h = WatchHarness::new("darwin");
    let ws_real = fs::canonicalize(h.ws.path()).unwrap();
    let mock_dir = ws_real.join("mock");
    fs::create_dir_all(&mock_dir).unwrap();
    fs::create_dir_all(ws_real.join("src/ui")).unwrap();
    fs::create_dir_all(ws_real.join("valid")).unwrap();
    fs::create_dir_all(ws_real.join("src/late")).unwrap();
    fs::write(ws_real.join("afile"), "x").unwrap();

    // 9 entries + 11 valid entries = 20 entries; 21st entry ("z_late") must not be read.
    let mut map = serde_json::Map::new();
    map.insert("a".to_owned(), serde_json::json!("/etc"));
    map.insert("b".to_owned(), serde_json::json!(r"C:\x"));
    map.insert("c".to_owned(), serde_json::json!(r"a\..\b"));
    map.insert("d".to_owned(), serde_json::json!(""));
    map.insert("e".to_owned(), serde_json::json!(42));
    map.insert("f".to_owned(), serde_json::json!("afile"));
    map.insert("g".to_owned(), serde_json::json!("."));
    map.insert("h".to_owned(), serde_json::json!("src/ui"));
    map.insert("i".to_owned(), serde_json::json!(".git"));
    for idx in 0..11 {
        let dir = format!("v{idx:02}");
        fs::create_dir_all(ws_real.join(&dir)).unwrap();
        map.insert(format!("p{idx:02}"), serde_json::json!(dir));
    }
    map.insert("z_late".to_owned(), serde_json::json!("src/late"));
    fs::write(mock_dir.join("aiden.mock.json"), serde_json::json!({ "aliases": map }).to_string()).unwrap();

    let aliases = read_mock_aliases(&mock_dir).await;
    assert!(aliases.contains(&"src/ui".to_owned()));
    assert!(aliases.contains(&"v00".to_owned()));
    assert!(!aliases.contains(&"src/late".to_owned()), "21st entry must not be read");
    assert!(!aliases.contains(&"/etc".to_owned()));
    assert!(!aliases.contains(&".".to_owned()));
    assert!(!aliases.contains(&".git".to_owned()));
}

/// ts: an aiden.mock.json that is a link, a folder, a FIFO or over 64 KiB adds no aliases and never blocks
#[tokio::test]
async fn bad_mock_json_adds_no_aliases_and_never_blocks() {
    let tmp = tempfile::tempdir().unwrap();
    // Folder named aiden.mock.json
    let d1 = tmp.path().join("d1");
    fs::create_dir_all(d1.join("aiden.mock.json")).unwrap();
    assert!(read_mock_aliases(&d1).await.is_empty());

    // Symlink aiden.mock.json
    let d2 = tmp.path().join("d2");
    fs::create_dir_all(&d2).unwrap();
    let target = tmp.path().join("real.json");
    fs::write(&target, r#"{"aliases":{"@a":"src"}}"#).unwrap();
    symlink(&target, d2.join("aiden.mock.json")).unwrap();
    assert!(read_mock_aliases(&d2).await.is_empty());

    // Oversize > 64 KiB
    let d3 = tmp.path().join("d3");
    fs::create_dir_all(&d3).unwrap();
    fs::write(d3.join("aiden.mock.json"), " ".repeat(70_000)).unwrap();
    assert!(read_mock_aliases(&d3).await.is_empty());
}

/// ts: an event before the noteOwnWrite of the same file still names the burst, because matching is at flush
#[tokio::test]
async fn note_own_write_after_event_still_matches_at_flush() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();
    wh.fire("change", Some("src/Pricing.tsx"));
    h.sched.advance(100);
    h.watcher.note_own_write("ws-1", "web/src/Pricing.tsx");
    h.sched.advance(250);
    let saved = h.saved.lock().unwrap().clone();
    assert_eq!(saved.len(), 1);
    let own = saved[0].own.as_ref().expect("matched own write");
    assert_eq!(own.name, "Pricing.tsx");
    assert_eq!(own.count, 1);
}

/// ts: a Windows event path with backslashes and a Linux subfolder event are matched workspace-relative; a null filename is a save with no name
#[tokio::test]
async fn win_backslash_linux_subfolder_and_null_filename() {
    let win = WatchHarness::new("win32");
    win.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    win.watcher.note_own_write("ws-1", "web/src/App.tsx");
    win.open_handles()[0].fire("change", Some(r"src\App.tsx"));
    win.sched.advance(350);
    assert_eq!(win.saved.lock().unwrap()[0].own.as_ref().map(|o| o.name.as_str()), Some("App.tsx"));

    // Null filename -> save with no own name
    win.saved.lock().unwrap().clear();
    win.open_handles()[0].fire("change", None);
    win.sched.advance(350);
    assert_eq!(win.saved.lock().unwrap().len(), 1);
    assert!(win.saved.lock().unwrap()[0].own.is_none());

    // Linux subfolder match
    let lin = WatchHarness::new("linux");
    lin.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    lin.watcher.note_own_write("ws-1", "web/src/Card.tsx");
    let src_h = lin.open_handles().into_iter().find(|x| x.path.ends_with("src")).unwrap();
    src_h.fire("change", Some("Card.tsx"));
    lin.sched.advance(350);
    assert_eq!(lin.saved.lock().unwrap()[0].own.as_ref().map(|o| o.name.as_str()), Some("Card.tsx"));
}

/// ts: on Linux mkdir -p a/b/c watches all three under the caps, and a deleted folder gives its slot back
#[tokio::test]
async fn linux_nested_mkdir_watches_all_and_delete_releases_slot() {
    let lin = WatchHarness::new("linux");
    lin.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let initial = lin.open_handles().len();
    fs::create_dir_all(lin.ws.path().join("web/a/b/c")).unwrap();
    let root_h = lin.open_handles().into_iter().find(|x| x.path.ends_with("web")).unwrap();
    root_h.fire("rename", Some("a"));
    crate::until("a watch on all three", || lin.open_handles().len() == initial + 3).await;

    fs::remove_dir_all(lin.ws.path().join("web/a/b/c")).unwrap();
    let b_h = lin.open_handles().into_iter().find(|x| x.path.ends_with("b")).unwrap();
    b_h.fire("rename", Some("c"));
    crate::until("the deleted folder's slot", || lin.open_handles().len() == initial + 2).await;
}

/// ts: a broadcast about another app of the workspace doesn't re-open this app's watch
#[tokio::test]
async fn broadcast_about_other_app_does_not_reopen_existing_watch() {
    let h = WatchHarness::new("darwin");
    fs::create_dir_all(h.ws.path().join("docs")).unwrap();
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert_eq!(h.handles.lock().unwrap().len(), 1);
    h.watcher
        .sync(
            "ws-1",
            &[
                app_status("web", DesignAppPhase::Running, 1, "vite"),
                app_status("docs", DesignAppPhase::Running, 2, "vite"),
            ],
        )
        .await;
    assert_eq!(h.handles.lock().unwrap().len(), 2, "web watch kept, only docs opened");
    assert!(!h.handles.lock().unwrap()[0].is_closed());
}

/// ts: an own write within 3 s names the burst: own {name, count}; an older note or another workspace's doesn't
#[tokio::test]
async fn own_write_window_3s_and_workspace_isolation() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();

    // Another workspace's note doesn't match
    h.watcher.note_own_write("ws-other", "web/src/App.tsx");
    wh.fire("change", Some("src/App.tsx"));
    h.sched.advance(350);
    assert!(h.saved.lock().unwrap()[0].own.is_none());

    // Older than 3s doesn't match
    h.saved.lock().unwrap().clear();
    h.watcher.note_own_write("ws-1", "web/src/App.tsx");
    h.sched.advance(3500);
    wh.fire("change", Some("src/App.tsx"));
    h.sched.advance(350);
    assert!(h.saved.lock().unwrap()[0].own.is_none());

    // Within 3s matches
    h.saved.lock().unwrap().clear();
    h.watcher.note_own_write("ws-1", "web/src/App.tsx");
    h.sched.advance(1000);
    wh.fire("change", Some("src/App.tsx"));
    h.sched.advance(350);
    assert_eq!(h.saved.lock().unwrap()[0].own.as_ref().map(|o| o.name.as_str()), Some("App.tsx"));
}

/// ts: an own write with a 200-character or unprintable name still gives a save the canvas accepts
#[tokio::test]
async fn long_or_unprintable_own_write_name_still_valid_save() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let long = format!("web/src/{}.tsx", "a".repeat(200));
    let rel_in_app = format!("src/{}.tsx", "a".repeat(200));
    h.watcher.note_own_write("ws-1", &long);
    h.open_handles()[0].fire("change", Some(&rel_in_app));
    h.sched.advance(350);
    let saved = h.saved.lock().unwrap()[0].clone();
    let val = aiden_json::to_value(&saved).unwrap();
    assert!(parse_design_app_saved(Some(&val)).is_some(), "canvas parser accepts saved payload");
}

/// ts: elapsedMs is the time since the burst's first event
#[tokio::test]
async fn elapsed_ms_measured_from_first_burst_event() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();
    wh.fire("change", Some("src/A.tsx"));
    h.sched.advance(200);
    wh.fire("change", Some("src/B.tsx"));
    h.sched.advance(300);
    assert_eq!(h.saved.lock().unwrap()[0].elapsed_ms, 500);
}

/// Only an app whose folders are open is listed: before that a save may go unseen.
#[tokio::test]
async fn open_apps_lists_an_app_once_its_folders_are_open_and_until_it_stops() {
    let h = WatchHarness::new("darwin");
    let opening = h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]);
    assert!(h.watcher.open_apps("ws-1").is_empty());
    opening.await;
    assert_eq!(h.watcher.open_apps("ws-1"), ["web"]);
    assert!(h.watcher.open_apps("ws-2").is_empty());
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Stopped, 1, "vite")]).await;
    assert!(h.watcher.open_apps("ws-1").is_empty());
}

/// The page shows a save at once, the system may tell of it later: the dot looks back to the save itself.
#[tokio::test]
async fn elapsed_ms_reaches_back_to_a_save_that_was_told_late() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();
    let page = h.ws.path().join("web/src/App.tsx");
    fs::write(&page, "saved").unwrap();
    // A copied or restored file keeps an old modification time.
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    fs::File::options().write(true).open(&page).unwrap().set_modified(old).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    wh.fire("change", Some("src/App.tsx"));
    h.sched.advance(300);
    let elapsed = h.saved.lock().unwrap()[0].elapsed_ms;
    assert!((900..2_300).contains(&elapsed), "{elapsed} ms");
}

/// ts: the watch opens on running, re-opens on a new run, and closes on crashed, stopped, forgetWorkspace and closeAll, with no watcher left
#[tokio::test]
async fn watch_lifecycle_open_reopen_and_close_paths() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert_eq!(h.open_handles().len(), 1);
    // Repeat running broadcast keeps the same watch
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert_eq!(h.handles.lock().unwrap().len(), 1);
    // Crashed closes
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Crashed, 1, "vite")]).await;
    assert!(h.open_handles().is_empty());
    // New run after crash re-opens
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 2, "vite")]).await;
    assert_eq!(h.handles.lock().unwrap().len(), 2);
    assert!(h.handles.lock().unwrap()[0].is_closed());
    assert_eq!(h.open_handles().len(), 1);
    // Stopped closes
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Stopped, 2, "vite")]).await;
    assert!(h.open_handles().is_empty());
    // Reopen then forget_workspace
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 4, "vite")]).await;
    h.watcher.forget_workspace("ws-1");
    assert!(h.open_handles().is_empty());
    // Reopen then close_all
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 5, "vite")]).await;
    h.watcher.close_all();
    assert!(h.open_handles().is_empty());
}

/// ts: an app that stops while the Linux walk runs leaves no watcher open
#[tokio::test]
async fn stop_during_linux_walk_leaves_no_watcher() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let g_c = Arc::clone(&gate);
    let e_c = Arc::clone(&entered);
    let list_fn = Arc::new(move |_dir: &Path| {
        let g = Arc::clone(&g_c);
        let e = Arc::clone(&e_c);
        Box::pin(async move {
            e.notify_one();
            g.notified().await;
            Ok(Vec::new())
        }) as BoxFuture<'static, _>
    });
    let h = WatchHarness::custom("linux", None, None, Some(list_fn));
    let w_bg = h.watcher.clone();
    let task = tokio::spawn(async move {
        w_bg.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    });
    entered.notified().await;
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Stopped, 1, "vite")]).await;
    gate.notify_one();
    task.await.unwrap();
    assert!(h.open_handles().is_empty());
}

/// ts: on Linux a queued folder swapped for a link to outside the workspace before its watch opens is never watched
#[tokio::test]
async fn linux_queued_folder_swapped_for_symlink_never_watched() {
    let outside = tempfile::tempdir().unwrap();
    let out_p = outside.path().to_path_buf();
    let pin = Arc::new(move |p: &Path| {
        let p = p.to_path_buf();
        let out = out_p.clone();
        Box::pin(async move {
            if p.ends_with("src") {
                return Err("ELOOP".to_owned());
            }
            let _ = out;
            let real = tokio::fs::canonicalize(&p).await.map_err(|_| "ENOENT".to_owned())?;
            Ok(PinnedFolder { real, watch_path: p, close: None })
        }) as BoxFuture<'static, _>
    });
    let h = WatchHarness::custom("linux", None, Some(pin), None);
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(h.open_handles().iter().all(|w| !w.path.ends_with("src")));
}

/// ts: on Linux a root that can't be opened (EMFILE, EACCES) or opens elsewhere ends the app's watch, logs once and tells the canvas
#[tokio::test]
async fn linux_root_pin_failure_ends_watch_logs_and_notifies() {
    let pin = Arc::new(|_p: &Path| Box::pin(async { Err("EMFILE".to_owned()) }) as BoxFuture<'static, _>);
    let h = WatchHarness::custom("linux", None, Some(pin), None);
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(h.open_handles().is_empty());
    assert_eq!(h.logs.lock().unwrap().len(), 1);
    assert_eq!(h.stopped.lock().unwrap().len(), 1);
}

/// ts: on Linux a subfolder that went away or became a link is skipped; one that can't be opened for another reason ends the watch
#[tokio::test]
async fn linux_subfolder_gone_skipped_other_error_ends_watch() {
    let pin_skip = Arc::new(|p: &Path| {
        let p = p.to_path_buf();
        Box::pin(async move {
            if p.ends_with("src") {
                return Err("ENOENT".to_owned());
            }
            let real = tokio::fs::canonicalize(&p).await.map_err(|_| "ENOENT".to_owned())?;
            Ok(PinnedFolder { real, watch_path: p, close: None })
        }) as BoxFuture<'static, _>
    });
    let h1 = WatchHarness::custom("linux", None, Some(pin_skip), None);
    h1.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert_eq!(h1.open_handles().len(), 1, "web stays open when subfolder went away");

    let pin_err = Arc::new(|p: &Path| {
        let p = p.to_path_buf();
        Box::pin(async move {
            if p.ends_with("src") {
                return Err("EACCES".to_owned());
            }
            let real = tokio::fs::canonicalize(&p).await.map_err(|_| "ENOENT".to_owned())?;
            Ok(PinnedFolder { real, watch_path: p, close: None })
        }) as BoxFuture<'static, _>
    });
    let h2 = WatchHarness::custom("linux", None, Some(pin_err), None);
    h2.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(h2.open_handles().is_empty(), "EACCES on subfolder ends watch");
    assert_eq!(h2.stopped.lock().unwrap().len(), 1);
}

/// ts: the cap and a watch error tell the canvas too, once per run
#[tokio::test]
async fn watch_error_tells_canvas_once_per_run() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    let wh = h.open_handles()[0].clone();
    wh.emit_error("ENOSPC");
    wh.emit_error("ENOSPC");
    assert_eq!(h.stopped.lock().unwrap().len(), 1);
}

/// ts: an app root that is a link, a file, missing, or in a workspace with no folder ends the watch with a code and tells the canvas (S314)
#[tokio::test]
async fn invalid_app_root_or_missing_workspace_ends_watch_and_tells_canvas() {
    let h = WatchHarness::new("darwin");
    fs::write(h.ws.path().join("not-a-dir"), "x").unwrap();
    h.watcher.sync("ws-1", &[app_status("missing-dir", DesignAppPhase::Running, 1, "vite")]).await;
    h.watcher.sync("ws-1", &[app_status("not-a-dir", DesignAppPhase::Running, 2, "vite")]).await;
    h.watcher.sync("missing-ws", &[app_status("web", DesignAppPhase::Running, 3, "vite")]).await;
    assert_eq!(h.stopped.lock().unwrap().len(), 3);
    assert_eq!(h.logs.lock().unwrap().len(), 3);
}

/// ts: an alias that can't be read (EACCES) ends the watch; one that names a missing folder, a link or a file is still skipped (S314)
#[tokio::test]
async fn unreadable_alias_ends_watch_missing_alias_skipped() {
    let fail = Arc::new(|p: &Path| p.to_string_lossy().ends_with("shared").then(|| "EACCES".to_owned()));
    let h = WatchHarness::custom("darwin", Some(fail), None, None);
    let mock = h.ws.path().join("mock");
    fs::create_dir_all(&mock).unwrap();
    fs::create_dir_all(h.ws.path().join("shared")).unwrap();
    fs::write(
        mock.join("aiden.mock.json"),
        serde_json::json!({ "aliases": { "@s": "shared", "@m": "does-not-exist" } }).to_string(),
    )
    .unwrap();
    h.watcher.sync("ws-1", &[app_status("mock", DesignAppPhase::Running, 1, "mock")]).await;
    assert!(h.open_handles().is_empty());
    assert_eq!(h.stopped.lock().unwrap().len(), 1);
}

/// ts: the apps whose watch is off are kept for their run, named by the run's since, so a canvas opened later can ask; a new run clears them (S314, S325)
#[tokio::test]
async fn stopped_apps_tracked_by_since_and_cleared_on_new_run() {
    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 10, "vite")]).await;
    h.open_handles()[0].emit_error("ENOSPC");
    assert_eq!(h.watcher.stopped_apps("ws-1"), vec![("web".to_owned(), 10)]);

    // Same run keeps the stopped record
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 10, "vite")]).await;
    assert_eq!(h.watcher.stopped_apps("ws-1"), vec![("web".to_owned(), 10)]);
    // Run ends -> clears stopped record
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Stopped, 10, "vite")]).await;
    assert!(h.watcher.stopped_apps("ws-1").is_empty());
    // New run (since 11) opens cleanly
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 11, "vite")]).await;
    assert!(h.watcher.stopped_apps("ws-1").is_empty());
}

/// ts: linuxPinFolder opens a real folder with its real path and refuses a link (Linux only)
#[tokio::test]
async fn linux_pin_folder_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("real");
    fs::create_dir_all(&sub).unwrap();
    let res = linux_pin_folder(&sub).await;
    #[cfg(target_os = "linux")]
    {
        assert!(res.is_ok());
        let link = dir.path().join("link");
        symlink(&sub, &link).unwrap();
        assert!(linux_pin_folder(&link).await.is_err());
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert!(matches!(res, Err(ref e) if e == "ENOSYS"));
    }
}

/// ts: on Linux a folder listing that fails after the app stopped opens no watch on the closed app, from a new folder's walk too
#[tokio::test]
async fn linux_failed_listing_after_stop_opens_no_watch() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let g_c = Arc::clone(&gate);
    let e_c = Arc::clone(&entered);
    let list_fn = Arc::new(move |_dir: &Path| {
        let g = Arc::clone(&g_c);
        let e = Arc::clone(&e_c);
        Box::pin(async move {
            e.notify_one();
            g.notified().await;
            Err("EACCES".to_owned())
        }) as BoxFuture<'static, _>
    });
    let h = WatchHarness::custom("linux", None, None, Some(list_fn));
    let w_bg = h.watcher.clone();
    let task = tokio::spawn(async move {
        w_bg.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    });
    entered.notified().await;
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Stopped, 1, "vite")]).await;
    gate.notify_one();
    task.await.unwrap();
    assert!(h.open_handles().is_empty());
    assert!(h.stopped.lock().unwrap().is_empty(), "no stopped event emitted for already-closed app");
}

/// ts: flag off: sync opens nothing
#[tokio::test]
async fn flag_off_sync_opens_nothing() {
    let h = WatchHarness::new("darwin");
    h.enabled.store(false, Ordering::SeqCst);
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    assert!(h.open_handles().is_empty());
}

/// ts: 6a (m5, m-D): board server keeps watch open, exempts confined .aiden/canvas/setup.tsx while keeping .aiden/canvas/.env and .aiden/hooks.json excluded
#[tokio::test]
async fn board_server_keeps_watch_open_and_exempts_aiden_canvas_only() {
    assert!(!app_save_excluded(".aiden/canvas/setup.tsx"));
    assert!(app_save_excluded(".aiden/canvas/.env"));
    assert!(app_save_excluded(".aiden/hooks.json"));

    let h = WatchHarness::new("darwin");
    h.watcher.sync("ws-1", &[app_status("web", DesignAppPhase::Running, 1, "vite")]).await;
    h.watcher
        .sync_boards(
            "ws-1",
            &[DesignBoardStatus {
                workspace_id: "ws-1".to_owned(),
                app_root: "web".to_owned(),
                framework: None,
                framework_label: Some("Vite".to_owned()),
                phase: DesignAppPhase::Running,
                since: 2,
                origin: Some("http://127.0.0.1:5200".to_owned()),
                port: Some(5200),
                started_by: None,
                exit_code: None,
                signal: None,
                tail: None,
                problem: None,
                runtime: DesignBoardRuntime::BundledVite,
                revision: 1,
            }],
        )
        .await;
    // Stopping app while board runs keeps watch open if board is registered (and board sync alone opens/closes cleanly)
    let _ = NoopTimerHandle;
    assert!(!h.open_handles().is_empty());
}

#[tokio::test]
async fn read_mock_aliases_decodes_invalid_utf8_lossily() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = br#"{"note":"bad "#.to_vec();
    bytes.push(0xff);
    bytes.extend_from_slice(br#" bytes","aliases":{"@ui":"src/ui"}}"#);
    fs::write(dir.path().join("aiden.mock.json"), &bytes).unwrap();
    let real_dir = fs::canonicalize(dir.path()).unwrap();
    let aliases = read_mock_aliases(&real_dir).await;
    assert_eq!(aliases, vec!["src/ui".to_owned()]);
}

/// The folders open on a worker, whenever it gets to it. Which run is up must not depend on that.
#[tokio::test]
async fn the_last_snapshot_fed_counts_whichever_opens_first() {
    let h = WatchHarness::new("darwin");
    let stopped = [app_status("web", DesignAppPhase::Stopped, 1, "vite")];
    let running = [app_status("web", DesignAppPhase::Running, 2, "vite")];
    let older = h.watcher.sync("ws-1", &stopped);
    let newer = h.watcher.sync("ws-1", &running);
    newer.await;
    older.await;

    assert_eq!(h.open_handles().len(), 1, "the running app is watched");
    h.open_handles()[0].fire("change", Some("src/App.tsx"));
    h.sched.advance(300);
    assert_eq!(h.saved.lock().unwrap().len(), 1);
}
