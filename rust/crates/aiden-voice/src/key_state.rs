//! macOS hold-to-talk key release watcher (`main/services/dictation-key-state.ts`).

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Polling delay inside the JXA CoreGraphics key-state loop (seconds).
pub const HOLD_KEY_WATCH_DELAY_SEC: f64 = 0.08;

/// Build the JXA script that blocks until macOS virtual key `key_code` is released.
#[must_use]
pub fn mac_key_watch_jxa_script(key_code: u8) -> String {
    format!(
        "ObjC.import(\"CoreGraphics\"); var code = {key_code}; while ($.CGEventSourceKeyState(1, code)) {{ delay({HOLD_KEY_WATCH_DELAY_SEC}); }}"
    )
}

/// Abstract child process handle for `watch_mac_key_until_up` so tests never spawn real `osascript`.
pub trait KeyWatchChild: Send {
    /// Terminate the watcher process if still running.
    fn kill(&mut self);
    /// Whether the child has already exited or been killed.
    fn is_done(&self) -> bool;
}

/// Handle returned by `watch_mac_key_until_up`; calling `stop` kills the watcher
/// without firing `on_release` or `on_failed`.
pub struct KeyWatchHandle {
    stopped: Arc<AtomicBool>,
    child: Arc<Mutex<Box<dyn KeyWatchChild>>>,
}

impl KeyWatchHandle {
    /// Stop watching and kill the child process without invoking callbacks.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Ok(mut child) = self.child.lock()
            && !child.is_done()
        {
            child.kill();
        }
    }
}

type OnceCallback = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

/// Event sink passed to the spawner to report child exit or spawn/process error.
#[derive(Clone)]
pub struct KeyWatchSink {
    stopped: Arc<AtomicBool>,
    settled: Arc<AtomicBool>,
    on_release: OnceCallback,
    on_failed: OnceCallback,
}

impl KeyWatchSink {
    fn finish(&self, released: bool) {
        if self.stopped.load(Ordering::SeqCst) || self.settled.swap(true, Ordering::SeqCst) {
            return;
        }
        if released {
            if let Ok(mut slot) = self.on_release.lock()
                && let Some(cb) = slot.take()
            {
                cb();
            }
        } else if let Ok(mut slot) = self.on_failed.lock()
            && let Some(cb) = slot.take()
        {
            cb();
        }
    }

    /// Report child exit code (`Some(0)` fires `on_release`, anything else fires `on_failed`).
    pub fn emit_exit(&self, code: Option<i32>) {
        self.finish(code == Some(0));
    }

    /// Report child process error (fires `on_failed`).
    pub fn emit_error(&self) {
        self.finish(false);
    }
}

/// Spawn a key-release watcher for macOS virtual key `key_code` (0..=127).
/// Returns `None` if `key_code > 127` or spawning fails.
pub fn watch_mac_key_until_up<S, R, F>(
    key_code: u16,
    on_release: R,
    on_failed: Option<F>,
    spawn_fn: S,
) -> Option<KeyWatchHandle>
where
    R: FnOnce() + Send + 'static,
    F: FnOnce() + Send + 'static,
    S: FnOnce(&str, &[String], KeyWatchSink) -> Result<Box<dyn KeyWatchChild>, String>,
{
    if key_code > 127 {
        return None;
    }
    let stopped = Arc::new(AtomicBool::new(false));
    let settled = Arc::new(AtomicBool::new(false));
    let sink = KeyWatchSink {
        stopped: Arc::clone(&stopped),
        settled,
        on_release: Arc::new(Mutex::new(Some(Box::new(on_release)))),
        on_failed: Arc::new(Mutex::new(on_failed.map(|f| Box::new(f) as Box<dyn FnOnce() + Send>))),
    };
    #[allow(clippy::cast_possible_truncation)]
    let args = vec!["-l".into(), "JavaScript".into(), "-e".into(), mac_key_watch_jxa_script(key_code as u8)];
    let child = spawn_fn("/usr/bin/osascript", &args, sink).ok()?;
    Some(KeyWatchHandle { stopped, child: Arc::new(Mutex::new(child)) })
}
