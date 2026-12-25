//! port-of: main/services/design-canvas/design-md/watcher.test.ts

use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_design_canvas::design_md::component_refs::ComponentRefWatchTarget;
use aiden_design_canvas::design_md::locate::{DesignMdSource, OverrideWait};
use aiden_design_canvas::design_md::support::{ConfineRefusal, ConfinedRoot, O_NOFOLLOW_ANY, OS_O_DIRECTORY};
use aiden_design_canvas::design_md::watcher::{
    DESIGN_MD_WATCH_APP_ROOTS_PER_CHAT, DESIGN_MD_WATCH_DEBOUNCE_MS, DESIGN_MD_WATCH_MAX_FOLDERS,
    DesignMdWatchLocation, DesignMdWatcher, DesignMdWatcherDeps, DesignSystemChanged, FolderIdentity, LocateWatchFn,
    MacOpenDirFn, PinFolderFn, RefTargetsFn, SleepFn, WatchErrorListener, WatchEventListener, WatchFn, WatchHandle,
    WatchPlatform, WatchSetResult, WatchedFolderPin, WatchedFolderPinAnswer, design_md_watch_location, linux_pin,
    mac_pin_folder, native_notify_watch,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::{Notify, oneshot};

#[derive(Clone, Default)]
struct MockClock {
    inner: Arc<Mutex<MockClockInner>>,
}

#[derive(Default)]
struct MockClockInner {
    now: u64,
    timers: Vec<(u64, oneshot::Sender<()>)>,
}

impl MockClock {
    fn sleep_fn(&self) -> SleepFn {
        let inner = Arc::clone(&self.inner);
        Arc::new(move |ms: u64| {
            let (tx, rx) = oneshot::channel();
            {
                let mut st = inner.lock().expect("lock");
                let deadline = st.now + ms;
                st.timers.push((deadline, tx));
            }
            Box::pin(async move {
                drop(rx.await);
            })
        })
    }

    async fn tick(&self, ms: u64) {
        let ready: Vec<oneshot::Sender<()>> = {
            let mut st = self.inner.lock().expect("lock");
            st.now += ms;
            let now = st.now;
            let mut out = Vec::new();
            let mut kept = Vec::new();
            for (deadline, tx) in st.timers.drain(..) {
                if deadline <= now {
                    out.push(tx);
                } else {
                    kept.push((deadline, tx));
                }
            }
            st.timers = kept;
            out
        };
        for tx in ready {
            let _sent = tx.send(());
        }
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }
}

const DOC: &str = "---\nname: x\n---\n\n## Overview\n";

enum Entry {
    File(String),
    Dir,
    Symlink(String),
}

fn f(s: &str) -> Entry {
    Entry::File(s.to_owned())
}

fn dir() -> Entry {
    Entry::Dir
}

fn link(target: &str) -> Entry {
    Entry::Symlink(target.to_owned())
}

fn canvas_json(apps: serde_json::Value) -> String {
    json!({ "version": 1, "apps": apps }).to_string()
}

fn write_tree(ws: &Path, tree: &[(&str, Entry)]) {
    for (rel, val) in tree {
        let target = ws.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        match val {
            Entry::File(content) => fs::write(&target, content).expect("write file"),
            Entry::Dir => fs::create_dir_all(&target).expect("mkdir"),
            Entry::Symlink(dest) => symlink(dest, &target).expect("symlink"),
        }
    }
}

fn workspace(tree: &[(&str, Entry)]) -> (TempDir, PathBuf) {
    let guard = TempDir::new().expect("tempdir");
    let ws = fs::canonicalize(guard.path()).expect("canonicalize tempdir");
    write_tree(&ws, tree);
    (guard, ws)
}

#[derive(Clone)]
struct Recorded {
    id: usize,
    path: PathBuf,
    real: PathBuf,
    listener: WatchEventListener,
    closed: Arc<AtomicBool>,
    errors: Arc<Mutex<Vec<WatchErrorListener>>>,
}

impl Recorded {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn fire(&self, event: &str, name: Option<&str>) {
        (self.listener)(event, name);
    }

    fn fire_error(&self, code: &str) {
        let fns: Vec<WatchErrorListener> = self.errors.lock().expect("lock").clone();
        for f in fns {
            f(code);
        }
    }
}

struct FakeWatchHandle {
    closed: Arc<AtomicBool>,
    errors: Arc<Mutex<Vec<WatchErrorListener>>>,
}

impl WatchHandle for FakeWatchHandle {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    fn on_error(&self, listener: WatchErrorListener) {
        self.errors.lock().expect("lock").push(listener);
    }
}

#[derive(Clone)]
struct FakeWatch {
    records: Arc<Mutex<Vec<Recorded>>>,
    watch_fn: WatchFn,
}

type OnWatchHook = Arc<dyn Fn(&Recorded, usize) + Send + Sync>;

impl FakeWatch {
    fn new(on_watch: Option<OnWatchHook>) -> Self {
        let records: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let next_id = Arc::new(AtomicUsize::new(1));
        let recs_ref = Arc::clone(&records);
        let id_ref = Arc::clone(&next_id);
        let watch_fn: WatchFn = Arc::new(move |target: &Path, listener: WatchEventListener| {
            let real = if target.to_string_lossy().starts_with("/proc/self/fd/") {
                fs::read_link(target).unwrap_or_else(|_| target.to_path_buf())
            } else {
                target.to_path_buf()
            };
            let closed = Arc::new(AtomicBool::new(false));
            let errors = Arc::new(Mutex::new(Vec::new()));
            let rec = Recorded {
                id: id_ref.fetch_add(1, Ordering::SeqCst),
                path: target.to_path_buf(),
                real,
                listener,
                closed: Arc::clone(&closed),
                errors: Arc::clone(&errors),
            };
            let count = recs_ref.lock().expect("lock").len();
            if let Some(ref hook) = on_watch {
                hook(&rec, count);
            }
            recs_ref.lock().expect("lock").push(rec);
            Ok(Arc::new(FakeWatchHandle { closed, errors }) as Arc<dyn WatchHandle>)
        });
        Self { records, watch_fn }
    }

    fn open(&self) -> Vec<Recorded> {
        self.records.lock().expect("lock").iter().filter(|r| !r.is_closed()).cloned().collect()
    }

    fn all(&self) -> Vec<Recorded> {
        self.records.lock().expect("lock").clone()
    }
}

struct Harness {
    ws: PathBuf,
    watcher: DesignMdWatcher,
    fake: FakeWatch,
    clock: MockClock,
    events: Arc<Mutex<Vec<DesignSystemChanged>>>,
    logs: Arc<Mutex<Vec<String>>>,
    enabled: Arc<AtomicBool>,
}

#[derive(Default)]
struct HarnessOverrides {
    platform: Option<WatchPlatform>,
    watch: Option<WatchFn>,
    pin_folder: Option<PinFolderFn>,
    confine: Option<aiden_design_canvas::design_md::watcher::ConfineFolderFn>,
    workspace_root: Option<aiden_design_canvas::design_md::watcher::WorkspaceRootFn>,
    locate: Option<LocateWatchFn>,
    ref_targets: Option<RefTargetsFn>,
}

fn harness(ws: &Path, ov: HarnessOverrides) -> Harness {
    let fake = FakeWatch::new(None);
    let events: Arc<Mutex<Vec<DesignSystemChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let enabled = Arc::new(AtomicBool::new(true));

    let ws_clone = ws.to_path_buf();
    let default_ws_root: aiden_design_canvas::design_md::watcher::WorkspaceRootFn = Arc::new(move |ws_id| {
        let ws = ws_clone.clone();
        Box::pin(async move {
            match ws_id.as_str() {
                "ws-1" => Some(ws),
                "ws-2" => Some(ws.join("other")),
                _ => None,
            }
        })
    });

    let ev_ref = Arc::clone(&events);
    let log_ref = Arc::clone(&logs);
    let en_ref = Arc::clone(&enabled);
    let clock = MockClock::default();

    let watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
        platform: ov.platform.unwrap_or_else(WatchPlatform::current),
        watch: Some(ov.watch.unwrap_or_else(|| Arc::clone(&fake.watch_fn))),
        pin_folder: ov.pin_folder,
        confine: ov.confine,
        workspace_root: ov.workspace_root.unwrap_or(default_ws_root),
        locate: ov.locate,
        ref_targets: ov.ref_targets,
        on_changed: Arc::new(move |ev| ev_ref.lock().expect("lock").push(ev)),
        log: Arc::new(move |code| log_ref.lock().expect("lock").push(code.to_owned())),
        enabled: Arc::new(move || en_ref.load(Ordering::SeqCst)),
        sleep: Some(clock.sleep_fn()),
    });

    Harness { ws: ws.to_path_buf(), watcher, fake, clock, events, logs, enabled }
}

impl Harness {
    fn relative(&self, rec: &Recorded) -> String {
        match rec.real.strip_prefix(&self.ws) {
            Ok(rel) => {
                let s = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if s.is_empty() { ".".to_owned() } else { s }
            }
            Err(_) => rec.real.to_string_lossy().into_owned(),
        }
    }

    fn folders(&self) -> Vec<String> {
        let mut list: Vec<String> = self.fake.open().iter().map(|r| self.relative(r)).collect();
        list.sort();
        list
    }

    fn fire(&self, folder: &str, name: Option<&str>, event: &str) {
        let open = self.fake.open();
        let rec = open
            .iter()
            .find(|r| self.relative(r) == folder)
            .unwrap_or_else(|| panic!("no watch on {folder}; open={:?}", self.folders()));
        rec.fire(event, name);
    }

    fn events(&self) -> Vec<DesignSystemChanged> {
        self.events.lock().expect("lock").clone()
    }

    fn logs(&self) -> Vec<String> {
        self.logs.lock().expect("lock").clone()
    }

    fn off(&self) {
        self.enabled.store(false, Ordering::SeqCst);
    }

    async fn tick(&self, ms: u64) {
        self.clock.tick(ms).await;
    }
}

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

async fn until(mut cond: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if cond() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timed out waiting for condition");
}

fn changed(workspace_id: &str, app_root: &str) -> DesignSystemChanged {
    DesignSystemChanged { workspace_id: workspace_id.to_owned(), app_root: app_root.to_owned(), watch_failed: false }
}

fn watch_failed(workspace_id: &str, app_root: &str) -> DesignSystemChanged {
    DesignSystemChanged { workspace_id: workspace_id.to_owned(), app_root: app_root.to_owned(), watch_failed: true }
}

