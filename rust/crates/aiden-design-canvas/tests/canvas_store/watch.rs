//! port-of: main/services/design-canvas/watch.test.ts

use std::collections::{BTreeSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::canvas_store::watch::{
    DESIGN_NEIGHBOURHOOD_LIMIT, DESIGN_OWN_WRITE_WINDOW_MS, DESIGN_WATCH_DEBOUNCE_MS, DESIGN_WATCH_LIMIT,
    DesignFileWatcher, DesignFileWatcherDeps, DesignFilesChanged, NotingHook, WatchAllowedFn, WatchBackend,
    WatchFolderOptions, WatchHandle, WatchListener, default_native_watch_backend,
};
use tempfile::TempDir;

async fn sleep_ms(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// Gives the native OS watcher stream a moment to attach before test writes begin.
async fn stream_started() {
    sleep_ms(120).await;
}

/// Waits up to two seconds for a condition to become true.
async fn eventually<F>(mut check: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_millis(2_500);
    while !check() && tokio::time::Instant::now() < deadline {
        sleep_ms(20).await;
    }
}

async fn workspace(files: &[(&str, &str)], settle: bool) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    for (rel, content) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent).await.unwrap();
        }
        tokio::fs::write(&full, content).await.unwrap();
    }
    if settle {
        sleep_ms(50).await;
    }
    (dir, root)
}

struct CountingHandle {
    inner: Arc<dyn WatchHandle>,
    open: Arc<AtomicIsize>,
    closed: AtomicBool,
}

impl WatchHandle for CountingHandle {
    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.open.fetch_sub(1, Ordering::AcqRel);
            self.inner.close();
        }
    }
}

struct NoopHandle;

impl WatchHandle for NoopHandle {
    fn close(&self) {}
}

struct RealWatcherHarness {
    instance: DesignFileWatcher,
    updates: Arc<Mutex<Vec<DesignFilesChanged>>>,
    open_count: Arc<AtomicIsize>,
}

impl RealWatcherHarness {
    fn open(&self) -> isize {
        self.open_count.load(Ordering::Acquire)
    }

    fn updates(&self) -> Vec<DesignFilesChanged> {
        self.updates.lock().unwrap().clone()
    }
}

impl Drop for RealWatcherHarness {
    fn drop(&mut self) {
        self.instance.clear_all();
    }
}

fn real_watcher(allowed: Option<WatchAllowedFn>) -> RealWatcherHarness {
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let open_count = Arc::new(AtomicIsize::new(0));
    let base_backend = default_native_watch_backend();
    let open_clone = Arc::clone(&open_count);
    let backend: WatchBackend = Arc::new(move |folder: &Path, opts: WatchFolderOptions, listener: WatchListener| {
        let handle = base_backend(folder, opts, listener)?;
        open_clone.fetch_add(1, Ordering::AcqRel);
        Ok(Arc::new(CountingHandle { inner: handle, open: Arc::clone(&open_clone), closed: AtomicBool::new(false) })
            as Arc<dyn WatchHandle>)
    });
    let updates_cb = Arc::clone(&updates);
    let instance = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_cb.lock().unwrap().push(u)),
        allowed,
        watch: Some(backend),
        debounce_ms: None,
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    RealWatcherHarness { instance, updates, open_count }
}

fn still_wall_clock() -> Arc<dyn Fn() -> f64 + Send + Sync> {
    let at = SystemClock::new().now_ms() as f64 + 60_000.0;
    Arc::new(move || at)
}

struct FakeWatcherOpts {
    allowed: Option<WatchAllowedFn>,
    now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    noting: Option<NotingHook>,
    wall_now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    debounce_ms: Option<u64>,
    own_write_window_ms: Option<u64>,
    neighbour_lookback_ms: Option<Option<f64>>,
}

impl Default for FakeWatcherOpts {
    fn default() -> Self {
        Self {
            allowed: None,
            now: None,
            noting: None,
            wall_now: None,
            debounce_ms: None,
            own_write_window_ms: None,
            neighbour_lookback_ms: Some(Some(10.0)),
        }
    }
}

struct FakeWatcherHarness {
    instance: DesignFileWatcher,
    updates: Arc<Mutex<Vec<DesignFilesChanged>>>,
    emitter: Arc<Mutex<Option<WatchListener>>>,
}

impl FakeWatcherHarness {
    fn emit(&self, filename: Option<&str>) {
        let listener = self.emitter.lock().unwrap().clone().expect("folder watcher registered");
        listener("change", filename);
    }

    fn emit_kind(&self, event: &str, filename: Option<&str>) {
        let listener = self.emitter.lock().unwrap().clone().expect("folder watcher registered");
        listener(event, filename);
    }

    fn updates(&self) -> Vec<DesignFilesChanged> {
        self.updates.lock().unwrap().clone()
    }

    fn clear_updates(&self) {
        self.updates.lock().unwrap().clear();
    }
}

impl Drop for FakeWatcherHarness {
    fn drop(&mut self) {
        self.instance.clear_all();
    }
}

fn fake_watcher(opts: FakeWatcherOpts) -> FakeWatcherHarness {
    let emitter: Arc<Mutex<Option<WatchListener>>> = Arc::new(Mutex::new(None));
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let emitter_cb = Arc::clone(&emitter);
    let backend: WatchBackend = Arc::new(move |_folder, _opts, listener| {
        *emitter_cb.lock().unwrap() = Some(listener);
        Ok(Arc::new(NoopHandle) as Arc<dyn WatchHandle>)
    });
    let updates_cb = Arc::clone(&updates);
    let lookback = opts.neighbour_lookback_ms.flatten();
    let instance = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_cb.lock().unwrap().push(u)),
        allowed: opts.allowed,
        watch: Some(backend),
        debounce_ms: Some(opts.debounce_ms.unwrap_or(5)),
        own_write_window_ms: opts.own_write_window_ms,
        now: opts.now,
        wall_now: opts.wall_now,
        neighbour_lookback_ms: lookback,
        noting: opts.noting,
    });
    FakeWatcherHarness { instance, updates, emitter }
}

fn many_files(folder: &str) -> Vec<(String, String)> {
    (0..=DESIGN_NEIGHBOURHOOD_LIMIT).map(|i| (format!("{folder}/{i}.js"), "x".to_owned())).collect()
}

#[cfg(unix)]
struct ChmodGuard {
    path: PathBuf,
    mode: u32,
}

#[cfg(unix)]
impl Drop for ChmodGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
    }
}

