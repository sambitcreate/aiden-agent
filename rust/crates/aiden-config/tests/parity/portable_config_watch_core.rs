//! port-of: main/services/portable-config-watch-core.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_config::{
    AfterReload, CredentialSnapshotError, LastSafeSnapshotReload, LastSafeSnapshotTracker, PortableConfigWatcher,
    PortableCredentialSnapshot, SafeSnapshotTransition, ThrottledTrigger, TriggerAction,
};
use aiden_json::{Value, json};

fn counting_watcher(changed: bool, changes: Arc<AtomicUsize>) -> PortableConfigWatcher<String> {
    PortableConfigWatcher::new(
        move || Ok(changed),
        move || {
            changes.fetch_add(1, Ordering::SeqCst);
        },
        |error| panic!("{error}"),
    )
}

/// ts: a changed file notifies the renderer exactly once
#[test]
fn a_changed_file_notifies_the_renderer_exactly_once() {
    let changes = Arc::new(AtomicUsize::new(0));
    counting_watcher(true, changes.clone()).refresh();
    assert_eq!(changes.load(Ordering::SeqCst), 1);
}

/// ts: an unchanged file does not notify the renderer
#[test]
fn an_unchanged_file_does_not_notify_the_renderer() {
    let changes = Arc::new(AtomicUsize::new(0));
    let watcher = counting_watcher(false, changes.clone());
    watcher.refresh();
    watcher.refresh();
    assert_eq!(changes.load(Ordering::SeqCst), 0);
}

/// ts: concurrent refreshes coalesce into one re-read
#[test]
fn concurrent_refreshes_coalesce_into_one_re_read() {
    let reloads = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate_rx = Mutex::new(gate_rx);
    let counter = reloads.clone();
    let watcher = Arc::new(PortableConfigWatcher::<String>::new(
        move || {
            counter.fetch_add(1, Ordering::SeqCst);
            entered_tx.send(()).ok();
            gate_rx.lock().unwrap().recv().ok();
            Ok(true)
        },
        || {},
        |error| panic!("{error}"),
    ));
    let first = {
        let w = watcher.clone();
        std::thread::spawn(move || w.refresh())
    };
    entered_rx.recv().unwrap();
    let joiners: Vec<_> = (0..2)
        .map(|_| {
            let w = watcher.clone();
            std::thread::spawn(move || w.refresh())
        })
        .collect();
    while watcher.joined_refreshes() < 2 {
        std::thread::yield_now();
    }
    assert_eq!(reloads.load(Ordering::SeqCst), 1, "focus storms must not queue a re-read each");
    gate_tx.send(()).unwrap();
    drop(gate_tx);
    first.join().unwrap();
    for j in joiners {
        j.join().unwrap();
    }
    assert_eq!(reloads.load(Ordering::SeqCst), 1);
}

/// ts: a refresh after the previous one settles starts a fresh re-read
#[test]
fn a_refresh_after_the_previous_one_settles_starts_a_fresh_re_read() {
    let reloads = Arc::new(AtomicUsize::new(0));
    let counter = reloads.clone();
    let watcher = PortableConfigWatcher::<String>::new(
        move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        },
        || {},
        |error| panic!("{error}"),
    );
    watcher.refresh();
    watcher.refresh();
    assert_eq!(reloads.load(Ordering::SeqCst), 2, "coalescing must not latch the slot shut");
}

/// ts: a failed re-read is reported and does not reject the caller
#[test]
fn a_failed_re_read_is_reported_and_does_not_reject_the_caller() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = seen.clone();
    let watcher = PortableConfigWatcher::new(
        || Err("EACCES".to_owned()),
        || panic!("must not announce a change it never observed"),
        move |error| sink.lock().unwrap().push(error),
    );
    watcher.refresh();
    assert_eq!(*seen.lock().unwrap(), ["EACCES"]);
}

/// ts: a failure does not wedge later refreshes
#[test]
fn a_failure_does_not_wedge_later_refreshes() {
    let attempt = Arc::new(AtomicUsize::new(0));
    let changes = Arc::new(AtomicUsize::new(0));
    let (a, c) = (attempt.clone(), changes.clone());
    let watcher = PortableConfigWatcher::<String>::new(
        move || if a.fetch_add(1, Ordering::SeqCst) == 0 { Err("transient".into()) } else { Ok(true) },
        move || {
            c.fetch_add(1, Ordering::SeqCst);
        },
        |_| {},
    );
    watcher.refresh();
    watcher.refresh();
    assert_eq!(changes.load(Ordering::SeqCst), 1);
}

fn endpoint(e: &str) -> Value {
    json!({ "endpoint": e })
}