/// ts: a located DESIGN.md watches its folder and .aiden; a change reports once 150 ms after a burst
#[tokio::test]
async fn located_design_md_watches_folder_and_aiden_debounces_burst() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let h = harness(&ws, HarnessOverrides::default());
    assert_eq!(h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"]);

    h.fire("apps/web", Some("DESIGN.md"), "rename");
    h.tick(100).await;
    h.fire("apps/web", Some("DESIGN.md.tmp"), "rename");
    h.fire("apps/web", Some("DESIGN.md"), "rename");
    h.tick(100).await;
    h.fire("apps/web", Some("DESIGN.md"), "rename");
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS - 1).await;
    settle().await;
    assert!(h.events().is_empty(), "still inside the burst");

    h.tick(1).await;
    until(|| !h.events().is_empty()).await;
    settle().await;
    assert_eq!(h.events(), vec![changed("ws-1", "apps/web")]);
    assert!(h.logs().is_empty());
    h.watcher.close_all();
}

/// ts: a missing DESIGN.md watches the lookup path from the app root up to the workspace, at most 8 folders
#[tokio::test]
async fn missing_design_md_watches_lookup_path_capped_at_8() {
    let (_g, ws) = workspace(&[("apps/web/index.html", f("")), ("a/b/c/d/e/f/g/h/i/index.html", f(""))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", "apps", "apps/web"]);
    h.watcher.clear_chat("chat-1");
    assert!(h.folders().is_empty());

    h.watcher.set("chat-1", "ws-1", 2, &["a/b/c/d/e/f/g/h/i"]).await;
    assert_eq!(
        h.folders(),
        vec![
            ".",
            "a/b",
            "a/b/c",
            "a/b/c/d",
            "a/b/c/d/e",
            "a/b/c/d/e/f",
            "a/b/c/d/e/f/g",
            "a/b/c/d/e/f/g/h",
            "a/b/c/d/e/f/g/h/i",
        ]
    );
    h.fire(".", Some("DESIGN.md"), "rename");
    h.tick(150).await;
    settle().await;
    assert!(h.events().is_empty(), "the root is past the eighth folder, so its DESIGN.md isn't one this watch follows");
    h.watcher.close_all();
}

/// ts: creating DESIGN.md in a nearer folder re-locates: the next report follows the new file (${start})
#[tokio::test]
async fn creating_design_md_in_nearer_folder_relocates() {
    for start in ["no file at all", "a file at the workspace root"] {
        let (_g, ws) = if start == "no file at all" {
            workspace(&[("apps/web/index.html", f(""))])
        } else {
            workspace(&[("apps/web/index.html", f("")), ("DESIGN.md", f(DOC))])
        };
        let h = harness(&ws, HarnessOverrides::default());
        h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
        assert_eq!(h.folders(), vec![".", "apps", "apps/web"]);

        write_tree(&ws, &[("apps/web/DESIGN.md", f(DOC))]);
        h.fire("apps/web", Some("DESIGN.md"), "rename");
        h.tick(150).await;
        until(|| h.events().len() == 1).await;
        assert_eq!(h.folders(), vec![".", "apps/web"], "only the new file's folder, and the root for .aiden ({start})");

        h.fire(".", Some("DESIGN.md"), "rename");
        h.tick(150).await;
        settle().await;
        assert_eq!(h.events().len(), 1, "a DESIGN.md further up is shadowed now ({start})");

        h.fire("apps/web", Some("DESIGN.md"), "change");
        h.tick(150).await;
        until(|| h.events().len() == 2).await;
        assert_eq!(h.events()[1], changed("ws-1", "apps/web"));
        h.watcher.close_all();
    }
}

/// ts: with a canvas.json override in force, the lookup path isn't watched, and a DESIGN.md created in the app root reports nothing
#[tokio::test]
async fn canvas_json_override_skips_lookup_path() {
    let (_g, ws) = workspace(&[
        ("apps/web/index.html", f("")),
        ("design/system.md", f(DOC)),
        (".aiden/canvas.json", f(&canvas_json(json!([{ "root": "apps/web", "designMd": "design/system.md" }])))),
    ]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "design"]);

    h.fire(".", Some("DESIGN.md"), "rename");
    h.fire("design", Some("DESIGN.md"), "rename");
    h.tick(150).await;
    settle().await;
    assert!(h.events().is_empty());

    h.fire("design", Some("system.md"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    h.watcher.close_all();
}

/// ts: a missing .aiden/ is watched through the workspace root; a .aiden that is a link is refused
#[tokio::test]
async fn missing_aiden_watched_via_root_and_linked_aiden_refused() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", "apps/web"]);
    h.fire(".", Some(".aiden"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    h.watcher.close_all();

    let (_g2, linked) =
        workspace(&[("apps/web/DESIGN.md", f(DOC)), ("elsewhere/canvas.json", f("{}")), (".aiden", link("elsewhere"))]);
    let l = harness(&linked, HarnessOverrides::default());
    assert_eq!(
        l.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert!(l.folders().is_empty());
    assert_eq!(l.logs(), vec!["link"]);
    l.watcher.close_all();
}

/// ts: a changed canvas.json override moves the watch to the new file
#[tokio::test]
async fn changed_canvas_json_moves_watch_to_new_file() {
    let (_g, ws) = workspace(&[
        ("apps/web/index.html", f("")),
        ("design/a.md", f(DOC)),
        ("brand/b.md", f(DOC)),
        (".aiden/canvas.json", f(&canvas_json(json!([{ "root": "apps/web", "designMd": "design/a.md" }])))),
    ]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "design"]);

    fs::write(ws.join(".aiden/canvas.json"), canvas_json(json!([{ "root": "apps/web", "designMd": "brand/b.md" }])))
        .expect("update canvas.json");
    h.fire(".aiden", Some("canvas.json"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "brand"]);

    h.fire("brand", Some("a.md"), "rename");
    h.tick(150).await;
    settle().await;
    assert_eq!(h.events().len(), 1);

    h.fire("brand", Some("b.md"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 2).await;
    h.watcher.close_all();
}

/// ts: an event for another name in the folder reports nothing; a null file name counts as a match
#[tokio::test]
async fn other_names_ignored_and_null_filename_matches() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    h.fire("apps/web", Some("index.html"), "rename");
    h.fire("apps/web", Some("design.md"), "rename");
    h.fire(".aiden", Some("other.json"), "rename");
    h.fire(".", Some("package.json"), "rename");
    h.tick(150).await;
    settle().await;
    assert!(h.events().is_empty());

    h.fire("apps/web", None, "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    h.watcher.close_all();
}

/// ts: a linked app folder, a linked folder on the lookup path and a linked .aiden are refused and logged by code, never by path
#[tokio::test]
async fn linked_folders_refused_and_logged_by_code_only() {
    let (_g, ws) = workspace(&[
        ("apps/real/DESIGN.md", f(DOC)),
        ("apps/web", link("real")),
        ("packages/site/index.html", f("")),
        ("linked", link("packages")),
    ]);
    let h = harness(&ws, HarnessOverrides::default());
    assert_eq!(
        h.watcher.set("chat-1", "ws-1", 1, &["apps/web", "linked/site"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned(), "linked/site".to_owned()] }
    );
    assert!(h.folders().is_empty());
    assert_eq!(h.logs(), vec!["link", "link"]);
    let ws_str = ws.to_string_lossy();
    for code in h.logs() {
        assert!(!code.contains(ws_str.as_ref()) && !code.contains('/'), "code leaked path: {code}");
    }
    h.watcher.close_all();
}

/// ts: a DESIGN.md that links to docs/design.md inside the workspace also watches docs/ for design.md
#[tokio::test]
async fn symlinked_design_md_also_watches_target_folder() {
    let (_g, ws) = workspace(&[("docs/design.md", f(DOC)), ("apps/web/DESIGN.md", link("../../docs/design.md"))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", "apps/web", "docs"]);

    h.fire("docs", Some("other.md"), "rename");
    h.tick(150).await;
    settle().await;
    assert!(h.events().is_empty());

    h.fire("docs", Some("design.md"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    h.watcher.close_all();
}

/// ts: a link whose target folder is a link is refused for that folder
#[tokio::test]
async fn symlink_target_through_linked_folder_is_refused() {
    let (_g, ws) = workspace(&[("docs/design.md", f(DOC)), ("apps/web/index.html", f("")), ("linked", link("docs"))]);
    let h = harness(
        &ws,
        HarnessOverrides {
            locate: Some(Arc::new(|_ws, _app| {
                Box::pin(async {
                    DesignMdWatchLocation {
                        file: Some("apps/web/DESIGN.md".to_owned()),
                        source: Some(DesignMdSource::App),
                        target_file: Some("linked/design.md".to_owned()),
                        lookup: vec![],
                        r#override: None,
                        override_wait: None,
                    }
                })
            })),
            ..Default::default()
        },
    );
    assert_eq!(
        h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert!(h.folders().is_empty());
    assert_eq!(h.logs(), vec!["link"]);
    h.watcher.close_all();
}

/// ts: an override into design/tokens/system.md with no design/ watches the workspace root for design, then design/ for tokens once it appears, then the file's folder
#[tokio::test]
async fn override_into_missing_ancestors_advances_step_by_step() {
    let (_g, ws) = workspace(&[
        ("apps/web/index.html", f("")),
        (".aiden/canvas.json", f(&canvas_json(json!([{ "root": "apps/web", "designMd": "design/tokens/system.md" }])))),
    ]);
    let h = harness(&ws, HarnessOverrides::default());
    assert_eq!(h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    assert_eq!(h.folders(), vec![".", ".aiden"]);

    fs::create_dir(ws.join("design")).expect("mkdir design");
    h.fire(".", Some("design"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "design"]);

    fs::create_dir(ws.join("design/tokens")).expect("mkdir tokens");
    h.fire("design", Some("tokens"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 2).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "design/tokens"]);

    fs::write(ws.join("design/tokens/system.md"), DOC).expect("write system.md");
    h.fire("design/tokens", Some("system.md"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 3).await;
    assert!(h.events().iter().all(|e| !e.watch_failed), "a missing folder is a normal state");
    assert!(h.logs().is_empty());
    h.watcher.close_all();
}

/// ts: linux: the watch is on /proc/self/fd/N, not the folder's path
#[tokio::test]
async fn linux_watch_uses_proc_self_fd_path() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    if cfg!(target_os = "linux") {
        let h = harness(&ws, HarnessOverrides { platform: Some(WatchPlatform::Linux), ..Default::default() });
        h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
        let open = h.fake.open();
        assert!(!open.is_empty());
        for rec in &open {
            let s = rec.path.to_string_lossy();
            let rest = s.strip_prefix("/proc/self/fd/").expect("proc self fd prefix");
            assert!(!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()), "got {s}");
        }
        assert_eq!(h.folders(), vec![".", "apps/web"]);
        h.watcher.close_all();
    } else {
        // On non-Linux hosts, exercise WatchPlatform::Linux with a /proc/self/fd/N pin provider.
        let fd_counter = Arc::new(AtomicUsize::new(100));
        let path_to_real: Arc<Mutex<HashMap<PathBuf, PathBuf>>> = Arc::new(Mutex::new(HashMap::new()));
        let map_pin = Arc::clone(&path_to_real);
        let pin_folder: PinFolderFn = Arc::new(move |folder: PathBuf| {
            let fd = fd_counter.fetch_add(1, Ordering::SeqCst);
            let map_pin = Arc::clone(&map_pin);
            Box::pin(async move {
                let watch_path = PathBuf::from(format!("/proc/self/fd/{fd}"));
                let meta = fs::symlink_metadata(&folder).expect("lstat");
                map_pin.lock().expect("lock").insert(watch_path.clone(), folder.clone());
                Ok(WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
                    watch_path,
                    real: folder,
                    verify_after: None,
                    id: Some(FolderIdentity { dev: meta.dev(), ino: meta.ino() }),
                    close: Arc::new(|| Box::pin(async {})),
                }))
            })
        });
        let records: Arc<Mutex<Vec<(PathBuf, PathBuf)>>> = Arc::new(Mutex::new(Vec::new()));
        let recs_ref = Arc::clone(&records);
        let map_watch = Arc::clone(&path_to_real);
        let watch_fn: WatchFn = Arc::new(move |target: &Path, _listener| {
            let real = map_watch.lock().expect("lock").get(target).cloned().expect("real");
            recs_ref.lock().expect("lock").push((target.to_path_buf(), real));
            Ok(Arc::new(FakeWatchHandle {
                closed: Arc::new(AtomicBool::new(false)),
                errors: Arc::new(Mutex::new(Vec::new())),
            }) as Arc<dyn WatchHandle>)
        });
        let h = harness(
            &ws,
            HarnessOverrides {
                platform: Some(WatchPlatform::Linux),
                pin_folder: Some(pin_folder),
                watch: Some(watch_fn),
                ..Default::default()
            },
        );
        assert_eq!(h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await, WatchSetResult { failed: vec![] });
        let recs = records.lock().expect("lock").clone();
        assert_eq!(recs.len(), 2);
        let mut rels = Vec::new();
        for (watch_path, real) in &recs {
            let s = watch_path.to_string_lossy();
            let rest = s.strip_prefix("/proc/self/fd/").expect("proc self fd prefix");
            assert!(!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
            let r = real.strip_prefix(&ws).expect("rel").to_string_lossy().into_owned();
            rels.push(if r.is_empty() { ".".to_owned() } else { r });
        }
        rels.sort();
        assert_eq!(rels, vec![".", "apps/web"]);
        h.watcher.close_all();
    }
}

/// ts: a pin whose real path differs from the folder is refused, and the pin is closed
#[tokio::test]
async fn pin_whose_real_path_differs_is_refused_and_closed() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    let closed = Arc::new(AtomicUsize::new(0));
    let closed_ref = Arc::clone(&closed);
    let h = harness(
        &ws,
        HarnessOverrides {
            pin_folder: Some(Arc::new(move |folder| {
                let closed_ref = Arc::clone(&closed_ref);
                Box::pin(async move {
                    let elsewhere = PathBuf::from(format!("{}-elsewhere", folder.display()));
                    Ok(WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
                        watch_path: folder,
                        real: elsewhere,
                        verify_after: None,
                        id: None,
                        close: Arc::new(move || {
                            let c = Arc::clone(&closed_ref);
                            Box::pin(async move {
                                c.fetch_add(1, Ordering::SeqCst);
                            })
                        }),
                    }))
                })
            })),
            ..Default::default()
        },
    );
    assert_eq!(
        h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert!(h.fake.all().is_empty(), "nothing was watched");
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    assert_eq!(h.logs(), vec!["moved"]);
    h.watcher.close_all();
}

/// ts: linuxPin maps ENOENT, ENOTDIR and ELOOP from linuxPinFolder to a refused folder and EMFILE to a failed watch
#[tokio::test]
async fn linux_pin_maps_error_codes() {
    for code in ["ENOENT", "ENOTDIR", "ELOOP"] {
        let c = code.to_owned();
        let ans = linux_pin(
            Path::new("/x"),
            Some(Arc::new(move |_| {
                let c = c.clone();
                Box::pin(async move { Err(c) })
            })),
        )
        .await;
        match ans {
            WatchedFolderPinAnswer::Refused(got) => assert_eq!(got, code),
            _ => panic!("expected Refused({code})"),
        }
    }
    match linux_pin(Path::new("/x"), Some(Arc::new(|_| Box::pin(async { Err("EMFILE".to_owned()) })))).await {
        WatchedFolderPinAnswer::Failed(got) => assert_eq!(got, "EMFILE"),
        _ => panic!("expected Failed(EMFILE)"),
    }
    match linux_pin(Path::new("/x"), Some(Arc::new(|_| Box::pin(async { Err("no code with spaces".to_owned()) }))))
        .await
    {
        WatchedFolderPinAnswer::Failed(got) => assert_eq!(got, "error"),
        _ => panic!("expected Failed(error)"),
    }
    let ans = linux_pin(
        Path::new("/x"),
        Some(Arc::new(|_| {
            Box::pin(async {
                Ok(WatchedFolderPin {
                    watch_path: PathBuf::from("/proc/self/fd/7"),
                    real: PathBuf::from("/x"),
                    verify_after: None,
                    id: None,
                    close: Arc::new(|| Box::pin(async {})),
                })
            })
        })),
    )
    .await;
    match ans {
        WatchedFolderPinAnswer::Pinned(pin) => {
            assert_eq!(pin.watch_path, Path::new("/proc/self/fd/7"));
            assert_eq!(pin.real, Path::new("/x"));
        }
        _ => panic!("expected Pinned"),
    }
}

/// ts: macPinFolder opens with O_NOFOLLOW_ANY and not O_NOFOLLOW
#[tokio::test]
async fn mac_pin_folder_uses_o_nofollow_any_and_not_o_nofollow() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    let flags: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
    let flags_ref = Arc::clone(&flags);
    let folder = ws.join("apps/web");
    let custom_open: MacOpenDirFn = Arc::new(move |target, flag| {
        flags_ref.lock().expect("lock").push(flag);
        File::open(target)
    });
    let ans = mac_pin_folder(&folder, Some(custom_open)).await;
    let pin = match ans {
        WatchedFolderPinAnswer::Pinned(p) => p,
        _ => panic!("expected Pinned"),
    };
    let captured = flags.lock().expect("lock").clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0] & O_NOFOLLOW_ANY, O_NOFOLLOW_ANY);
    #[cfg(target_os = "macos")]
    assert_eq!(captured[0] & 0x0100, 0, "must not include O_NOFOLLOW");
    assert_eq!(captured[0] & OS_O_DIRECTORY, OS_O_DIRECTORY);
    assert_eq!(pin.watch_path, folder);
    let verify = pin.verify_after.expect("verify_after");
    assert!(verify().await);
    (pin.close)().await;
}

/// ts: darwin: a folder swapped for another between the open and the watch is caught by verifyAfter and the watch closed
#[tokio::test]
async fn darwin_swapped_folder_caught_by_verify_after() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let fake = FakeWatch::new(Some(Arc::new(|rec, _count| {
        if rec.path.file_name().and_then(|n| n.to_str()) != Some("web") {
            return;
        }
        let old = PathBuf::from(format!("{}-old", rec.path.display()));
        fs::rename(&rec.path, &old).expect("rename web");
        fs::create_dir(&rec.path).expect("recreate web");
    })));
    let ws_clone = ws.clone();
    let log_ref = Arc::clone(&logs);
    let watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
        platform: WatchPlatform::Darwin,
        watch: Some(Arc::clone(&fake.watch_fn)),
        pin_folder: Some(Arc::new(|folder| Box::pin(async move { Ok(mac_pin_folder(&folder, None).await) }))),
        confine: None,
        workspace_root: Arc::new(move |_| {
            let ws = ws_clone.clone();
            Box::pin(async move { Some(ws) })
        }),
        locate: None,
        ref_targets: None,
        on_changed: Arc::new(|_| {}),
        log: Arc::new(move |code| log_ref.lock().expect("lock").push(code.to_owned())),
        enabled: Arc::new(|| true),
        sleep: None,
    });

    assert_eq!(
        watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert!(fake.open().is_empty());
    assert!(fake.all().iter().any(|r| r.path.file_name().and_then(|n| n.to_str()) == Some("web") && r.is_closed()));
    assert_eq!(*logs.lock().expect("lock"), vec!["moved".to_owned()]);
    watcher.close_all();
}

/// ts: the pin is closed after the watch starts, whether verifyAfter passes or fails
#[tokio::test]
async fn pin_closed_after_watch_starts_regardless_of_verify_after() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    for passes in [true, false] {
        let order: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let ord_w = Arc::clone(&order);
        let ord_p = Arc::clone(&order);
        let h = harness(
            &ws,
            HarnessOverrides {
                watch: Some(Arc::new(move |target: &Path, _listener| {
                    let base = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ord_w.lock().expect("lock").push(format!("watch {base}"));
                    struct OrderHandle {
                        ord: Arc<Mutex<Vec<String>>>,
                        base: String,
                    }
                    impl WatchHandle for OrderHandle {
                        fn close(&self) {
                            self.ord.lock().expect("lock").push(format!("unwatch {}", self.base));
                        }
                        fn on_error(&self, _: WatchErrorListener) {}
                    }
                    Ok(Arc::new(OrderHandle { ord: Arc::clone(&ord_w), base }) as Arc<dyn WatchHandle>)
                })),
                pin_folder: Some(Arc::new(move |folder: PathBuf| {
                    let ord_p = Arc::clone(&ord_p);
                    Box::pin(async move {
                        let base = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let ord_v = Arc::clone(&ord_p);
                        let base_v = base.clone();
                        let ord_c = Arc::clone(&ord_p);
                        let base_c = base;
                        Ok(WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
                            watch_path: folder.clone(),
                            real: folder,
                            id: None,
                            verify_after: Some(Arc::new(move || {
                                let ord_v = Arc::clone(&ord_v);
                                let base_v = base_v.clone();
                                Box::pin(async move {
                                    ord_v.lock().expect("lock").push(format!("verify {base_v}"));
                                    passes || base_v != "web"
                                })
                            })),
                            close: Arc::new(move || {
                                let ord_c = Arc::clone(&ord_c);
                                let base_c = base_c.clone();
                                Box::pin(async move {
                                    ord_c.lock().expect("lock").push(format!("close {base_c}"));
                                })
                            }),
                        }))
                    })
                })),
                ..Default::default()
            },
        );
        let answer = h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
        let web: Vec<String> = order.lock().expect("lock").iter().filter(|e| e.ends_with(" web")).cloned().collect();
        if passes {
            assert_eq!(answer, WatchSetResult { failed: vec![] });
            assert_eq!(web, vec!["watch web", "verify web", "close web"]);
        } else {
            assert_eq!(answer, WatchSetResult { failed: vec!["apps/web".to_owned()] });
            assert_eq!(web, vec!["watch web", "verify web", "unwatch web", "close web"]);
        }
        h.watcher.close_all();
    }
}