/// ts: five quick changes to a watched file are reported once, after the quiet period
#[tokio::test]
async fn five_quick_changes_reported_once_after_quiet_period() {
    let (_dir, root) = workspace(&[("design/hero.html", "<p>1</p>")], false).await;
    let emitter: Arc<Mutex<Option<WatchListener>>> = Arc::new(Mutex::new(None));
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let emitter_cb = Arc::clone(&emitter);
    let updates_cb = Arc::clone(&updates);
    let debounce_ms = 120;
    let instance = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_cb.lock().unwrap().push(u)),
        allowed: None,
        watch: Some(Arc::new(move |_folder, _opts, listener| {
            *emitter_cb.lock().unwrap() = Some(listener);
            Ok(Arc::new(NoopHandle) as Arc<dyn WatchHandle>)
        })),
        debounce_ms: Some(debounce_ms),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    instance.set("chat-1", &root, &["design/hero.html"]).await;
    let emit = emitter.lock().unwrap().clone().expect("the page's folder is watched");

    for _ in 0..5 {
        emit("change", Some("hero.html"));
        sleep_ms(30).await;
    }
    assert_eq!(updates.lock().unwrap().len(), 0, "each change restarts the quiet period");

    eventually(|| !updates.lock().unwrap().is_empty()).await;
    assert_eq!(
        *updates.lock().unwrap(),
        vec![DesignFilesChanged { chat_id: "chat-1".to_owned(), paths: vec!["design/hero.html".to_owned()] }]
    );

    sleep_ms(debounce_ms * 2).await;
    assert_eq!(updates.lock().unwrap().len(), 1, "reported once");
    instance.clear_all();
}

/// ts: a write to a watched file on disk is reported
#[tokio::test]
async fn write_to_watched_file_on_disk_is_reported() {
    let (_dir, root) = workspace(&[("design/hero.html", "<p>1</p>")], true).await;
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    stream_started().await;
    tokio::fs::write(root.join("design/hero.html"), "<p>2</p>").await.unwrap();
    eventually(|| !h.updates().is_empty()).await;
    assert_eq!(
        h.updates()[0],
        DesignFilesChanged { chat_id: "chat-1".to_owned(), paths: vec!["design/hero.html".to_owned()] }
    );
}

/// ts: a change to an asset in the same folder reports the watched page
#[tokio::test]
async fn change_to_asset_in_same_folder_reports_watched_page() {
    let (_dir, root) = workspace(
        &[
            ("design/hero.html", "<link rel=stylesheet href=hero.css>"),
            ("design/hero.css", "body{}"),
            ("design/assets/logo.svg", "<svg/>"),
            ("other/page.html", "<p></p>"),
        ],
        true,
    )
    .await;
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["design/hero.html", "other/page.html"]).await;
    stream_started().await;
    tokio::fs::write(root.join("design/hero.css"), "body{color:red}").await.unwrap();
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]]);

    tokio::fs::write(root.join("design/assets/logo.svg"), "<svg></svg>").await.unwrap();
    eventually(|| h.updates().len() >= 2).await;
    assert_eq!(h.updates()[1].paths, vec!["design/hero.html".to_owned()], "assets in a subfolder count too");
}

/// ts: rewriting one page reloads only that page, not the other pages in its folder
#[tokio::test]
async fn rewriting_one_page_reloads_only_that_page() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<p>hero</p>"), ("design/about.html", "<p>about</p>")], true).await;
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["design/hero.html", "design/about.html"]).await;
    stream_started().await;
    tokio::fs::write(root.join("design/hero.html"), "<p>hero 2</p>").await.unwrap();
    eventually(|| !h.updates().is_empty()).await;
    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 100).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]]);
}

/// ts: the canvas's own write to a page is reported only to other chats, and the page's next change is reported
#[tokio::test]
async fn canvas_own_write_reported_only_to_other_chats() {
    let (_dir, root) = workspace(&[("design/hero.html", "<h1>Ship faster</h1>")], true).await;
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    h.instance.set("chat-2", &root, &["design/hero.html"]).await;
    stream_started().await;

    let file = root.join("design/hero.html");
    let settle = h.instance.own_write("chat-1", "design/hero.html", "<h1>Ship sooner</h1>");
    tokio::fs::write(&file, "<h1>Ship sooner</h1>").await.unwrap();
    tokio::fs::write(&file, "<h1>Ship sooner</h1>").await.unwrap();
    settle(true);

    eventually(|| h.updates().iter().any(|u| u.chat_id == "chat-2")).await;
    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 200).await;
    let unique: BTreeSet<(String, Vec<String>)> = h.updates().into_iter().map(|u| (u.chat_id, u.paths)).collect();
    assert_eq!(
        unique,
        BTreeSet::from([("chat-2".to_owned(), vec!["design/hero.html".to_owned()])]),
        "the chat that wrote already shows its words; another chat's frame does not"
    );

    tokio::fs::write(&file, "<h1>Ship today</h1>").await.unwrap();
    eventually(|| h.updates().iter().any(|u| u.chat_id == "chat-1")).await;
    let chat1_paths: Vec<Vec<String>> =
        h.updates().into_iter().filter(|u| u.chat_id == "chat-1").map(|u| u.paths).collect();
    assert_eq!(chat1_paths, vec![vec!["design/hero.html".to_owned()]]);

    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 100).await;
    tokio::fs::write(&file, "<h1>Ship sooner</h1>").await.unwrap();
    eventually(|| h.updates().iter().filter(|u| u.chat_id == "chat-1").count() >= 2).await;
    assert_eq!(h.updates().iter().filter(|u| u.chat_id == "chat-1").count(), 2);
}

