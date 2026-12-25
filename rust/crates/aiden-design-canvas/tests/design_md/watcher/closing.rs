//! Rust-only: on macOS an OS watcher ends only after the event it is delivering has returned.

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
