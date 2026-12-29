//! Rust-only: on macOS an OS watcher ends only after the event it is delivering has returned. The folders open one
//! after the other, and no watch tells of a change made before it was open.

use std::sync::Condvar;
use std::time::Duration;

use aiden_design_canvas::design_md::watcher::native_notify_watch;

use super::*;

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

/// rust-only: the error listener reads `entry.isRef` when the error comes (`watcher.ts:560`)
#[tokio::test]
async fn an_error_of_a_component_folder_that_became_a_design_md_folder_is_reported() {
    let (_g, ws) = workspace(&[("apps/a/DESIGN.md", f(DOC)), ("apps/Button.canvas.tsx", f("export {};\n"))]);
    let components = ComponentRefWatchTarget { folder: "apps".to_owned(), name: "Button.canvas.tsx".to_owned() };
    let ref_targets: RefTargetsFn = Arc::new(move |_, _, _| {
        let targets = vec![components.clone()];
        Box::pin(async move { Ok(targets) })
    });
    let h = harness(&ws, HarnessOverrides { ref_targets: Some(ref_targets), ..Default::default() });
    let opened = h.watcher.set("chat-1", "ws-1", 1, &["apps/a"]).await;
    assert_eq!(opened, WatchSetResult { failed: vec![] });
    let apps = h.fake.open().into_iter().find(|r| r.real == ws.join("apps")).expect("the component folder is watched");

    // Without its own DESIGN.md the app looks for one in the folders above, `apps` among them.
    fs::remove_file(ws.join("apps/a/DESIGN.md")).expect("remove");
    h.fire("apps/a", Some("DESIGN.md"), "rename");
    h.tick(DESIGN_MD_WATCH_DEBOUNCE_MS).await;
    until(|| h.events().len() == 1).await;
    assert!(!apps.is_closed(), "the same watch now stands for a DESIGN.md folder");

    apps.fire_error("EIO");
    settle().await;
    assert_eq!(h.events(), vec![changed("ws-1", "apps/a"), watch_failed("ws-1", "apps/a")]);
    assert!(apps.is_closed());
}

/// The Styles frame read "no DESIGN.md" when it asked for the watch; the file came before the folder's watch was open.
#[tokio::test]
async fn a_file_that_came_while_the_folders_opened_is_reported_once() {
    let (_g, ws) = workspace(&[("apps/web/index.html", f("x")), (".aiden", dir())]);
    let root = ws.clone();
    let fake = FakeWatch::new(Some(Arc::new(move |_opening: &Recorded, before: usize| {
        if before == 0 {
            // Later than the call by more than the clocks can differ.
            let (_open, never) = std::sync::mpsc::channel::<()>();
            assert!(never.recv_timeout(Duration::from_millis(20)).is_err());
            fs::write(root.join("apps/web/DESIGN.md"), DOC).expect("write DESIGN.md");
        }
    })));
    let h = harness(&ws, HarnessOverrides { watch: Some(Arc::clone(&fake.watch_fn)), ..Default::default() });
    let answer = h.watcher.set("chat-1", "ws-1", 1, &["apps/web"]).await;
    assert_eq!(answer, WatchSetResult { failed: vec![] });
    until(|| !h.events().is_empty()).await;
    settle().await;
    assert_eq!(h.events(), vec![changed("ws-1", "apps/web")]);
    assert_eq!(h.watcher.open_apps("ws-1"), ["apps/web"]);
    h.watcher.close_all();
    assert!(fake.open().is_empty() && h.watcher.open_apps("ws-1").is_empty());
}