/// ts: a report waits for the canvas's write in progress rather than reading the page before it lands
#[tokio::test]
async fn report_waits_for_canvas_write_in_progress() {
    let (_dir, root) = workspace(&[("design/hero.html", "<h1>Ship sooner</h1>")], true).await;
    let h = fake_watcher(FakeWatcherOpts { neighbour_lookback_ms: None, ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    h.instance.own_write("chat-1", "design/hero.html", "<h1>Ship sooner</h1>")(true);
    let settle = h.instance.own_write("chat-1", "design/hero.html", "<h1>Ship faster</h1>");
    h.emit_kind("rename", Some("hero.html"));
    sleep_ms(50).await;
    assert_eq!(h.updates(), Vec::<DesignFilesChanged>::new(), "nothing is read while the canvas is writing the page");
    tokio::fs::write(root.join("design/hero.html"), "<h1>Ship faster</h1>").await.unwrap();
    settle(true);
    sleep_ms(50).await;
    assert_eq!(h.updates(), Vec::<DesignFilesChanged>::new(), "the page holds the canvas's own words");
}

/// ts: after a page stops being watched, a later revert to the canvas's own words is reported
#[tokio::test]
async fn after_page_stops_being_watched_later_revert_is_reported() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<h1>Ship faster</h1>"), ("design/about.html", "<h1>About</h1>")], true).await;
    let h = fake_watcher(FakeWatcherOpts { neighbour_lookback_ms: None, ..Default::default() });
    let file = root.join("design/hero.html");
    let a = "<h1>Ship sooner</h1>";
    let b = "<h1>Ship today</h1>";

    for away in [&[][..], &["design/about.html"][..]] {
        h.clear_updates();
        h.instance.set("chat-1", &root, &["design/hero.html", "design/about.html"]).await;
        tokio::fs::write(&file, a).await.unwrap();
        h.instance.own_write("chat-1", "design/hero.html", a)(true);
        h.emit(Some("hero.html"));
        sleep_ms(50).await;
        assert_eq!(h.updates().len(), 0, "the canvas already shows its own words");

        h.instance.set("chat-1", &root, away).await;
        tokio::fs::write(&file, b).await.unwrap();
        h.instance.set("chat-1", &root, &["design/hero.html", "design/about.html"]).await;
        tokio::fs::write(&file, a).await.unwrap();
        h.emit(Some("hero.html"));
        eventually(|| !h.updates().is_empty()).await;
        let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
        assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]], "away as {away:?}");
    }
}