/// ts: unsafe reloads cannot replace the last successfully reconciled snapshot
#[test]
fn unsafe_reloads_cannot_replace_the_last_successfully_reconciled_snapshot() {
    let mut tracker = LastSafeSnapshotTracker::new();
    tracker.seed(Some(endpoint("https://a.example")), true);
    assert_eq!(
        tracker.after_reload(Some(endpoint("defaults")), false, true),
        AfterReload { comparison: None, should_notify: false }
    );
    assert_eq!(
        tracker.after_reload(Some(endpoint("https://b.example")), true, true),
        AfterReload {
            comparison: Some(SafeSnapshotTransition {
                previous: endpoint("https://a.example"),
                current: endpoint("https://b.example")
            }),
            should_notify: true
        }
    );
}

/// ts: a repaired file retries reconciliation until its exact transition commits
#[test]
fn a_repaired_file_retries_reconciliation_until_its_exact_transition_commits() {
    let mut tracker = LastSafeSnapshotTracker::new();
    let a = endpoint("https://a.example");
    let repaired = endpoint("defaults");
    tracker.seed(Some(a.clone()), true);
    tracker.after_reload(None, false, true);
    let expected = AfterReload {
        comparison: Some(SafeSnapshotTransition { previous: a.clone(), current: repaired.clone() }),
        should_notify: true,
    };
    assert_eq!(
        tracker.after_reload(Some(repaired.clone()), true, false),
        expected,
        "a repair equal to the unsafe projection still reconciles"
    );
    assert_eq!(
        tracker.after_reload(Some(repaired.clone()), true, false),
        expected,
        "a failed side effect remains pending"
    );
    tracker.commit(repaired.clone());
    assert_eq!(
        tracker.after_reload(Some(repaired), true, false),
        AfterReload { comparison: None, should_notify: false }
    );
}

type Transitions = Arc<Mutex<Vec<(Value, Value)>>>;

struct Harness {
    cache: Arc<Mutex<Value>>,
    disk: Arc<Mutex<Value>>,
    safe: Arc<AtomicBool>,
    transitions: Transitions,
}

impl Harness {
    fn new(initial: Value) -> Self {
        Self {
            cache: Arc::new(Mutex::new(initial.clone())),
            disk: Arc::new(Mutex::new(initial)),
            safe: Arc::new(AtomicBool::new(true)),
            transitions: Arc::default(),
        }
    }

    fn reload(
        &self,
        disk_reload: bool,
        on_reconcile: impl Fn(&Value, &Value) + Send + Sync + 'static,
    ) -> LastSafeSnapshotReload<Value> {
        let (safe, cache_read) = (self.safe.clone(), self.cache.clone());
        let (cache, disk) = (self.cache.clone(), self.disk.clone());
        let transitions = self.transitions.clone();
        LastSafeSnapshotReload::new(
            move || safe.load(Ordering::SeqCst),
            move || cache_read.lock().unwrap().clone(),
            move || {
                if !disk_reload {
                    return false;
                }
                let disk = disk.lock().unwrap().clone();
                let mut cache = cache.lock().unwrap();
                let changed = aiden_json::to_string(&cache) != aiden_json::to_string(&disk);
                *cache = disk;
                changed
            },
            move |previous, current| {
                transitions.lock().unwrap().push((previous.clone(), current.clone()));
                on_reconcile(previous, current);
            },
        )
    }

    fn set_disk(&self, value: Value) {
        *self.disk.lock().unwrap() = value;
    }

    fn set_cache(&self, value: Value) {
        *self.cache.lock().unwrap() = value;
    }
}

/// ts: the composed reload reconciles the cached before-state with one disk change
#[test]
fn the_composed_reload_reconciles_the_cached_before_state_with_one_disk_change() {
    let h = Harness::new(endpoint("https://a.example"));
    let reload = h.reload(true, |_, _| {});
    h.set_disk(endpoint("https://b.example"));
    assert!(reload.run().unwrap());
    assert_eq!(*h.transitions.lock().unwrap(), [(endpoint("https://a.example"), endpoint("https://b.example"))]);
    assert!(!reload.run().unwrap());
    assert_eq!(h.transitions.lock().unwrap().len(), 1);

    h.safe.store(false, Ordering::SeqCst);
    h.set_disk(endpoint("unsafe-defaults"));
    assert!(!reload.run().unwrap());
    h.safe.store(true, Ordering::SeqCst);
    h.set_disk(endpoint("https://c.example"));
    assert!(reload.run().unwrap());
    assert_eq!(
        h.transitions.lock().unwrap().last().cloned(),
        Some((endpoint("https://b.example"), endpoint("https://c.example")))
    );
}