/// ts: an error event on a watch after set returned closes that app root's watch for every chat and reports watchFailed once
#[tokio::test]
async fn late_watch_error_closes_app_root_and_reports_watch_failed_once() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), ("apps/admin/DESIGN.md", f(DOC))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web", "apps/admin"]).await;
    h.watcher.set("chat-2", "ws-1", 1, &["apps/web"]).await;

    let web: Vec<Recorded> =
        h.fake.open().into_iter().filter(|r| r.real.file_name().and_then(|n| n.to_str()) == Some("web")).collect();
    let before = h.fake.open().len();
    for rec in &web {
        rec.fire_error("ENOSPC");
    }
    settle().await;
    assert_eq!(h.events(), vec![watch_failed("ws-1", "apps/web")]);
    assert_eq!(h.logs(), vec!["ENOSPC"]);
    assert!(h.fake.open().len() < before);
    assert_eq!(h.folders(), vec![".", "apps/admin"], "the other app root keeps its watch");

    assert_eq!(h.watcher.set("chat-2", "ws-1", 2, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    assert_eq!(h.folders(), vec![".", ".", "apps/admin", "apps/web"]);
    h.watcher.close_all();
}

/// ts: creating .aiden/ in the workspace root moves the watch into it, and a canvas.json written there is seen
#[tokio::test]
async fn creating_aiden_moves_watch_into_it_and_sees_canvas_json() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), ("design/system.md", f(DOC))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", "apps/web"]);

    write_tree(
        &ws,
        &[(".aiden/canvas.json", f(&canvas_json(json!([{ "root": "apps/web", "designMd": "design/system.md" }]))))],
    );
    h.fire(".", Some(".aiden"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "design"]);

    fs::write(ws.join(".aiden/canvas.json"), canvas_json(json!([]))).expect("clear overrides");
    h.fire(".aiden", Some("canvas.json"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 2).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"]);
    h.watcher.close_all();
}