/// ts: an event naming no file leaves a page that holds the canvas's own write, and reports the other pages
#[tokio::test]
async fn unnamed_event_leaves_own_write_page_and_reports_others() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<h1>Ship faster</h1>"), ("design/about.html", "<h1>About</h1>")], true).await;
    let h = fake_watcher(FakeWatcherOpts { wall_now: Some(still_wall_clock()), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html", "design/about.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    sleep_ms(50).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(
        paths,
        vec![vec!["design/about.html".to_owned()]],
        "the page being edited already shows its words; nothing shows the other page did not change"
    );
}

/// ts: an event naming no file reports a page the canvas wrote once it holds other words, can't be read, or a file beside it changed
#[tokio::test]
async fn unnamed_event_reports_page_when_changed_unreadable_or_neighbour_changed() {
    let (_dir, root) = workspace(
        &[
            ("design/hero.html", "<h1>Ship faster</h1>"),
            ("design/about.html", "<h1>About</h1>"),
            ("design/pricing.html", "<h1>Pricing</h1>"),
        ],
        true,
    )
    .await;
    let h = fake_watcher(FakeWatcherOpts::default());
    let pages = ["design/hero.html", "design/about.html", "design/pricing.html"];
    h.instance.set("chat-1", &root, &pages).await;
    for (page, words) in [
        ("design/hero.html", "<h1>Ship sooner</h1>"),
        ("design/about.html", "<h1>About us</h1>"),
        ("design/pricing.html", "<h1>Plans</h1>"),
    ] {
        let settle = h.instance.own_write("chat-1", page, words);
        tokio::fs::write(root.join(page), words).await.unwrap();
        settle(true);
    }
    tokio::fs::write(root.join("design/hero.html"), "<h1>Ship today</h1>").await.unwrap();
    tokio::fs::remove_file(root.join("design/about.html")).await.unwrap();
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    sleep_ms(50).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(
        paths,
        vec![vec!["design/hero.html".to_owned(), "design/about.html".to_owned(), "design/pricing.html".to_owned()]],
        "pricing still holds the canvas's words, but the pages beside it changed since"
    );
}

/// ts: an external change beside a page, reported once by an event naming no file inside the window, reloads the page
#[tokio::test]
async fn external_change_beside_page_unnamed_inside_window_reloads() {
    let (_dir, root) = workspace(
        &[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>"), ("design/hero.css", "h1{}")],
        true,
    )
    .await;
    let clock = Arc::new(Mutex::new(0.0_f64));
    let clock_cb = Arc::clone(&clock);
    let h =
        fake_watcher(FakeWatcherOpts { now: Some(Arc::new(move || *clock_cb.lock().unwrap())), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;

    tokio::fs::write(root.join("design/hero.css"), "h1{color:red}").await.unwrap();
    *clock.lock().unwrap() = 1.0;
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(
        paths,
        vec![vec!["design/hero.html".to_owned()]],
        "the page holds the canvas's words, but its stylesheet changed"
    );
}

/// ts: an event naming no file is put down to the canvas's write only for a few seconds after it
#[tokio::test]
async fn unnamed_event_attributed_to_own_write_only_inside_window() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>")], true).await;
    let clock = Arc::new(Mutex::new(0.0_f64));
    let clock_cb = Arc::clone(&clock);
    let h =
        fake_watcher(FakeWatcherOpts { now: Some(Arc::new(move || *clock_cb.lock().unwrap())), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);

    *clock.lock().unwrap() = (DESIGN_OWN_WRITE_WINDOW_MS - 1) as f64;
    h.emit(None);
    sleep_ms(50).await;
    assert_eq!(h.updates().len(), 0, "the page already shows its own words");

    *clock.lock().unwrap() = (DESIGN_OWN_WRITE_WINDOW_MS + 1) as f64;
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]]);
}

/// ts: a stylesheet changed while the canvas notes the files beside its page still reloads the page
#[tokio::test]
async fn stylesheet_changed_while_noting_neighbours_still_reloads() {
    let (_dir, root) = workspace(
        &[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>"), ("design/hero.css", "h1{}")],
        true,
    )
    .await;
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_cb = Arc::clone(&changes);
    let root_cb = root.clone();
    let noting: NotingHook = Arc::new(move || {
        let count = changes_cb.fetch_add(1, Ordering::AcqRel) + 1;
        let css = root_cb.join("design/hero.css");
        Box::pin(async move {
            if count == 1 {
                let _ = tokio::fs::write(css, "h1{color:red}").await;
            }
        })
    });
    let h = fake_watcher(FakeWatcherOpts { noting: Some(noting), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    assert_eq!(changes.load(Ordering::Acquire), 1, "the walk ran once for the write");
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]], "the stylesheet changed after the write began");
}

/// ts: a stylesheet changed as the canvas notes its page reloads the page when the volume's clock is behind this Mac's
#[tokio::test]
async fn stylesheet_changed_while_noting_with_volume_clock_behind() {
    let (_dir, root) = workspace(
        &[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>"), ("design/hero.css", "h1{}")],
        true,
    )
    .await;
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_cb = Arc::clone(&changes);
    let root_cb = root.clone();
    let noting: NotingHook = Arc::new(move || {
        let count = changes_cb.fetch_add(1, Ordering::AcqRel) + 1;
        let css = root_cb.join("design/hero.css");
        Box::pin(async move {
            if count == 1 {
                let _ = tokio::fs::write(css, "h1{color:red}").await;
            }
        })
    });
    let clock = SystemClock::new();
    let wall_now: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(move || clock.now_ms() as f64 + 60_000.0);
    let h = fake_watcher(FakeWatcherOpts { wall_now: Some(wall_now), noting: Some(noting), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(
        paths,
        vec![vec!["design/hero.html".to_owned()]],
        "the stylesheet changed after the write began, by the volume's clock"
    );
}

/// ts: a write's note of the files beside its page is let go once its window has passed, with no event to report
#[tokio::test]
async fn write_note_let_go_once_window_passes() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<h1>Ship faster</h1>"), ("design/hero.css", "h1{}")], true).await;
    let h = fake_watcher(FakeWatcherOpts { own_write_window_ms: Some(30), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    assert_eq!(h.instance.held_notes("chat-1"), 1, "the note is kept for an event inside the window");
    eventually(|| h.instance.held_notes("chat-1") == 0).await;
    assert_eq!(h.instance.held_notes("chat-1"), 0, "nothing can use the note past the window");
}

/// ts: a note's deadline timer that runs as the window closes still lets go of the note
#[tokio::test]
async fn note_deadline_timer_at_window_close_still_releases_note() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<h1>Ship faster</h1>"), ("design/hero.css", "h1{}")], true).await;
    let clock = Arc::new(Mutex::new((0.0_f64, VecDeque::<f64>::new())));
    let clock_cb = Arc::clone(&clock);
    let h = fake_watcher(FakeWatcherOpts {
        now: Some(Arc::new(move || {
            let mut guard = clock_cb.lock().unwrap();
            guard.1.pop_front().unwrap_or(guard.0)
        })),
        own_write_window_ms: Some(30),
        ..Default::default()
    });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    {
        let mut guard = clock.lock().unwrap();
        guard.1.push_back(30.0);
        guard.0 = 31.0;
    }
    eventually(|| h.instance.held_notes("chat-1") == 0).await;
    assert_eq!(h.instance.held_notes("chat-1"), 0, "nothing can use the note past the window");
}

/// ts: an own-write event that arrived inside the window is still put down to the write when the report waits past it
#[tokio::test]
async fn own_write_event_arriving_inside_window_suppressed_past_window() {
    let (_dir, root) =
        workspace(&[("design/hero.html", "<h1>Ship faster</h1>"), ("design/hero.css", "h1{}")], true).await;
    let clock = Arc::new(Mutex::new(0.0_f64));
    let clock_cb = Arc::clone(&clock);
    let h = fake_watcher(FakeWatcherOpts {
        now: Some(Arc::new(move || *clock_cb.lock().unwrap())),
        own_write_window_ms: Some(5),
        debounce_ms: Some(60),
        ..Default::default()
    });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    *clock.lock().unwrap() = 1.0;
    h.emit(None);
    *clock.lock().unwrap() = 1000.0;
    sleep_ms(200).await;
    assert_eq!(h.updates().len(), 0, "the page already shows its own words");
}

/// ts: a stylesheet changed just before the edit and reported late still reloads the page
#[tokio::test]
async fn stylesheet_changed_just_before_edit_reported_late_still_reloads() {
    let (_dir, root) = workspace(
        &[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>"), ("design/hero.css", "h1{}")],
        true,
    )
    .await;
    let h = fake_watcher(FakeWatcherOpts { neighbour_lookback_ms: None, ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    tokio::fs::write(root.join("design/hero.css"), "h1{color:red}").await.unwrap();
    sleep_ms(100).await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]]);
}

/// ts: a stylesheet beside a page that links elsewhere in the workspace reloads the page when what it points at changes
#[tokio::test]
async fn symlinked_stylesheet_beside_page_reloads_when_target_changes() {
    let (_dir, root) = workspace(
        &[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>"), ("styles/hero.css", "h1{}")],
        true,
    )
    .await;
    #[cfg(unix)]
    tokio::fs::symlink("../styles/hero.css", root.join("design/hero.css")).await.unwrap();
    sleep_ms(50).await;
    let h = fake_watcher(FakeWatcherOpts::default());
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    tokio::fs::write(root.join("styles/hero.css"), "h1{color:red}").await.unwrap();
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]]);
}

/// ts: a folder beside a page that links elsewhere in the workspace counts as changed, since a file inside it changes unseen
#[tokio::test]
async fn symlinked_folder_beside_page_counts_as_changed() {
    let (_dir, root) = workspace(
        &[
            ("design/hero.html", "<img src=assets/logo.svg><h1>Ship faster</h1>"),
            ("shared/assets/logo.svg", "<svg></svg>"),
        ],
        true,
    )
    .await;
    #[cfg(unix)]
    tokio::fs::symlink("../shared/assets", root.join("design/assets")).await.unwrap();
    sleep_ms(50).await;
    let h = fake_watcher(FakeWatcherOpts::default());
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<img src=assets/logo.svg><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    tokio::fs::write(root.join("shared/assets/logo.svg"), "<svg><circle r=1></circle></svg>").await.unwrap();
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]], "the page's logo may have changed");
}

/// ts: a link beside a page whose target is missing counts as changed
#[tokio::test]
async fn dangling_symlink_beside_page_counts_as_changed() {
    let (_dir, root) = workspace(&[("design/hero.html", "<h1>Ship faster</h1>")], true).await;
    #[cfg(unix)]
    tokio::fs::symlink("../styles/gone.css", root.join("design/hero.css")).await.unwrap();
    sleep_ms(50).await;
    let h = fake_watcher(FakeWatcherOpts::default());
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]], "nothing shows the link's stylesheet did not change");
}