/// ts: an app-authored mutation reconciles before advancing the baseline
#[test]
fn an_app_authored_mutation_reconciles_before_advancing_the_baseline() {
    let h = Harness::new(json!({ "servers": [] }));
    let reload = h.reload(true, |_, _| {});
    assert!(!reload.run().unwrap());
    h.set_cache(json!({ "servers": ["added-in-settings"] }));
    h.set_disk(json!({ "servers": ["added-in-settings"] }));
    reload.sync_current().unwrap();
    assert_eq!(
        *h.transitions.lock().unwrap(),
        [(json!({ "servers": [] }), json!({ "servers": ["added-in-settings"] }))]
    );
    h.set_disk(json!({ "servers": [] }));
    assert!(reload.run().unwrap());
    assert_eq!(
        *h.transitions.lock().unwrap(),
        [
            (json!({ "servers": [] }), json!({ "servers": ["added-in-settings"] })),
            (json!({ "servers": ["added-in-settings"] }), json!({ "servers": [] })),
        ]
    );
}

/// ts: snapshot sync reconciles an unrelated external edit already absorbed by a mutation
#[test]
fn snapshot_sync_reconciles_an_unrelated_external_edit_already_absorbed_by_a_mutation() {
    let a = json!({ "providerLabel": "A", "mcpEndpoint": "https://mcp-a.example" });
    let b = json!({ "providerLabel": "B", "mcpEndpoint": "https://mcp-b.example" });
    let h = Harness::new(a.clone());
    let reload = h.reload(false, |_, _| {});
    assert!(!reload.run().unwrap());
    h.set_cache(b.clone());
    reload.sync_current().unwrap();
    assert_eq!(*h.transitions.lock().unwrap(), [(a, b)]);
}

/// ts: a snapshot absorbed during reconciliation is reconciled before the baseline advances
#[test]
fn a_snapshot_absorbed_during_reconciliation_is_reconciled_before_the_baseline_advances() {
    let h = Harness::new(json!({ "servers": ["A"] }));
    let disconnected: Arc<Mutex<Vec<String>>> = Arc::default();
    let absorb = Arc::new(AtomicBool::new(true));
    let (cache, disk, sink, flag) = (h.cache.clone(), h.disk.clone(), disconnected.clone(), absorb.clone());
    let reload = h.reload(true, move |previous, current| {
        let servers = |v: &Value| -> Vec<String> {
            v.get("servers").and_then(Value::as_array).unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect()
        };
        let now = servers(current);
        for server in servers(previous) {
            if !now.contains(&server) {
                sink.lock().unwrap().push(server);
            }
        }
        if flag.swap(false, Ordering::SeqCst) {
            *cache.lock().unwrap() = json!({ "servers": ["C"] });
            *disk.lock().unwrap() = json!({ "servers": ["C"] });
        }
    });
    assert!(!reload.run().unwrap());
    h.set_disk(json!({ "servers": ["B"] }));
    assert!(reload.run().unwrap());
    assert_eq!(
        *h.transitions.lock().unwrap(),
        [
            (json!({ "servers": ["A"] }), json!({ "servers": ["B"] })),
            (json!({ "servers": ["B"] }), json!({ "servers": ["C"] })),
        ]
    );
    assert_eq!(*disconnected.lock().unwrap(), ["A", "B"]);
    assert!(!reload.run().unwrap(), "the absorbed late edit becomes the committed baseline");
    assert_eq!(h.transitions.lock().unwrap().len(), 2);
    h.set_disk(json!({ "servers": [] }));
    assert!(reload.run().unwrap());
    assert_eq!(*disconnected.lock().unwrap(), ["A", "B", "C"]);
}

/// ts: a focus storm re-reads once now and once when the interval ends
#[test]
fn a_focus_storm_re_reads_once_now_and_once_when_the_interval_ends() {
    let mut focus = ThrottledTrigger::new(2_000);
    let mut now = 0i64;
    let mut runs = 0;
    let mut timer: Option<i64> = None;
    let tick = |now: &mut i64, ms: i64, timer: &mut Option<i64>, focus: &mut ThrottledTrigger, runs: &mut i32| {
        *now += ms;
        if let Some(at) = *timer
            && at <= *now
        {
            *timer = None;
            focus.fire(at);
            *runs += 1;
        }
    };
    for _ in 0..20 {
        match focus.trigger(now) {
            TriggerAction::RunNow => runs += 1,
            TriggerAction::ScheduleAt(at) => timer = Some(at),
            TriggerAction::Ignore => {}
        }
        tick(&mut now, 50, &mut timer, &mut focus, &mut runs);
    }
    assert_eq!(runs, 1);
    tick(&mut now, 2_000, &mut timer, &mut focus, &mut runs);
    assert_eq!(runs, 2);
    tick(&mut now, 10_000, &mut timer, &mut focus, &mut runs);
    assert_eq!(runs, 2);
    assert_eq!(focus.trigger(now), TriggerAction::RunNow);
    focus.dispose();
}