/// ts: a watched .aiden/ swapped for a new one inside the debounce is pinned again: the old watch closes and the new folder's canvas.json is seen
#[tokio::test]
async fn swapped_aiden_folder_repins_and_closes_old_watch() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden/canvas.json", f(&canvas_json(json!([]))))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"]);

    let open_before = h.fake.open();
    let before = open_before.iter().find(|r| h.relative(r) == ".aiden").expect(".aiden").clone();
    let kept: Vec<Recorded> = open_before.into_iter().filter(|r| r.id != before.id).collect();

    fs::rename(ws.join(".aiden"), ws.join(".aiden-old")).expect("rename .aiden");
    write_tree(&ws, &[(".aiden/canvas.json", f(&canvas_json(json!([]))))]);
    h.fire(".", Some(".aiden"), "rename");
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    until(|| h.events().len() == 1).await;

    assert!(before.is_closed(), "the old folder's watch is closed");
    assert!(kept.iter().all(|r| !r.is_closed()), "the folders that weren't replaced keep their watch");
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"]);

    let after = h.fake.open().into_iter().find(|r| h.relative(r) == ".aiden").expect("new .aiden");
    assert_ne!(after.id, before.id);

    fs::write(ws.join(".aiden/canvas.json"), canvas_json(json!([{ "root": "apps/web" }]))).expect("write");
    after.fire("rename", Some("canvas.json"));
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    until(|| h.events().len() == 2).await;
    assert!(h.logs().is_empty());
    h.watcher.close_all();
}

/// ts: on Linux, an event naming the held folder itself pins that folder again, even when the folder at its path has the same inode
#[tokio::test]
async fn linux_event_naming_held_folder_repins_even_with_same_inode() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    #[derive(Clone)]
    struct Rec {
        path: PathBuf,
        folder: PathBuf,
        listener: WatchEventListener,
        closed: Arc<AtomicBool>,
    }
    let records: Arc<Mutex<Vec<Rec>>> = Arc::new(Mutex::new(Vec::new()));
    let folders_map: Arc<Mutex<HashMap<PathBuf, PathBuf>>> = Arc::new(Mutex::new(HashMap::new()));
    let fd = Arc::new(AtomicUsize::new(40));
    let events: Arc<Mutex<Vec<DesignSystemChanged>>> = Arc::new(Mutex::new(Vec::new()));

    let fm_pin = Arc::clone(&folders_map);
    let fd_pin = Arc::clone(&fd);
    let fm_watch = Arc::clone(&folders_map);
    let recs_watch = Arc::clone(&records);
    let ws_clone = ws.clone();
    let ev_ref = Arc::clone(&events);
    let clock = MockClock::default();

    let watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
        platform: WatchPlatform::Linux,
        pin_folder: Some(Arc::new(move |folder: PathBuf| {
            let fm_pin = Arc::clone(&fm_pin);
            let n = fd_pin.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                let watch_path = PathBuf::from(format!("/held/fd/{n}"));
                fm_pin.lock().expect("lock").insert(watch_path.clone(), folder.clone());
                let held = fs::symlink_metadata(&folder).expect("lstat");
                Ok(WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
                    watch_path,
                    real: folder,
                    verify_after: None,
                    id: Some(FolderIdentity { dev: held.dev(), ino: held.ino() }),
                    close: Arc::new(|| Box::pin(async {})),
                }))
            })
        })),
        watch: Some(Arc::new(move |target: &Path, listener: WatchEventListener| {
            let folder = fm_watch.lock().expect("lock").get(target).cloned().expect("folder");
            let closed = Arc::new(AtomicBool::new(false));
            recs_watch.lock().expect("lock").push(Rec {
                path: target.to_path_buf(),
                folder,
                listener,
                closed: Arc::clone(&closed),
            });
            Ok(Arc::new(FakeWatchHandle { closed, errors: Arc::new(Mutex::new(Vec::new())) }) as Arc<dyn WatchHandle>)
        })),
        confine: None,
        workspace_root: Arc::new(move |_| {
            let ws = ws_clone.clone();
            Box::pin(async move { Some(ws) })
        }),
        locate: None,
        ref_targets: None,
        on_changed: Arc::new(move |e| ev_ref.lock().expect("lock").push(e)),
        log: Arc::new(|_| {}),
        enabled: Arc::new(|| true),
        sleep: Some(clock.sleep_fn()),
    });

    watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    let web = records.lock().expect("lock").iter().find(|r| r.folder == ws.join("apps/web")).expect("web").clone();
    let self_name = web.path.file_name().and_then(|n| n.to_str()).expect("basename").to_owned();
    (web.listener)("rename", Some(&self_name));
    clock.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    until(|| events.lock().expect("lock").len() == 1).await;
    assert!(web.closed.load(Ordering::SeqCst));
    let mut open: Vec<String> = records
        .lock()
        .expect("lock")
        .iter()
        .filter(|r| !r.closed.load(Ordering::SeqCst))
        .map(|r| {
            let rel = r.folder.strip_prefix(&ws).expect("rel").to_string_lossy().into_owned();
            if rel.is_empty() { ".".to_owned() } else { rel }
        })
        .collect();
    open.sort();
    assert_eq!(open, vec![".", "apps/web"]);
    watcher.close_all();
}

/// ts: two app roots opening at once can't pass the 64-folder cap together while their pins wait
#[tokio::test]
async fn two_concurrent_app_roots_cannot_exceed_64_folder_cap() {
    let deep: Vec<String> = (0..9).map(|i| format!("d{i}/a/b/c/d/e/f/g")).collect();
    let entries: Vec<(String, Entry)> = deep.iter().map(|r| (format!("{r}/index.html"), f(""))).collect();
    let entry_refs: Vec<(&str, Entry)> = entries.iter().map(|(k, _)| (k.as_str(), f(""))).collect();
    let (_g, ws) = workspace(&entry_refs);

    let gate_active = Arc::new(AtomicBool::new(false));
    let gate_notify = Arc::new(Notify::new());
    let waiting = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let fake_holder: Arc<Mutex<Option<FakeWatch>>> = Arc::new(Mutex::new(None));
    let peak_ref = Arc::clone(&peak);
    let fh_ref = Arc::clone(&fake_holder);
    let fake = FakeWatch::new(Some(Arc::new(move |_rec, _count| {
        if let Some(ref fw) = *fh_ref.lock().expect("lock") {
            let cur = fw.open().len() + 1;
            peak_ref.fetch_max(cur, Ordering::SeqCst);
        }
    })));
    *fake_holder.lock().expect("lock") = Some(fake.clone());

    let ga = Arc::clone(&gate_active);
    let gn = Arc::clone(&gate_notify);
    let wt = Arc::clone(&waiting);
    let h = harness(
        &ws,
        HarnessOverrides {
            watch: Some(Arc::clone(&fake.watch_fn)),
            pin_folder: Some(Arc::new(move |folder| {
                let ga = Arc::clone(&ga);
                let gn = Arc::clone(&gn);
                let wt = Arc::clone(&wt);
                Box::pin(async move {
                    if ga.load(Ordering::SeqCst) {
                        let notified = gn.notified();
                        wt.fetch_add(1, Ordering::SeqCst);
                        notified.await;
                    }
                    let ans = if cfg!(target_os = "linux") {
                        linux_pin(&folder, None).await
                    } else {
                        mac_pin_folder(&folder, None).await
                    };
                    Ok(ans)
                })
            })),
            ..Default::default()
        },
    );

    let first_seven: Vec<&str> = deep[..7].iter().map(String::as_str).collect();
    h.watcher.set("chat-1", "ws-1", 1, &first_seven).await;
    assert_eq!(fake.open().len(), 63);

    gate_active.store(true, Ordering::SeqCst);
    let w2 = h.watcher.clone();
    let w3 = h.watcher.clone();
    let d7 = deep[7].clone();
    let d8 = deep[8].clone();
    let second = tokio::spawn(async move { w2.set("chat-2", "ws-1", 1, &[d7.as_str()]).await });
    let third = tokio::spawn(async move { w3.set("chat-3", "ws-1", 1, &[d8.as_str()]).await });

    until(|| waiting.load(Ordering::SeqCst) == 2).await;
    gate_active.store(false, Ordering::SeqCst);
    gate_notify.notify_waiters();

    let a2 = second.await.expect("join 2");
    let a3 = third.await.expect("join 3");
    assert!(peak.load(Ordering::SeqCst) <= DESIGN_MD_WATCH_MAX_FOLDERS, "peak {}", peak.load(Ordering::SeqCst));
    assert!(fake.open().len() <= DESIGN_MD_WATCH_MAX_FOLDERS);
    assert!(a2.failed.len() == 1 || a3.failed.len() == 1, "the cap refused a root");
    assert!(h.logs().contains(&"cap".to_owned()));
    h.watcher.close_all();
}