/// ts: a large hidden folder beside a page is not walked, so the canvas's own write is still recognised
#[tokio::test]
async fn large_hidden_folder_beside_page_is_not_walked() {
    let mut files = vec![
        ("design/hero.html".to_owned(), "<h1>Ship faster</h1>".to_owned()),
        ("design/hero.css".to_owned(), "h1{}".to_owned()),
    ];
    files.extend(many_files("design/.next/cache"));
    let refs: Vec<(&str, &str)> = files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (_dir, root) = workspace(&refs, true).await;
    let hidden = root.join("design/.next");
    #[cfg(unix)]
    let _guard = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o000)).unwrap();
        ChmodGuard { path: hidden.clone(), mode: 0o755 }
    };

    let h = fake_watcher(FakeWatcherOpts { wall_now: Some(still_wall_clock()), ..Default::default() });
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    h.emit(None);
    sleep_ms(50).await;
    assert_eq!(h.updates().len(), 0, "the page already shows its own words");
}

/// ts: past the most entries the walk looks at, nothing beside the page counts as unchanged
#[tokio::test]
async fn past_neighbourhood_limit_nothing_counts_as_unchanged() {
    let mut files = vec![("design/hero.html".to_owned(), "<h1>Ship faster</h1>".to_owned())];
    files.extend(many_files("design/assets"));
    let refs: Vec<(&str, &str)> = files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (_dir, root) = workspace(&refs, true).await;
    let h = fake_watcher(FakeWatcherOpts::default());
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    let written = "<h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    h.instance.noted("chat-1", "design/hero.html").await;
    h.emit(None);
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["design/hero.html".to_owned()]]);
}

/// ts: a change beside a page the canvas wrote, or a write that failed, is still reported
#[tokio::test]
async fn change_beside_page_or_failed_write_is_still_reported() {
    let (_dir, root) = workspace(
        &[("design/hero.html", "<link rel=stylesheet href=hero.css><h1>Ship faster</h1>"), ("design/hero.css", "h1{}")],
        true,
    )
    .await;
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["design/hero.html"]).await;
    stream_started().await;
    let written = "<link rel=stylesheet href=hero.css><h1>Ship sooner</h1>";
    let settle = h.instance.own_write("chat-1", "design/hero.html", written);
    tokio::fs::write(root.join("design/hero.html"), written).await.unwrap();
    settle(true);
    tokio::fs::write(root.join("design/hero.css"), "h1{color:red}").await.unwrap();
    eventually(|| !h.updates().is_empty()).await;
    assert_eq!(h.updates()[0].paths, vec!["design/hero.html".to_owned()], "the stylesheet changed what the page shows");

    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 100).await;
    let before = h.updates().len();
    h.instance.own_write("chat-1", "design/hero.html", "<h1>Never written</h1>")(false);
    tokio::fs::write(root.join("design/hero.html"), "<h1>Never written</h1>").await.unwrap();
    eventually(|| h.updates().len() > before).await;
    assert_eq!(h.updates()[before].paths, vec!["design/hero.html".to_owned()]);
}

/// ts: replacing the watched set closes the old watchers
#[tokio::test]
async fn replacing_watched_set_closes_old_watchers() {
    let (_dir, root) = workspace(&[("a/one.html", "1"), ("b/two.html", "2")], true).await;
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["a/one.html"]).await;
    assert_eq!(h.open(), 1);
    h.instance.set("chat-1", &root, &["b/two.html"]).await;
    assert_eq!(h.open(), 1, "the old folder's watcher is closed");
    stream_started().await;
    tokio::fs::write(root.join("a/one.html"), "changed").await.unwrap();
    sleep_ms(300).await;
    assert_eq!(h.updates().len(), 0);
    tokio::fs::write(root.join("b/two.html"), "changed").await.unwrap();
    eventually(|| !h.updates().is_empty()).await;
    let paths: Vec<Vec<String>> = h.updates().into_iter().map(|u| u.paths).collect();
    assert_eq!(paths, vec![vec!["b/two.html".to_owned()]]);
    h.instance.set("chat-1", &root, &[]).await;
    assert_eq!(h.open(), 0);
}

/// ts: a change queued just before the watched set grows is still reported for the pages that stay watched
#[tokio::test]
async fn change_queued_before_watched_set_grows_is_still_reported() {
    let (_dir, root) = workspace(
        &[("design/home.html", "<p>1</p>"), ("design/library.html", "<p>1</p>"), ("other/gone.html", "<p>1</p>")],
        true,
    )
    .await;
    let emitters: Arc<Mutex<Vec<WatchListener>>> = Arc::new(Mutex::new(Vec::new()));
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let emitters_cb = Arc::clone(&emitters);
    let updates_cb = Arc::clone(&updates);
    let instance = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_cb.lock().unwrap().push(u)),
        allowed: None,
        watch: Some(Arc::new(move |_folder, _opts, listener| {
            emitters_cb.lock().unwrap().push(listener);
            Ok(Arc::new(NoopHandle) as Arc<dyn WatchHandle>)
        })),
        debounce_ms: None,
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    instance.set("chat-1", &root, &["design/home.html", "other/gone.html"]).await;
    let list = emitters.lock().unwrap().clone();
    assert_eq!(list.len(), 2, "each page's folder is watched");
    list[0]("change", Some("home.html"));
    list[1]("change", Some("gone.html"));
    instance.set("chat-1", &root, &["design/home.html", "design/library.html"]).await;
    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 100).await;
    assert_eq!(
        *updates.lock().unwrap(),
        vec![DesignFilesChanged { chat_id: "chat-1".to_owned(), paths: vec!["design/home.html".to_owned()] }],
        "a page no longer watched is not reported"
    );
    instance.clear_all();
}

/// ts: at most 50 paths are watched
#[tokio::test]
async fn at_most_50_paths_are_watched() {
    let files: Vec<(String, String)> = (0..60).map(|i| (format!("design/f{i}.html"), "x".to_owned())).collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (_dir, root) = workspace(&refs, true).await;
    let h = real_watcher(None);
    let path_refs: Vec<&str> = files.iter().map(|(k, _)| k.as_str()).collect();
    h.instance.set("chat-1", &root, &path_refs).await;
    stream_started().await;
    tokio::fs::write(root.join("design/f59.html"), "changed").await.unwrap();
    eventually(|| !h.updates().is_empty()).await;
    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS * 2).await;
    let updates = h.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].paths.len(), DESIGN_WATCH_LIMIT);
    let expected: Vec<String> = files.iter().take(50).map(|(k, _)| k.clone()).collect();
    assert_eq!(updates[0].paths, expected);
}