/// rust: a panicking listener still settles the refresh, so later refreshes run (TS clears the
/// in-flight slot in `.finally` even when a callback throws)
#[test]
fn a_panicking_listener_still_settles_the_refresh() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let watcher = Arc::new(PortableConfigWatcher::<String>::new(
        move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        },
        || panic!("listener failed"),
        |_| {},
    ));
    let first = watcher.clone();
    let joined = std::thread::spawn(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| first.refresh())));
    assert!(joined.join().unwrap().is_err());
    assert_eq!(watcher.joined_refreshes(), 0);
    let second = watcher.clone();
    let done = std::thread::spawn(move || {
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| second.refresh())).is_err());
    });
    done.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// ts: portable credential snapshot notifications await the installed listener
#[test]
fn portable_credential_snapshot_notifications_await_the_installed_listener() {
    let snapshot = Arc::new(PortableCredentialSnapshot::new());
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let (entered_tx, gate_rx) = (Mutex::new(entered_tx), Mutex::new(gate_rx));
    let completed = Arc::new(AtomicBool::new(false));
    let listener_completed = completed.clone();
    snapshot.set_listener(move || {
        entered_tx.lock().unwrap().send(()).ok();
        gate_rx.lock().unwrap().recv().map_err(|e| CredentialSnapshotError(e.to_string()))?;
        listener_completed.store(true, Ordering::SeqCst);
        Ok(())
    });

    let syncing = snapshot.clone();
    let sync = std::thread::spawn(move || syncing.sync());
    entered_rx.recv().unwrap();
    assert!(!completed.load(Ordering::SeqCst));
    gate_tx.send(()).unwrap();
    sync.join().unwrap().unwrap();
    assert!(completed.load(Ordering::SeqCst));
}

/// ts: portable mutation sync releases an inner credential queue before reconciliation
#[test]
fn portable_mutation_sync_releases_an_inner_credential_queue_before_reconciliation() {
    // The inner queue is a FIFO lane that is not reentrant, like the provider and MCP credential
    // queues the real listener enters: running the listener inside the mutation would deadlock.
    let inner = Arc::new(aiden_fs::SerialQueue::new());
    let events: Arc<Mutex<Vec<&str>>> = Arc::default();
    let snapshot = Arc::new(PortableCredentialSnapshot::new());
    let (listener_inner, listener_events) = (inner.clone(), events.clone());
    snapshot.set_listener(move || {
        listener_inner.run(|| listener_events.lock().unwrap().push("reconciled"));
        Ok(())
    });

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let (mutating, mutation_inner, mutation_events) = (snapshot.clone(), inner.clone(), events.clone());
    std::thread::spawn(move || {
        let result = mutating.mutate_and_sync(|| {
            Ok::<_, CredentialSnapshotError>(mutation_inner.run(|| {
                mutation_events.lock().unwrap().push("mutated");
                "saved"
            }))
        });
        done_tx.send(result).ok();
    });
    let result = done_rx.recv_timeout(std::time::Duration::from_secs(1)).expect("portable mutation self-deadlocked");

    assert_eq!(result.unwrap(), "saved");
    assert_eq!(*events.lock().unwrap(), ["reconciled", "mutated", "reconciled"]);
}

/// ts: the first portable mutation seeds its baseline before absorbing an external edit
#[test]
fn the_first_portable_mutation_seeds_its_baseline_before_absorbing_an_external_edit() {
    let h = Harness::new(endpoint("https://a.example"));
    let reload = Arc::new(h.reload(false, |_, _| {}));
    let snapshot = PortableCredentialSnapshot::new();
    let listener_reload = reload.clone();
    snapshot.set_listener(move || listener_reload.sync_current().map_err(|e| CredentialSnapshotError(e.to_string())));

    snapshot
        .mutate_and_sync(|| {
            // Model the first Settings write reloading an external endpoint edit before
            // publishing its own field.
            h.set_cache(endpoint("https://b.example"));
            Ok::<_, CredentialSnapshotError>(())
        })
        .unwrap();

    assert_eq!(*h.transitions.lock().unwrap(), [(endpoint("https://a.example"), endpoint("https://b.example"))]);
}