/// ts: an event while the app root is still opening re-locates after the open, not beside it: no handle leaks and the cap counts every folder
#[tokio::test]
async fn event_during_open_relocates_after_open_without_leaks() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let pins = Arc::new(AtomicUsize::new(0));
    let gate_released = Arc::new(AtomicBool::new(false));
    let gate_notify = Arc::new(Notify::new());

    let p = Arc::clone(&pins);
    let gr = Arc::clone(&gate_released);
    let gn = Arc::clone(&gate_notify);
    let h = harness(
        &ws,
        HarnessOverrides {
            pin_folder: Some(Arc::new(move |folder| {
                let p = Arc::clone(&p);
                let gr = Arc::clone(&gr);
                let gn = Arc::clone(&gn);
                Box::pin(async move {
                    let count = p.fetch_add(1, Ordering::SeqCst) + 1;
                    if count == 2 && !gr.load(Ordering::SeqCst) {
                        gn.notified().await;
                    }
                    let ans = if cfg!(target_os = "linux") {
                        linux_pin(&folder, None).await
                    } else {
                        mac_pin_folder(&folder, None).await
                    };
                    Ok(ans)
                })
            })),
            ..Default::default()
        },
    );

    let w = h.watcher.clone();
    let opening = tokio::spawn(async move { w.set("chat-1", "ws-1", 1, &["apps/web"]).await });
    until(|| pins.load(Ordering::SeqCst) == 2 && h.fake.open().len() == 1).await;

    h.fake.open()[0].fire("rename", None);
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    settle().await;

    gate_released.store(true, Ordering::SeqCst);
    gate_notify.notify_waiters();
    assert_eq!(opening.await.expect("join"), WatchSetResult { failed: vec![] });

    until(|| !h.events().is_empty()).await;
    settle().await;
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"]);
    assert_eq!(h.events(), vec![changed("ws-1", "apps/web")]);

    h.watcher.clear_chat("chat-1");
    assert!(h.folders().is_empty(), "every handle closes with the app root");
    h.watcher.close_all();
}

/// ts: a re-locate started straight after the open disarms a debounce armed meanwhile: one re-locate and one report, not a second at the timer
#[tokio::test]
async fn relocate_after_open_disarms_debounce_armed_meanwhile() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let pins = Arc::new(AtomicUsize::new(0));
    let gate_released = Arc::new(AtomicBool::new(false));
    let gate_notify = Arc::new(Notify::new());

    let p = Arc::clone(&pins);
    let gr = Arc::clone(&gate_released);
    let gn = Arc::clone(&gate_notify);
    let h = harness(
        &ws,
        HarnessOverrides {
            pin_folder: Some(Arc::new(move |folder| {
                let p = Arc::clone(&p);
                let gr = Arc::clone(&gr);
                let gn = Arc::clone(&gn);
                Box::pin(async move {
                    let count = p.fetch_add(1, Ordering::SeqCst) + 1;
                    if count == 2 && !gr.load(Ordering::SeqCst) {
                        gn.notified().await;
                    }
                    let ans = if cfg!(target_os = "linux") {
                        linux_pin(&folder, None).await
                    } else {
                        mac_pin_folder(&folder, None).await
                    };
                    Ok(ans)
                })
            })),
            ..Default::default()
        },
    );

    let w = h.watcher.clone();
    let opening = tokio::spawn(async move { w.set("chat-1", "ws-1", 1, &["apps/web"]).await });
    until(|| pins.load(Ordering::SeqCst) == 2 && h.fake.open().len() == 1).await;

    let first = h.fake.open()[0].clone();
    first.fire("rename", None);
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    first.fire("rename", None);

    gate_released.store(true, Ordering::SeqCst);
    gate_notify.notify_waiters();
    assert_eq!(opening.await.expect("join"), WatchSetResult { failed: vec![] });

    until(|| !h.events().is_empty()).await;
    settle().await;
    let pins_after_relocate = pins.load(Ordering::SeqCst);

    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    settle().await;
    assert_eq!(h.events(), vec![changed("ws-1", "apps/web")], "the re-locate after the open covered the second event");
    assert_eq!(pins.load(Ordering::SeqCst), pins_after_relocate, "no second re-locate at the old timer");
    h.watcher.close_all();
}

/// ts: a workspace root reached through a link is located and confined from one canonical root
#[tokio::test]
async fn symlinked_workspace_root_uses_one_canonical_root() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let link_dir = TempDir::new().expect("link dir");
    let link_path = link_dir.path().join("ws-link");
    symlink(&ws, &link_path).expect("symlink ws");

    let located: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
    let confined_from: Arc<Mutex<std::collections::HashSet<PathBuf>>> =
        Arc::new(Mutex::new(std::collections::HashSet::new()));

    let lp = link_path.clone();
    let loc_ref = Arc::clone(&located);
    let conf_ref = Arc::clone(&confined_from);
    let h = harness(
        &ws,
        HarnessOverrides {
            workspace_root: Some(Arc::new(move |ws_id| {
                let lp = lp.clone();
                Box::pin(async move { (ws_id == "ws-1").then_some(lp) })
            })),
            locate: Some(Arc::new(move |ws_root, app_root| {
                let loc_ref = Arc::clone(&loc_ref);
                Box::pin(async move {
                    loc_ref.lock().expect("lock").push(ws_root.clone());
                    design_md_watch_location(&ws_root, &app_root).await
                })
            })),
            confine: Some(Arc::new(move |ws_real, relative| {
                let conf_ref = Arc::clone(&conf_ref);
                Box::pin(async move {
                    conf_ref.lock().expect("lock").insert(ws_real.clone());
                    let absolute = if relative == "." { ws_real } else { ws_real.join(&relative) };
                    Ok(ConfinedRoot { absolute, relative })
                })
            })),
            ..Default::default()
        },
    );

    assert_eq!(h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    let canonical = fs::canonicalize(&link_path).expect("realpath");
    let conf_vec: Vec<PathBuf> = confined_from.lock().expect("lock").iter().cloned().collect();
    assert_eq!(conf_vec, vec![canonical.clone()]);
    assert_eq!(*located.lock().expect("lock"), vec![canonical]);
    h.watcher.close_all();
}