/// ts: unsafe paths and folders that lead outside the workspace are not watched
#[tokio::test]
async fn unsafe_paths_and_escaping_folders_are_not_watched() {
    let (_outside_dir, outside) = workspace(&[("secret.html", "s")], true).await;
    let (_dir, root) = workspace(&[("design/page.html", "p")], true).await;
    #[cfg(unix)]
    tokio::fs::symlink(&outside, root.join("escape")).await.unwrap();
    let h = real_watcher(None);
    h.instance.set("chat-1", &root, &["../x.html", ".git/config", "escape/secret.html", "missing/page.html"]).await;
    assert_eq!(h.open(), 0);
    tokio::fs::write(outside.join("secret.html"), "changed").await.unwrap();
    sleep_ms(300).await;
    assert_eq!(h.updates().len(), 0);
}

/// ts: a chat that may no longer frame its workspace stops being watched
#[tokio::test]
async fn chat_no_longer_allowed_stops_being_watched() {
    let (_dir, root) = workspace(&[("design/page.html", "p")], true).await;
    let allowed = Arc::new(AtomicBool::new(true));
    let allowed_cb = Arc::clone(&allowed);
    let h = real_watcher(Some(Arc::new(move |_, _| allowed_cb.load(Ordering::Acquire))));
    h.instance.set("chat-1", &root, &["design/page.html"]).await;
    allowed.store(false, Ordering::Release);
    for change in 0..8 {
        if h.open() == 0 {
            break;
        }
        tokio::fs::write(root.join("design/page.html"), format!("changed {change}")).await.unwrap();
        let quiet = tokio::time::Instant::now() + Duration::from_millis(DESIGN_WATCH_DEBOUNCE_MS + 150);
        while h.open() > 0 && tokio::time::Instant::now() < quiet {
            sleep_ms(25).await;
        }
    }
    assert_eq!(h.updates().len(), 0);
    assert_eq!(h.open(), 0);

    // Also when permission is lost while an async own-write check is still waiting.
    allowed.store(true, Ordering::Release);
    let allowed_cb2 = Arc::clone(&allowed);
    let inflight = fake_watcher(FakeWatcherOpts {
        allowed: Some(Arc::new(move |_, _| allowed_cb2.load(Ordering::Acquire))),
        ..Default::default()
    });
    inflight.instance.set("chat-1", &root, &["design/page.html"]).await;
    let finish_write = inflight.instance.own_write("chat-1", "design/page.html", "own");
    inflight.emit(Some("page.html"));
    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 30).await;
    allowed.store(false, Ordering::Release);
    finish_write(false);
    sleep_ms(40).await;
    assert_eq!(inflight.updates().len(), 0, "revoked permission during async flush suppresses the report");
}

/// ts: clearRoot immediately closes watches bound to that workspace root without disturbing other roots
#[tokio::test]
async fn clear_root_closes_bound_watches_without_disturbing_others() {
    let (_old_dir, old_root) = workspace(&[("design/hero.html", "<p>old</p>")], true).await;
    let (_other_dir, other_root) = workspace(&[("design/other.html", "<p>other</p>")], true).await;
    let h = real_watcher(None);
    h.instance.set("chat-old", &old_root, &["design/hero.html"]).await;
    h.instance.set("chat-other", &other_root, &["design/other.html"]).await;
    assert_eq!(h.open(), 2);

    h.instance.clear_root(&old_root);
    assert_eq!(h.open(), 1, "old-root watcher closes immediately without waiting for a filesystem event");

    stream_started().await;
    tokio::fs::write(old_root.join("design/hero.html"), "<p>changed old</p>").await.unwrap();
    tokio::fs::write(other_root.join("design/other.html"), "<p>changed other</p>").await.unwrap();
    eventually(|| h.updates().iter().any(|u| u.chat_id == "chat-other")).await;
    sleep_ms(DESIGN_WATCH_DEBOUNCE_MS + 100).await;
    assert!(!h.updates().iter().any(|u| u.chat_id == "chat-old"), "cleared root reports no further changes");
}

/// ts: clearAll cancels an in-flight set before its filesystem lookup resolves
#[tokio::test]
async fn clear_all_cancels_in_flight_set_before_lookup_resolves() {
    let (_dir, root) = workspace(&[("design/hero.html", "<p>pending</p>")], true).await;
    let h = real_watcher(None);
    let mut pending = pin!(h.instance.set("chat-pending", &root, &["design/hero.html"]));
    // Advance the future synchronously up to its first .await (just like calling an async function in JS).
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let _ = pending.as_mut().poll(&mut cx);
    h.instance.clear_all();
    pending.await;
    assert_eq!(h.open(), 0, "in-flight registration must not open handles after clearAll");
}

#[tokio::test]
async fn watch_buffers_events_fired_before_chat_registration_and_observes_symlinked_files() {
    use aiden_design_canvas::canvas_store::watch::polling_watch_backend;

    // 1. Synchronous event emitted inside the watch backend before `set()` inserts the chat must be preserved.
    let (_dir, root) = workspace(&[("design/page.html", "<p>hi</p>")], true).await;
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let updates_c = Arc::clone(&updates);

    struct NoopHandle;
    impl WatchHandle for NoopHandle {
        fn close(&self) {}
    }

    let eager_backend: WatchBackend = Arc::new(|_folder, _opts, listener| {
        // Fire immediately before `set()` returns and inserts `ChatWatch`!
        listener("change", Some("page.html"));
        Ok(Arc::new(NoopHandle) as Arc<dyn WatchHandle>)
    });
    let watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_c.lock().unwrap().push(u)),
        allowed: None,
        watch: Some(eager_backend),
        debounce_ms: Some(15),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    watcher.set("chat-early", &root, &["design/page.html"]).await;
    eventually(|| !updates.lock().unwrap().is_empty()).await;
    assert_eq!(updates.lock().unwrap()[0].paths, vec!["design/page.html"]);
    watcher.clear_all();

    // 2. Dedicated-thread polling backend observes changes to symlinked files inside the watched folder.
    #[cfg(unix)]
    {
        let (_dir2, root2) = workspace(&[("design/real.html", "<p>v1</p>")], true).await;
        tokio::fs::symlink(root2.join("design/real.html"), root2.join("design/link.html")).await.unwrap();
        let sym_updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
        let sym_c = Arc::clone(&sym_updates);
        let sym_watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
            on_change: Arc::new(move |u| sym_c.lock().unwrap().push(u)),
            allowed: None,
            watch: Some(polling_watch_backend(Duration::from_millis(20))),
            debounce_ms: Some(25),
            own_write_window_ms: None,
            now: None,
            wall_now: None,
            neighbour_lookback_ms: None,
            noting: None,
        });
        sym_watcher.set("chat-sym", &root2, &["design/link.html"]).await;
        sleep_ms(30).await;
        tokio::fs::write(root2.join("design/real.html"), "<p>v2</p>").await.unwrap();
        eventually(|| sym_updates.lock().unwrap().iter().any(|u| u.paths.iter().any(|p| p == "design/link.html")))
            .await;
        sym_watcher.clear_all();
    }
}

