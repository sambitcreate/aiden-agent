//! port-of: main/services/dictation-key-state.test.ts

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use aiden_voice::key_state::{KeyWatchChild, KeyWatchSink, watch_mac_key_until_up};

struct FakeChild {
    killed: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    sink: KeyWatchSink,
    exit_code_on_kill: Option<i32>,
}

impl KeyWatchChild for FakeChild {
    fn kill(&mut self) {
        self.killed.store(true, Ordering::SeqCst);
        self.done.store(true, Ordering::SeqCst);
        self.sink.emit_exit(self.exit_code_on_kill);
    }
    fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

/// ts: watchMacKeyUntilUp returns null when spawn fails
#[test]
fn watch_mac_key_until_up_returns_null_when_spawn_fails() {
    let stop = watch_mac_key_until_up(2, || {}, None::<fn()>, |_, _, _| Err("spawn failed".into()));
    assert!(stop.is_none());
}

/// ts: watchMacKeyUntilUp fires onRelease when the watcher exits cleanly
#[test]
fn watch_mac_key_until_up_fires_on_release_when_watcher_exits_cleanly() {
    let releases = Arc::new(Mutex::new(Vec::new()));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let r = Arc::clone(&releases);
    let f = Arc::clone(&failures);
    let sink_slot: Arc<Mutex<Option<KeyWatchSink>>> = Arc::new(Mutex::new(None));
    let ss = Arc::clone(&sink_slot);

    let stop = watch_mac_key_until_up(
        2,
        move || r.lock().unwrap().push(1),
        Some(move || f.lock().unwrap().push(1)),
        move |_, _, sink| {
            *ss.lock().unwrap() = Some(sink.clone());
            Ok(Box::new(FakeChild {
                killed: Arc::new(AtomicBool::new(false)),
                done: Arc::new(AtomicBool::new(false)),
                sink,
                exit_code_on_kill: Some(1),
            }))
        },
    )
    .unwrap();
    sink_slot.lock().unwrap().as_ref().unwrap().emit_exit(Some(0));
    assert_eq!(*releases.lock().unwrap(), vec![1]);
    assert!(failures.lock().unwrap().is_empty());
    stop.stop();
}

/// ts: watchMacKeyUntilUp reports failure on a non-zero exit without releasing
#[test]
fn watch_mac_key_until_up_reports_failure_on_non_zero_exit_without_releasing() {
    let releases = Arc::new(Mutex::new(Vec::new()));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let r = Arc::clone(&releases);
    let f = Arc::clone(&failures);
    let sink_slot: Arc<Mutex<Option<KeyWatchSink>>> = Arc::new(Mutex::new(None));
    let ss = Arc::clone(&sink_slot);

    let _stop = watch_mac_key_until_up(
        2,
        move || r.lock().unwrap().push(1),
        Some(move || f.lock().unwrap().push(1)),
        move |_, _, sink| {
            *ss.lock().unwrap() = Some(sink.clone());
            Ok(Box::new(FakeChild {
                killed: Arc::new(AtomicBool::new(false)),
                done: Arc::new(AtomicBool::new(false)),
                sink,
                exit_code_on_kill: Some(1),
            }))
        },
    )
    .unwrap();
    sink_slot.lock().unwrap().as_ref().unwrap().emit_exit(Some(1));
    assert!(releases.lock().unwrap().is_empty());
    assert_eq!(*failures.lock().unwrap(), vec![1]);
}

/// ts: watchMacKeyUntilUp stop kills the child without firing onRelease or onFailed
#[test]
fn watch_mac_key_until_up_stop_kills_child_without_firing_callbacks() {
    let releases = Arc::new(Mutex::new(Vec::new()));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let killed = Arc::new(AtomicBool::new(false));
    let r = Arc::clone(&releases);
    let f = Arc::clone(&failures);
    let k = Arc::clone(&killed);

    let stop = watch_mac_key_until_up(
        49,
        move || r.lock().unwrap().push(1),
        Some(move || f.lock().unwrap().push(1)),
        move |_, _, sink| {
            Ok(Box::new(FakeChild { killed: k, done: Arc::new(AtomicBool::new(false)), sink, exit_code_on_kill: None }))
        },
    )
    .unwrap();
    stop.stop();
    assert!(killed.load(Ordering::SeqCst));
    assert!(releases.lock().unwrap().is_empty());
    assert!(failures.lock().unwrap().is_empty());
}