/// ts: confinedFolder's ENOENT on a waiting folder is the missing state (no failure); a link refusal refuses that folder; EACCES fails the app root's watch with its code
#[tokio::test]
async fn confined_folder_enoent_link_and_eacces_handling() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let answers: Arc<Mutex<HashMap<String, ConfineRefusal>>> = Arc::new(Mutex::new(HashMap::new()));
    let ans_ref = Arc::clone(&answers);
    let h = harness(
        &ws,
        HarnessOverrides {
            confine: Some(Arc::new(move |ws_real, relative| {
                let ans_ref = Arc::clone(&ans_ref);
                Box::pin(async move {
                    if let Some(refusal) = ans_ref.lock().expect("lock").get(&relative).cloned() {
                        return Err(refusal);
                    }
                    let absolute = if relative == "." { ws_real } else { ws_real.join(&relative) };
                    Ok(ConfinedRoot { absolute, relative })
                })
            })),
            ..Default::default()
        },
    );

    answers
        .lock()
        .expect("lock")
        .insert(".aiden".to_owned(), ConfineRefusal { refused: "ENOENT".to_owned(), config: true });
    assert_eq!(h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    assert_eq!(h.folders(), vec![".", "apps/web"]);
    h.watcher.clear_chat("chat-1");

    answers
        .lock()
        .expect("lock")
        .insert(".aiden".to_owned(), ConfineRefusal { refused: "link".to_owned(), config: true });
    assert_eq!(
        h.watcher.set("chat-1", "ws-1", 2, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );

    answers.lock().expect("lock").remove(".aiden");
    answers
        .lock()
        .expect("lock")
        .insert("apps/web".to_owned(), ConfineRefusal { refused: "EACCES".to_owned(), config: false });
    assert_eq!(
        h.watcher.set("chat-1", "ws-1", 3, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert_eq!(h.logs(), vec!["link", "EACCES"]);
    assert!(h.folders().is_empty());
    assert!(h.events().is_empty(), "a failure while set runs is in its answer, not a broadcast");
    h.watcher.close_all();
}

/// ts: darwin: macPinFolder on a real temp folder pins it, and on a real folder whose parent is a link gives an ELOOP refusal
#[tokio::test]
async fn darwin_mac_pin_folder_real_and_symlink_parent() {
    let (_g, ws) = workspace(&[("real/inner/x.txt", f("")), ("linked", link("real"))]);
    if cfg!(target_os = "macos") {
        let pin = match mac_pin_folder(&ws.join("real/inner"), None).await {
            WatchedFolderPinAnswer::Pinned(p) => p,
            WatchedFolderPinAnswer::Refused(c) => panic!("unexpected Refused({c})"),
            WatchedFolderPinAnswer::Failed(c) => panic!("unexpected Failed({c})"),
        };
        assert_eq!(pin.real, ws.join("real/inner"));
        assert!(pin.verify_after.expect("verify_after")().await);
        (pin.close)().await;

        match mac_pin_folder(&ws.join("linked/inner"), None).await {
            WatchedFolderPinAnswer::Refused(c) => assert_eq!(c, "ELOOP"),
            _ => panic!("expected Refused(ELOOP) for linked/inner"),
        }
        match mac_pin_folder(&ws.join("linked"), None).await {
            WatchedFolderPinAnswer::Refused(c) => assert_eq!(c, "ELOOP"),
            _ => panic!("expected Refused(ELOOP) for linked"),
        }
        match mac_pin_folder(&ws.join("gone"), None).await {
            WatchedFolderPinAnswer::Refused(c) => assert_eq!(c, "ENOENT"),
            _ => panic!("expected Refused(ENOENT) for gone"),
        }
    } else {
        // On non-macOS hosts, verify ENOENT mapping via real open_dir_with_flags.
        match mac_pin_folder(&ws.join("gone"), None).await {
            WatchedFolderPinAnswer::Refused(c) => assert_eq!(c, "ENOENT"),
            _ => panic!("expected Refused(ENOENT)"),
        }
    }
}

/// ts: two chats on one app root share one watch; it closes when the last chat's list drops it
#[tokio::test]
async fn two_chats_share_one_watch_until_last_drops() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    h.watcher.set("chat-2", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"], "one set of handles");

    h.watcher.set("chat-1", "ws-1", 2, &[]).await;
    assert_eq!(h.folders(), vec![".", ".aiden", "apps/web"]);
    h.fire("apps/web", Some("DESIGN.md"), "rename");
    h.tick(150).await;
    until(|| h.events().len() == 1).await;

    h.watcher.set("chat-2", "ws-1", 2, &[]).await;
    assert!(h.folders().is_empty());
    h.watcher.close_all();
}

/// ts: a list whose seq isn't newer is ignored, even when it arrives while a newer one is opening
#[tokio::test]
async fn stale_seq_list_is_ignored() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), ("apps/admin/DESIGN.md", f(DOC))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 5, &["apps/web"]).await;
    assert_eq!(h.watcher.set("chat-1", "ws-1", 4, &["apps/admin"]).await, WatchSetResult { failed: vec![] });
    assert_eq!(h.watcher.set("chat-1", "ws-1", 5, &[]).await, WatchSetResult { failed: vec![] });
    assert_eq!(h.folders(), vec![".", "apps/web"]);

    let (r_new, r_old) = tokio::join!(
        h.watcher.set("chat-1", "ws-1", 7, &["apps/admin"]),
        h.watcher.set("chat-1", "ws-1", 6, &["apps/web"]),
    );
    assert_eq!(r_new, WatchSetResult { failed: vec![] });
    assert_eq!(r_old, WatchSetResult { failed: vec![] });
    assert_eq!(h.folders(), vec![".", "apps/admin"]);

    h.watcher.set("chat-1", "ws-1", 8, &[]).await;
    assert_eq!(h.watcher.set("chat-1", "ws-1", 7, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    h.watcher.clear_chat("chat-1");
    assert_eq!(h.watcher.set("chat-1", "ws-1", 8, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    assert!(h.folders().is_empty());

    h.watcher.set("chat-1", "ws-1", 1_764_000_000_000, &["apps/web"]).await;
    assert_eq!(h.folders(), vec![".", "apps/web"]);
    h.watcher.close_all();
}

/// ts: over 8 app roots per chat, or 64 folders, refuses the rest and reports them as failed
#[tokio::test]
async fn caps_at_8_roots_per_chat_and_64_folders() {
    let roots: Vec<String> = (0..9).map(|i| format!("r{i}")).collect();
    let files: Vec<(String, Entry)> = roots.iter().map(|r| (format!("{r}/DESIGN.md"), f(DOC))).collect();
    let refs: Vec<(&str, Entry)> = files.iter().map(|(k, _)| (k.as_str(), f(DOC))).collect();
    let (_g, ws) = workspace(&refs);
    let h = harness(&ws, HarnessOverrides::default());
    let root_refs: Vec<&str> = roots.iter().map(String::as_str).collect();
    let answer = h.watcher.set("chat-1", "ws-1", 1, &root_refs).await;
    assert_eq!(answer, WatchSetResult { failed: vec!["r8".to_owned()] });
    let unique_non_root: std::collections::HashSet<String> =
        h.folders().into_iter().filter(|folder| folder != ".").collect();
    assert_eq!(unique_non_root.len(), DESIGN_MD_WATCH_APP_ROOTS_PER_CHAT);
    h.watcher.close_all();

    let deep: Vec<String> = (0..8).map(|i| format!("d{i}/a/b/c/d/e/f/g")).collect();
    let wide_files: Vec<(String, Entry)> = deep.iter().map(|r| (format!("{r}/index.html"), f(""))).collect();
    let wide_refs: Vec<(&str, Entry)> = wide_files.iter().map(|(k, _)| (k.as_str(), f(""))).collect();
    let (_g2, wide) = workspace(&wide_refs);
    let w = harness(&wide, HarnessOverrides::default());
    let deep_refs: Vec<&str> = deep.iter().map(String::as_str).collect();
    let wide_answer = w.watcher.set("chat-1", "ws-1", 1, &deep_refs).await;
    assert_eq!(wide_answer, WatchSetResult { failed: vec![deep[7].clone()] });
    assert!(w.fake.open().len() <= DESIGN_MD_WATCH_MAX_FOLDERS);
    assert_eq!(w.logs(), vec!["cap"]);
    w.watcher.close_all();
}

/// ts: ENOSPC from watch closes that app root's watch and logs its code once
#[tokio::test]
async fn enospc_from_watch_closes_handles_and_logs_once() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), (".aiden", dir())]);
    let fake = FakeWatch::new(None);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let inner_watch = Arc::clone(&fake.watch_fn);
    let h = harness(
        &ws,
        HarnessOverrides {
            watch: Some(Arc::new(move |target, listener| {
                let n = calls_ref.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 2 {
                    return Err("ENOSPC".to_owned());
                }
                inner_watch(target, listener)
            })),
            ..Default::default()
        },
    );
    assert_eq!(
        h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert!(fake.open().is_empty(), "the handle opened before the failure is closed too");
    assert_eq!(h.logs(), vec!["ENOSPC"]);
    h.watcher.close_all();
}

/// ts: flag off: set watches nothing and clears the chat
#[tokio::test]
async fn flag_off_watches_nothing_and_clears_chat() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert!(!h.folders().is_empty());
    h.off();
    assert_eq!(h.watcher.set("chat-1", "ws-1", 2, &["apps/web"]).await, WatchSetResult { failed: vec![] });
    assert!(h.folders().is_empty());
    assert!(h.fake.open().is_empty());
    h.watcher.close_all();
}

/// ts: forgetWorkspace and closeAll close every watch
#[tokio::test]
async fn forget_workspace_and_close_all_close_every_watch() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC)), ("other/apps/web/DESIGN.md", f(DOC))]);
    let h = harness(&ws, HarnessOverrides::default());
    h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    h.watcher.set("chat-2", "ws-2", 1, &["apps/web"]).await;
    let count = h.fake.open().len();

    h.watcher.forget_workspace("ws-1");
    let remaining = h.fake.open();
    assert!(!remaining.is_empty() && remaining.len() < count);
    assert!(remaining.iter().all(|r| r.real.starts_with(ws.join("other"))));

    h.watcher.close_all();
    assert!(h.fake.open().is_empty());
}

/// ts: a chat's watch closed while it opens leaves nothing open, and an unknown workspace fails by code
#[tokio::test]
async fn watch_closed_while_opening_leaves_nothing_open_and_unknown_workspace_fails() {
    let (_g, ws) = workspace(&[("apps/web/DESIGN.md", f(DOC))]);
    let entered = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(Notify::new());
    let ws_clone = ws.clone();
    let ent = Arc::clone(&entered);
    let gt = Arc::clone(&gate);
    let h = harness(
        &ws,
        HarnessOverrides {
            workspace_root: Some(Arc::new(move |ws_id| {
                let ws_clone = ws_clone.clone();
                let ent = Arc::clone(&ent);
                let gt = Arc::clone(&gt);
                Box::pin(async move {
                    if ws_id == "ws-1" {
                        let notified = gt.notified();
                        ent.store(true, Ordering::SeqCst);
                        notified.await;
                        Some(ws_clone)
                    } else {
                        None
                    }
                })
            })),
            ..Default::default()
        },
    );
    let w = h.watcher.clone();
    let opening = tokio::spawn(async move { w.set("chat-1", "ws-1", 1, &["apps/web"]).await });
    until(|| entered.load(Ordering::SeqCst)).await;
    h.watcher.clear_chat("chat-1");
    gate.notify_waiters();
    drop(opening.await);
    settle().await;
    assert!(h.fake.open().is_empty());

    assert_eq!(
        h.watcher.set("chat-1", "ws-9", 2, &["apps/web"]).await,
        WatchSetResult { failed: vec!["apps/web".to_owned()] }
    );
    assert_eq!(h.logs(), vec!["workspace"]);
    h.watcher.close_all();
}

/// ts: designMdWatchLocation maps locate's answer: lookup for a walk, none for an override, the target for a link
#[tokio::test]
async fn design_md_watch_location_maps_locate_answer() {
    let (_g, ws) = workspace(&[
        ("DESIGN.md", f(DOC)),
        ("apps/web/index.html", f("")),
        ("docs/design.md", f(DOC)),
        ("apps/admin/DESIGN.md", link("../../docs/design.md")),
        (
            ".aiden/canvas.json",
            f(&canvas_json(json!([{ "root": "apps/site", "designMd": "design/tokens/system.md" }]))),
        ),
    ]);
    assert_eq!(
        design_md_watch_location(&ws, "apps/web").await,
        DesignMdWatchLocation {
            file: Some("DESIGN.md".to_owned()),
            source: Some(DesignMdSource::Workspace),
            target_file: None,
            lookup: vec!["apps/web".to_owned(), "apps".to_owned()],
            r#override: None,
            override_wait: None,
        }
    );
    assert_eq!(
        design_md_watch_location(&ws, "apps/admin").await,
        DesignMdWatchLocation {
            file: Some("apps/admin/DESIGN.md".to_owned()),
            source: Some(DesignMdSource::App),
            target_file: Some("docs/design.md".to_owned()),
            lookup: vec![],
            r#override: None,
            override_wait: None,
        }
    );
    assert_eq!(
        design_md_watch_location(&ws, "apps/site").await,
        DesignMdWatchLocation {
            file: None,
            source: None,
            target_file: None,
            lookup: vec![],
            r#override: Some("design/tokens/system.md".to_owned()),
            override_wait: Some(OverrideWait { folder: ".".to_owned(), name: "design".to_owned() }),
        }
    );

    fs::remove_file(ws.join("DESIGN.md")).expect("rm DESIGN.md");
    assert_eq!(
        design_md_watch_location(&ws, "apps/web").await,
        DesignMdWatchLocation {
            file: None,
            source: None,
            target_file: None,
            lookup: vec!["apps/web".to_owned(), "apps".to_owned(), ".".to_owned()],
            r#override: None,
            override_wait: None,
        }
    );
}