#[test]
fn own_write_outside_tokio_completes_beside_note_without_hanging() {
    let watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(|_| {}),
        allowed: None,
        watch: None,
        debounce_ms: Some(10),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    // Calling own_write outside any Tokio runtime must still mark beside_done so noted() never hangs.
    let settle = watcher.own_write("chat-sync", "design/page.html", "<p>hello</p>");
    settle(true);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(1), watcher.noted("chat-sync", "design/page.html"))
            .await
            .expect("noted() hung after own_write outside tokio");
    });
}

#[tokio::test]
async fn default_native_notify_backend_delivers_disk_events_and_stops_cleanly() {
    let (_dir, root) = workspace(&[("design/hero.html", "<p>v1</p>")], true).await;
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let updates_cb = Arc::clone(&updates);
    // `watch: None` exercises the default native `notify::recommended_watcher` backend directly.
    let watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_cb.lock().unwrap().push(u)),
        allowed: None,
        watch: None,
        debounce_ms: Some(40),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    watcher.set("chat-native", &root, &["design/hero.html"]).await;
    stream_started().await;

    // 1. Modify watched file directly on disk.
    tokio::fs::write(root.join("design/hero.html"), "<p>v2</p>").await.unwrap();
    eventually(|| !updates.lock().unwrap().is_empty()).await;
    assert_eq!(
        updates.lock().unwrap()[0],
        DesignFilesChanged { chat_id: "chat-native".to_owned(), paths: vec!["design/hero.html".to_owned()] }
    );

    // 2. Create, rename, and delete a companion file beside the watched page.
    sleep_ms(80).await;
    let before_create = updates.lock().unwrap().len();
    tokio::fs::write(root.join("design/added.css"), "body{}").await.unwrap();
    eventually(|| updates.lock().unwrap().len() > before_create).await;
    assert!(updates.lock().unwrap().len() > before_create, "create beside page must deliver event");

    sleep_ms(80).await;
    let before_rename = updates.lock().unwrap().len();
    tokio::fs::rename(root.join("design/added.css"), root.join("design/renamed.css")).await.unwrap();
    eventually(|| updates.lock().unwrap().len() > before_rename).await;
    assert!(updates.lock().unwrap().len() > before_rename, "rename beside page must deliver event");

    sleep_ms(80).await;
    let before_delete = updates.lock().unwrap().len();
    tokio::fs::remove_file(root.join("design/renamed.css")).await.unwrap();
    eventually(|| updates.lock().unwrap().len() > before_delete).await;
    assert!(updates.lock().unwrap().len() > before_delete, "delete beside page must deliver event");

    // 3. Symlink creation beside the watched page delivers an event on Unix.
    #[cfg(unix)]
    {
        sleep_ms(80).await;
        let before_symlink = updates.lock().unwrap().len();
        tokio::fs::write(root.join("design/target.css"), "h1{color:blue}").await.unwrap();
        eventually(|| updates.lock().unwrap().len() > before_symlink).await;
        sleep_ms(80).await;
        let before_link = updates.lock().unwrap().len();
        tokio::fs::symlink(root.join("design/target.css"), root.join("design/link.css")).await.unwrap();
        eventually(|| updates.lock().unwrap().len() > before_link).await;
        assert!(updates.lock().unwrap().len() > before_link, "symlink create beside page must deliver event");
    }

    // 4. Clearing/closing stops the OS watcher cleanly and suppresses subsequent writes.
    watcher.clear_all();
    let count_after_clear = updates.lock().unwrap().len();
    tokio::fs::write(root.join("design/hero.html"), "<p>v3 after clear</p>").await.unwrap();
    sleep_ms(200).await;
    assert_eq!(updates.lock().unwrap().len(), count_after_clear, "no events after watcher is closed");
}

/// A real watch whose event goes for the watcher's lock at the moment the watcher closes that watch.
struct ClosingLetsTheEventGo {
    inner: Arc<dyn WatchHandle>,
    closing: std::sync::mpsc::Sender<()>,
}

impl WatchHandle for ClosingLetsTheEventGo {
    fn close(&self) {
        self.closing.send(()).ok();
        self.inner.close();
    }
}

#[tokio::test]
async fn watching_other_pages_does_not_wait_for_an_event_of_the_old_watch() {
    let (_dir, root) = workspace(&[("a/page.html", "1"), ("b/page.html", "1")], true).await;
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::default();
    let updates_cb = Arc::clone(&updates);
    let (arrived, event_arrived) = std::sync::mpsc::channel();
    let native = default_native_watch_backend();
    let backend: WatchBackend = Arc::new(move |folder: &Path, opts: WatchFolderOptions, listener: WatchListener| {
        let arrived = arrived.clone();
        let (closing, closed) = std::sync::mpsc::channel();
        let closed = Mutex::new(closed);
        let held: WatchListener = Arc::new(move |kind, name| {
            arrived.send(()).ok();
            closed.lock().unwrap().recv_timeout(Duration::from_secs(20)).ok();
            listener(kind, name);
        });
        let inner = native(folder, opts, held)?;
        Ok(Arc::new(ClosingLetsTheEventGo { inner, closing }) as Arc<dyn WatchHandle>)
    });
    let watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |u| updates_cb.lock().unwrap().push(u)),
        allowed: None,
        watch: Some(backend),
        debounce_ms: Some(10),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    watcher.set("chat", &root, &["a/page.html"]).await;
    stream_started().await;
    std::fs::write(root.join("a/page.html"), "2").unwrap();
    event_arrived.recv_timeout(Duration::from_secs(20)).expect("the write must reach the watch");

    // On a thread of its own, so that a `set` that waits for the event fails the test and does not hang it.
    let (done, returned) = std::sync::mpsc::channel();
    let (again, folder) = (watcher.clone(), root.clone());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(again.set("chat", &folder, &["b/page.html"]));
        done.send(()).ok();
    });
    returned.recv_timeout(Duration::from_secs(20)).expect("closing a watch must not wait for its event");

    sleep_ms(60).await;
    assert!(updates.lock().unwrap().is_empty(), "the old watch's late event must not be reported");
    watcher.clear_all();
}