/// ts: 6b M6, m-r2-1, m-r2-2: refTargets watches emit designSystemChanged on canvas file events, skip refused folders, and yield budget to another root's primary DESIGN.md watch
/// The cap of 64 folders is filled, 8 of them with `apps/a`'s component folders (`apps/a/r0` first); opening `apps/b`
/// evicts some of those.
async fn harness_at_the_folder_cap(watch: Option<WatchFn>) -> (TempDir, Harness) {
    let mut cap_tree: Vec<(String, Entry)> =
        vec![("apps/a/DESIGN.md".to_owned(), f(DOC)), ("apps/b/DESIGN.md".to_owned(), f(DOC))];
    for i in 0..8 {
        cap_tree.push((format!("apps/a/r{i}/x"), f("")));
    }
    for i in 0..58 {
        cap_tree.push((format!("apps/p{i}/DESIGN.md"), f(DOC)));
    }
    let cap_refs: Vec<(&str, Entry)> = cap_tree
        .iter()
        .map(|(k, v)| {
            let e = match v {
                Entry::File(s) => f(s),
                Entry::Dir => dir(),
                Entry::Symlink(t) => link(t),
            };
            (k.as_str(), e)
        })
        .collect();
    let (guard, ws_cap) = workspace(&cap_refs);

    let filler_locates: Arc<Vec<String>> = Arc::new((0..55).map(|i| format!("apps/p{i}")).collect());
    let next_slot = Arc::new(AtomicUsize::new(0));
    let fl = Arc::clone(&filler_locates);
    let ns = Arc::clone(&next_slot);
    let h_cap = harness(
        &ws_cap,
        HarnessOverrides {
            watch,
            locate: Some(Arc::new(move |_root, app_root| {
                let fl = Arc::clone(&fl);
                let ns = Arc::clone(&ns);
                Box::pin(async move {
                    if app_root == "apps/a" {
                        return DesignMdWatchLocation {
                            file: Some("apps/a/DESIGN.md".to_owned()),
                            source: Some(DesignMdSource::App),
                            lookup: vec![],
                            ..Default::default()
                        };
                    }
                    if app_root == "apps/b" {
                        return DesignMdWatchLocation {
                            file: Some("apps/b/DESIGN.md".to_owned()),
                            source: Some(DesignMdSource::App),
                            lookup: vec!["apps/p50".to_owned(), "apps/p51".to_owned()],
                            ..Default::default()
                        };
                    }
                    let start = ns.fetch_add(8, Ordering::SeqCst);
                    let batch = &fl[start..(start + 8).min(fl.len())];
                    DesignMdWatchLocation {
                        file: Some(format!("{}/DESIGN.md", batch[0])),
                        source: Some(DesignMdSource::App),
                        lookup: batch[1..].to_vec(),
                        ..Default::default()
                    }
                })
            })),
            ref_targets: Some(Arc::new(|_root, app_root, _loc| {
                Box::pin(async move {
                    if app_root == "apps/a" {
                        Ok((0..8)
                            .map(|i| ComponentRefWatchTarget {
                                folder: format!("apps/a/r{i}"),
                                name: format!("C{i}.canvas.tsx"),
                            })
                            .collect())
                    } else {
                        Ok(vec![])
                    }
                })
            })),
            ..Default::default()
        },
    );

    let roots1 = ["f1", "f2", "f3", "f4", "f5", "f6", "apps/a"];
    let res1 = h_cap.watcher.set("chat-fill", "ws-1", 1, &roots1).await;
    assert_eq!(res1, WatchSetResult { failed: vec![] });
    (guard, h_cap)
}

#[tokio::test]
async fn ref_targets_emit_events_skip_refused_and_yield_budget() {
    let mut tree: Vec<(String, Entry)> = vec![
        ("apps/a/DESIGN.md".to_owned(), f(DOC)),
        ("apps/b/DESIGN.md".to_owned(), f(DOC)),
        ("apps/a/src/components/Button.canvas.tsx".to_owned(), f("export function Primary() { return null; }\n")),
    ];
    for i in 0..60 {
        tree.push((format!("apps/b/f{i}/keep"), f("")));
    }
    let tree_refs: Vec<(&str, Entry)> = tree
        .iter()
        .map(|(k, v)| {
            let e = match v {
                Entry::File(s) => f(s),
                Entry::Dir => dir(),
                Entry::Symlink(t) => link(t),
            };
            (k.as_str(), e)
        })
        .collect();
    let (_g, ws) = workspace(&tree_refs);

    // 1) Ref watch fires designSystemChanged and refused ref folder does NOT fail root watch.
    let ref_targets: RefTargetsFn = Arc::new(|_ws, app_root, _loc| {
        Box::pin(async move {
            if app_root == "apps/a" {
                Ok(vec![
                    ComponentRefWatchTarget {
                        folder: "apps/a/src/components".to_owned(),
                        name: "Button.canvas.tsx".to_owned(),
                    },
                    ComponentRefWatchTarget {
                        folder: "../outside-escape".to_owned(),
                        name: "Evil.canvas.tsx".to_owned(),
                    },
                ])
            } else {
                Ok(vec![])
            }
        })
    });
    let h = harness(&ws, HarnessOverrides { ref_targets: Some(ref_targets), ..Default::default() });
    assert_eq!(h.watcher.set("chat-1", "ws-1", 1, &["apps/a"]).await, WatchSetResult { failed: vec![] });
    let ref_rec = h
        .fake
        .open()
        .into_iter()
        .find(|r| r.real.file_name().and_then(|n| n.to_str()) == Some("components"))
        .expect("component ref folder is watched");
    ref_rec.fire("rename", Some("Button.canvas.tsx"));
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS + 10).await;
    until(|| !h.events().is_empty()).await;
    assert_eq!(h.events(), vec![changed("ws-1", "apps/a")]);
    h.watcher.close_all();

    // 2) Two-root budget test: app A opens ref watches up to 64; app B evicts app A's ref watches.
    let (_g2, h_cap) = harness_at_the_folder_cap(None).await;
    assert_eq!(h_cap.fake.open().len(), DESIGN_MD_WATCH_MAX_FOLDERS, "cap of 64 is filled using app A's ref watches");

    let res2 = h_cap.watcher.set("chat-b", "ws-1", 1, &["apps/b"]).await;
    assert_eq!(
        res2,
        WatchSetResult { failed: vec![] },
        "app A's ref watches must never cause cap failure for app B's primary DESIGN.md watch"
    );
    assert_eq!(h_cap.fake.open().len(), DESIGN_MD_WATCH_MAX_FOLDERS);
    h_cap.watcher.close_all();
}

#[tokio::test]
async fn d3_real_notify_watcher_fires_on_disk_edit_and_propagates_watch_errors() {
    let (_g, ws) = workspace(&[("DESIGN.md", f(DOC))]);
    let changed_events: Arc<Mutex<Vec<DesignSystemChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let changed_notify = Arc::new(tokio::sync::Notify::new());
    let events_c = Arc::clone(&changed_events);
    let notify_c = Arc::clone(&changed_notify);
    let ws_for_root = ws.clone();

    let watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
        platform: WatchPlatform::current(),
        watch: None, // Uses the real native `notify` OS watcher!
        pin_folder: None,
        confine: None,
        workspace_root: Arc::new(move |_| {
            let p = ws_for_root.clone();
            Box::pin(async move { Some(p) })
        }),
        locate: None,
        ref_targets: None,
        on_changed: Arc::new(move |ev| {
            events_c.lock().expect("lock").push(ev);
            notify_c.notify_waiters();
        }),
        log: Arc::new(|_| {}),
        enabled: Arc::new(|| true),
        sleep: None,
    });

    let res = watcher.set("chat-real", "ws-real", 1, &["."]).await;
    assert_eq!(res, WatchSetResult { failed: vec![] });

    // Let OS FSEvents/inotify stream arm before modifying DESIGN.md on disk.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    std::fs::write(ws.join("DESIGN.md"), "---\nname: Updated\ncolors:\n  primary: \"#223344\"\n---\n\n## Overview\n")
        .expect("modify DESIGN.md");

    let fired = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if !changed_events.lock().expect("lock").is_empty() {
                return true;
            }
            changed_notify.notified().await;
        }
    })
    .await
    .unwrap_or(false);
    watcher.close_all();
    assert!(fired, "native notify watcher must fire on real DESIGN.md disk modification");
    assert_eq!(
        changed_events.lock().expect("lock")[0],
        DesignSystemChanged { workspace_id: "ws-real".to_owned(), app_root: ".".to_owned(), watch_failed: false }
    );

    // Propagates failure when workspace root does not exist (never silently succeeds with a no-op).
    let missing_path = ws.join("nonexistent-workspace");
    let bad_watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
        platform: WatchPlatform::current(),
        watch: None,
        pin_folder: None,
        confine: None,
        workspace_root: Arc::new(move |_| {
            let p = missing_path.clone();
            Box::pin(async move { Some(p) })
        }),
        locate: None,
        ref_targets: None,
        on_changed: Arc::new(|_| {}),
        log: Arc::new(|_| {}),
        enabled: Arc::new(|| true),
        sleep: None,
    });
    let fail_res = bad_watcher.set("chat-bad", "ws-bad", 1, &["."]).await;
    assert_eq!(fail_res, WatchSetResult { failed: vec![".".to_owned()] });
}

#[tokio::test]
async fn dm1_native_notify_watcher_ignores_access_and_folder_reads_and_fires_on_write() {
    use aiden_design_canvas::design_md::watcher::classify_notify_event_kind;
    use notify::EventKind;
    use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode};

    // Unit-level guarantee (guards Linux inotify open/close/read feedback loops even on macOS):
    assert_eq!(classify_notify_event_kind(EventKind::Access(AccessKind::Open(AccessMode::Any)), false), None);
    assert_eq!(classify_notify_event_kind(EventKind::Access(AccessKind::Read), false), None);
    assert_eq!(classify_notify_event_kind(EventKind::Access(AccessKind::Close(AccessMode::Read)), false), None);
    assert_eq!(classify_notify_event_kind(EventKind::Other, false), None);
    assert_eq!(classify_notify_event_kind(EventKind::Other, true), Some("change"));
    assert_eq!(classify_notify_event_kind(EventKind::Create(CreateKind::File), false), Some("rename"));
    assert_eq!(classify_notify_event_kind(EventKind::Remove(RemoveKind::File), false), Some("rename"));
    assert_eq!(classify_notify_event_kind(EventKind::Modify(ModifyKind::Name(RenameMode::Any)), false), Some("rename"));
    assert_eq!(
        classify_notify_event_kind(EventKind::Modify(ModifyKind::Data(DataChange::Content)), false),
        Some("change")
    );

    // Live filesystem test: reading the watched folder and DESIGN.md fires nothing; writing fires once.
    let (_g, ws) = workspace(&[("DESIGN.md", f(DOC))]);
    let changed_events: Arc<Mutex<Vec<DesignSystemChanged>>> = Arc::new(Mutex::new(Vec::new()));
    let changed_cb = Arc::clone(&changed_events);
    let ws_clone = ws.clone();
    let watcher = DesignMdWatcher::new(DesignMdWatcherDeps {
        platform: WatchPlatform::current(),
        watch: None,
        pin_folder: None,
        confine: None,
        workspace_root: Arc::new(move |_| {
            let p = ws_clone.clone();
            Box::pin(async move { Some(p) })
        }),
        locate: None,
        ref_targets: None,
        on_changed: Arc::new(move |ev| {
            changed_cb.lock().expect("lock").push(ev);
        }),
        log: Arc::new(|_| {}),
        enabled: Arc::new(|| true),
        sleep: None,
    });

    let res = watcher.set("chat-dm1", "ws-dm1", 1, &["."]).await;
    assert_eq!(res, WatchSetResult { failed: Vec::new() });

    // Let macOS FSEvents drain any delayed creation event from `workspace(...)` setup before reading.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    changed_events.lock().expect("lock").clear();

    // Read folder & file repeatedly — must NOT trigger DesignSystemChanged.
    let _entries: Vec<_> = std::fs::read_dir(&ws).expect("read_dir").collect();
    let _content = std::fs::read_to_string(ws.join("DESIGN.md")).expect("read DESIGN.md");
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    assert!(
        changed_events.lock().expect("lock").is_empty(),
        "reading the watched folder must not fire DesignSystemChanged"
    );

    // Now write DESIGN.md — must fire once.
    std::fs::write(ws.join("DESIGN.md"), format!("{DOC}\n<!-- dm1-write -->\n")).expect("write");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if !changed_events.lock().expect("lock").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    watcher.close_all();
    assert_eq!(changed_events.lock().expect("lock").len(), 1, "writing DESIGN.md must fire once");
}