/// The listeners a backend was given, with whether their watch is still open.
type Listeners = Arc<Mutex<Vec<(WatchListener, Arc<AtomicBool>)>>>;

struct OpenUntilClosed(Arc<AtomicBool>);

impl WatchHandle for OpenUntilClosed {
    fn close(&self) {
        self.0.store(false, Ordering::Release);
    }
}

/// A watcher whose events the test tells, as an open watch only.
fn told_watcher() -> (DesignFileWatcher, Listeners, Arc<Mutex<Vec<DesignFilesChanged>>>) {
    let listeners: Listeners = Arc::default();
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::default();
    let (listeners_cb, updates_cb) = (Arc::clone(&listeners), Arc::clone(&updates));
    let watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |update| updates_cb.lock().unwrap().push(update)),
        allowed: None,
        watch: Some(Arc::new(move |_folder, _options, listener| {
            let open = Arc::new(AtomicBool::new(true));
            listeners_cb.lock().unwrap().push((listener, Arc::clone(&open)));
            Ok(Arc::new(OpenUntilClosed(open)) as Arc<dyn WatchHandle>)
        })),
        debounce_ms: Some(5),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    (watcher, listeners, updates)
}

fn tell(listeners: &Listeners, at: usize, name: &str) {
    let (listener, open) = listeners.lock().unwrap()[at].clone();
    if open.load(Ordering::Acquire) {
        listener("change", Some(name));
    }
}

/// The system tells of a save some milliseconds later; the canvas may have got a frame in between.
#[tokio::test]
async fn a_save_on_its_way_while_the_watched_set_grows_is_reported() {
    let (_dir, root) = workspace(&[("design/home.html", "1"), ("design/new.html", "1")], true).await;
    let (watcher, listeners, updates) = told_watcher();
    watcher.set("chat", &root, &["design/home.html"]).await;
    watcher.set("chat", &root, &["design/home.html", "design/new.html"]).await;
    assert_eq!(listeners.lock().unwrap().len(), 1, "the folder keeps its watch");
    assert_eq!(watcher.open_pages("chat"), ["design/home.html", "design/new.html"]);
    tell(&listeners, 0, "home.html");
    eventually(|| !updates.lock().unwrap().is_empty()).await;
    tell(&listeners, 0, "new.html");
    eventually(|| updates.lock().unwrap().len() == 2).await;
    let told: Vec<_> = updates.lock().unwrap().iter().flat_map(|update| update.paths.clone()).collect();
    assert_eq!(told, ["design/home.html", "design/new.html"]);

    watcher.clear("chat");
    assert!(!listeners.lock().unwrap()[0].1.load(Ordering::Acquire), "a cleared chat closes the watch it kept");
    assert!(watcher.open_pages("chat").is_empty());
}

/// A watch may follow the folder it was opened on, so another folder at the same path needs its own.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_put_in_the_place_of_a_watched_one_is_watched() {
    let (_dir, root) = workspace(&[("design/home.html", "1"), ("other/home.html", "2")], true).await;
    let (watcher, listeners, _updates) = told_watcher();
    watcher.set("chat", &root, &["design/home.html"]).await;
    std::fs::rename(root.join("design"), root.join("before")).unwrap();
    std::fs::rename(root.join("other"), root.join("design")).unwrap();
    watcher.set("chat", &root, &["design/home.html"]).await;
    let open: Vec<_> = listeners.lock().unwrap().iter().map(|(_, open)| open.load(Ordering::Acquire)).collect();
    assert_eq!(open, [false, true]);
    watcher.clear_all();
}

/// The sets run as tasks, whenever a worker gets to them. Which one stays must not depend on that.
#[tokio::test]
async fn the_last_set_asked_for_stays_whichever_runs_first() {
    let (_dir, root) = workspace(&[("a/one.html", "1"), ("b/two.html", "1")], true).await;
    let (watcher, listeners, updates) = told_watcher();
    let older = watcher.set("chat", &root, &["a/one.html"]);
    let newer = watcher.set("chat", &root, &["b/two.html"]);
    newer.await;
    older.await;
    assert_eq!(listeners.lock().unwrap().len(), 1);
    tell(&listeners, 0, "two.html");
    eventually(|| !updates.lock().unwrap().is_empty()).await;
    assert_eq!(updates.lock().unwrap()[0].paths, ["b/two.html"]);

    let late = watcher.set("chat", &root, &["a/one.html"]);
    watcher.clear("chat");
    late.await;
    assert_eq!(listeners.lock().unwrap().len(), 1, "a set asked for before the clear opens nothing");
}

/// macOS opens a watch late while other programs open theirs, and tells nothing of what was saved before.
#[tokio::test]
async fn a_page_saved_while_its_watch_was_opening_is_reported() {
    let (_dir, root) = workspace(&[("design/home.html", "1"), ("design/other.html", "1")], true).await;
    let updates: Arc<Mutex<Vec<DesignFilesChanged>>> = Arc::default();
    let (updates_cb, saved) = (Arc::clone(&updates), root.join("design/home.html"));
    let watcher = DesignFileWatcher::new(DesignFileWatcherDeps {
        on_change: Arc::new(move |update| updates_cb.lock().unwrap().push(update)),
        allowed: None,
        watch: Some(Arc::new(move |_folder, _options, _listener| {
            // Later than the call by more than the clocks can differ.
            let (_open, never) = std::sync::mpsc::channel::<()>();
            assert!(never.recv_timeout(Duration::from_millis(20)).is_err());
            std::fs::write(&saved, "2").unwrap();
            Ok(Arc::new(OpenUntilClosed(Arc::default())) as Arc<dyn WatchHandle>)
        })),
        debounce_ms: Some(5),
        own_write_window_ms: None,
        now: None,
        wall_now: None,
        neighbour_lookback_ms: None,
        noting: None,
    });
    watcher.set("chat", &root, &["design/home.html", "design/other.html"]).await;
    eventually(|| !updates.lock().unwrap().is_empty()).await;
    assert_eq!(updates.lock().unwrap()[0].paths, ["design/home.html"]);
    watcher.clear_all();
}