#[tokio::test]
async fn d11_concurrent_set_shares_open_result_and_dropping_first_caller_still_opens() {
    let (_g, ws) = workspace(&[("apps/a/DESIGN.md", f(DOC))]);

    // 1. Failing open: both Chat A and concurrent Chat B must observe the failure.
    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    let (entered_tx, mut entered_rx) = tokio::sync::watch::channel(false);
    let entered_tx = Arc::new(entered_tx);
    let h_fail = harness(
        &ws,
        HarnessOverrides {
            pin_folder: Some(Arc::new(move |_folder| {
                let mut gate_rx = gate_rx.clone();
                let entered_tx = Arc::clone(&entered_tx);
                Box::pin(async move {
                    entered_tx.send_replace(true);
                    gate_rx.wait_for(|&open| open).await.ok();
                    Ok(WatchedFolderPinAnswer::Failed("EMFILE".to_owned()))
                })
            })),
            ..Default::default()
        },
    );
    let w1 = h_fail.watcher.clone();
    let w2 = h_fail.watcher.clone();
    let t1 = tokio::spawn(async move { w1.set("chat-a", "ws-1", 1, &["apps/a"]).await });
    entered_rx.wait_for(|&v| v).await.expect("entered");
    let t2 = tokio::spawn(async move { w2.set("chat-b", "ws-1", 1, &["apps/a"]).await });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    gate_tx.send_replace(true);
    assert_eq!(t1.await.expect("t1"), WatchSetResult { failed: vec!["apps/a".to_owned()] });
    assert_eq!(t2.await.expect("t2"), WatchSetResult { failed: vec!["apps/a".to_owned()] });
    h_fail.watcher.close_all();

    // 2. Dropping first caller's future mid-open does NOT abort opening for a concurrent caller.
    let (gate2_tx, gate2_rx) = tokio::sync::watch::channel(false);
    let (entered2_tx, mut entered2_rx) = tokio::sync::watch::channel(false);
    let entered2_tx = Arc::new(entered2_tx);
    let h_drop = harness(
        &ws,
        HarnessOverrides {
            pin_folder: Some(Arc::new(move |folder| {
                let mut gate2_rx = gate2_rx.clone();
                let entered2_tx = Arc::clone(&entered2_tx);
                Box::pin(async move {
                    entered2_tx.send_replace(true);
                    gate2_rx.wait_for(|&open| open).await.ok();
                    Ok(WatchedFolderPinAnswer::Pinned(WatchedFolderPin {
                        watch_path: folder.clone(),
                        real: folder,
                        verify_after: None,
                        id: None,
                        close: Arc::new(|| Box::pin(async {})),
                    }))
                })
            })),
            ..Default::default()
        },
    );
    let w_a = h_drop.watcher.clone();
    let w_b = h_drop.watcher.clone();
    let dropped_task = tokio::spawn(async move { w_a.set("chat-a", "ws-1", 1, &["apps/a"]).await });
    entered2_rx.wait_for(|&v| v).await.expect("entered2");
    let survivor = tokio::spawn(async move { w_b.set("chat-b", "ws-1", 1, &["apps/a"]).await });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    dropped_task.abort();
    gate2_tx.send_replace(true);
    assert_eq!(survivor.await.expect("survivor"), WatchSetResult { failed: vec![] });
    assert!(!h_drop.fake.open().is_empty(), "watch must remain open for surviving chat");
    h_drop.watcher.close_all();
}

#[test]
fn d14_confined_folder_allows_250_char_path_and_refuses_drive_prefix() {
    use aiden_design_canvas::design_md::support::confined_folder;

    let tmp = tempfile::tempdir().expect("tmp");
    let real_ws = std::fs::canonicalize(tmp.path()).expect("canon");
    // 250-char relative path (>200, <=512) must be accepted (not refused as "shape").
    let seg = "a".repeat(50);
    let long_rel = format!("{seg}/{seg}/{seg}/{seg}/{seg}");
    assert!(long_rel.len() > 200 && long_rel.len() <= 512);
    std::fs::create_dir_all(real_ws.join(&long_rel)).expect("mkdir long");
    let ok = confined_folder(&real_ws, &long_rel).expect("long path <=512 chars accepted");
    assert_eq!(ok.relative, long_rel);

    // Windows drive-letter prefix refused as shape.
    let drive = confined_folder(&real_ws, "C:foo").expect_err("drive prefix refused");
    assert_eq!(drive.refused, "shape");
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().expect("lock") = true;
        self.changed.notify_all();
    }

    fn wait(&self) -> bool {
        let open = self.open.lock().expect("lock");
        *self.changed.wait_timeout_while(open, Duration::from_secs(20), |open| !*open).expect("lock").0
    }
}

/// An event of a real OS watch that goes for the watcher's lock at the moment the watcher closes that watch.
#[derive(Default)]
struct EventAtTheLock {
    arrived: Gate,
    closing: Gate,
    passed: Gate,
}

struct ClosingLetsTheEventGo {
    inner: Arc<dyn WatchHandle>,
    event: Arc<EventAtTheLock>,
}

impl WatchHandle for ClosingLetsTheEventGo {
    fn close(&self) {
        self.event.closing.open();
        self.inner.close();
    }

    fn on_error(&self, listener: WatchErrorListener) {
        self.inner.on_error(listener);
    }
}

/// `folder` gets a real OS watch that holds its events until it is closed, every other folder a fake one.
fn watch_with_an_event_at_the_lock(folder: &'static str, event: &Arc<EventAtTheLock>) -> WatchFn {
    let others = FakeWatch::new(None).watch_fn;
    let event = Arc::clone(event);
    Arc::new(move |target, listener| {
        let real = fs::canonicalize(target).expect("watched folder");
        if !real.ends_with(folder) {
            return others(target, listener);
        }
        let held = Arc::clone(&event);
        let inner = native_notify_watch(
            target,
            Arc::new(move |kind, name| {
                held.arrived.open();
                held.closing.wait();
                listener(kind, name);
                held.passed.open();
            }),
        )?;
        Ok(Arc::new(ClosingLetsTheEventGo { inner, event: Arc::clone(&event) }) as Arc<dyn WatchHandle>)
    })
}

/// Runs `close` on a thread of its own, so that a close that waits for the event fails the test and does not hang it.
fn returns_although_an_event_waits(event: &EventAtTheLock, close: impl FnOnce() + Send + 'static) {
    assert!(event.arrived.wait(), "the write must reach the watch");
    let (done, returned) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        close();
        done.send(()).ok();
    });
    returned.recv_timeout(Duration::from_secs(20)).expect("closing a watch must not wait for its event");
    assert!(event.passed.wait(), "the event must get the lock in the end");
}

#[tokio::test]
async fn closing_a_watch_does_not_wait_for_an_event_that_wants_the_same_lock() {
    type Close = fn(&DesignMdWatcher);
    let closes: [Close; 3] = [
        |watcher| watcher.close_all(),
        |watcher| watcher.clear_chat("chat-1"),
        |watcher| watcher.forget_workspace("ws-1"),
    ];
    for close in closes {
        let (_g, ws) = workspace(&[("apps/a/DESIGN.md", f(DOC))]);
        let event = Arc::new(EventAtTheLock::default());
        let watch = Some(watch_with_an_event_at_the_lock("apps/a", &event));
        let h = harness(&ws, HarnessOverrides { watch, ..Default::default() });
        let opened = h.watcher.set("chat-1", "ws-1", 1, &["apps/a"]).await;
        assert_eq!(opened, WatchSetResult { failed: vec![] });

        fs::write(ws.join("apps/a/DESIGN.md"), format!("{DOC}\nchanged\n")).expect("write");
        let watcher = h.watcher.clone();
        returns_although_an_event_waits(&event, move || close(&watcher));

        assert!(h.clock.inner.lock().expect("lock").timers.is_empty(), "a late event must not start a reload");
        assert_eq!(h.events(), vec![]);
        // The same folder can be watched again.
        let opened = h.watcher.set("chat-1", "ws-1", 2, &["apps/a"]).await;
        assert_eq!(opened, WatchSetResult { failed: vec![] });
        h.watcher.close_all();
    }
}

#[tokio::test]
async fn evicting_a_watch_does_not_wait_for_an_event_that_wants_the_same_lock() {
    let event = Arc::new(EventAtTheLock::default());
    let (_g, h) = harness_at_the_folder_cap(Some(watch_with_an_event_at_the_lock("apps/a/r0", &event))).await;

    fs::write(h.ws.join("apps/a/r0/C0.canvas.tsx"), "changed").expect("write");
    let watcher = h.watcher.clone();
    returns_although_an_event_waits(&event, move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let opened = runtime.block_on(watcher.set("chat-b", "ws-1", 1, &["apps/b"]));
        assert_eq!(opened, WatchSetResult { failed: vec![] });
    });

    assert!(h.clock.inner.lock().expect("lock").timers.is_empty(), "an evicted folder must not start a reload");
    assert_eq!(h.events(), vec![]);
    h.watcher.close_all();
}
