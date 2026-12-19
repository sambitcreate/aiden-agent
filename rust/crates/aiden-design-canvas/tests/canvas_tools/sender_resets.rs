//! port-of: main/handlers/design-canvas-sender-resets.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::canvas_tools::sender_resets::{
    RESET_EVENTS, ResettableSender, SenderEventListener, SenderResets,
};

struct FakeSender {
    id: u64,
    listeners: Mutex<HashMap<&'static str, Vec<(SenderEventListener, bool)>>>,
}

impl FakeSender {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), listeners: Mutex::new(HashMap::new()) }
    }

    fn emit(&self, event: &'static str) -> Result<(), String> {
        let to_run: Vec<SenderEventListener> = {
            let mut guard = self.listeners.lock().unwrap();
            let Some(entries) = guard.get_mut(event) else {
                return Ok(());
            };
            let callbacks: Vec<SenderEventListener> = entries.iter().map(|(cb, _)| Arc::clone(cb)).collect();
            entries.retain(|(_, once)| !*once);
            callbacks
        };
        let mut first_err: Option<String> = None;
        for cb in to_run {
            if let Err(err) = cb()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn listener_count(&self, event: &'static str) -> usize {
        self.listeners.lock().unwrap().get(event).map_or(0, Vec::len)
    }
}

impl ResettableSender for FakeSender {
    fn sender_id(&self) -> u64 {
        self.id
    }

    fn on(&self, event: &'static str, listener: SenderEventListener) {
        self.listeners.lock().unwrap().entry(event).or_default().push((listener, false));
    }

    fn once(&self, event: &'static str, listener: SenderEventListener) {
        self.listeners.lock().unwrap().entry(event).or_default().push((listener, true));
    }
}

/// ts: callbacks under two keys for one sender both run on did-navigate, render-process-gone and destroyed
#[test]
fn callbacks_under_two_keys_both_run_on_all_reset_events() {
    for event in RESET_EVENTS {
        let resets = SenderResets::new();
        let sender = FakeSender::new();
        let ran = Arc::new(Mutex::new(Vec::<String>::new()));
        let r1 = Arc::clone(&ran);
        resets.register(
            &sender,
            "views",
            Arc::new(move || {
                r1.lock().unwrap().push("views".to_owned());
                Ok(())
            }),
        );
        let r2 = Arc::clone(&ran);
        resets.register(
            &sender,
            "stylesWatch",
            Arc::new(move || {
                r2.lock().unwrap().push("stylesWatch".to_owned());
                Ok(())
            }),
        );
        sender.emit(event).unwrap();
        let mut got = ran.lock().unwrap().clone();
        got.sort();
        assert_eq!(got, vec!["stylesWatch", "views"], "{event}");
    }
}

/// ts: a reload runs the callbacks again on the next reload, while destroyed runs them once
#[test]
fn reload_runs_again_while_destroyed_runs_once() {
    let resets = SenderResets::new();
    let sender = FakeSender::new();
    let runs = Arc::new(Mutex::new(0usize));
    let r = Arc::clone(&runs);
    resets.register(
        &sender,
        "views",
        Arc::new(move || {
            *r.lock().unwrap() += 1;
            Ok(())
        }),
    );
    sender.emit("did-navigate").unwrap();
    sender.emit("did-navigate").unwrap();
    assert_eq!(*runs.lock().unwrap(), 2);
    assert_eq!(resets.tracked_senders(), 1);
    sender.emit("destroyed").unwrap();
    assert_eq!(resets.tracked_senders(), 0, "destroyed removes sender entry (C13)");
    sender.emit("destroyed").unwrap();
    assert_eq!(*runs.lock().unwrap(), 3);
}

/// ts: registering one key 100 times runs only the last callback, once, per reset
#[test]
fn registering_same_key_100_times_runs_only_last() {
    let resets = SenderResets::new();
    let sender = FakeSender::new();
    let ran = Arc::new(Mutex::new(Vec::<usize>::new()));
    for index in 0..100 {
        let r = Arc::clone(&ran);
        resets.register(
            &sender,
            "views",
            Arc::new(move || {
                r.lock().unwrap().push(index);
                Ok(())
            }),
        );
    }
    sender.emit("did-navigate").unwrap();
    assert_eq!(*ran.lock().unwrap(), vec![99]);
}

/// ts: listeners are attached once per sender however many keys register
#[test]
fn listeners_attached_once_per_sender() {
    let resets = SenderResets::new();
    let sender = FakeSender::new();
    for index in 0..50 {
        resets.register(&sender, "views", Arc::new(|| Ok(())));
        resets.register(&sender, format!("key-{}", index % 3), Arc::new(|| Ok(())));
    }
    for event in RESET_EVENTS {
        assert_eq!(sender.listener_count(event), 1, "{event}");
    }
}

/// ts: another sender's reset runs only its own callbacks
#[test]
fn another_sender_reset_runs_only_its_own_callbacks() {
    let resets = SenderResets::new();
    let first = FakeSender::new();
    let second = FakeSender::new();
    let ran = Arc::new(Mutex::new(Vec::<String>::new()));
    let r1 = Arc::clone(&ran);
    resets.register(
        &first,
        "views",
        Arc::new(move || {
            r1.lock().unwrap().push("first views".to_owned());
            Ok(())
        }),
    );
    let r2 = Arc::clone(&ran);
    resets.register(
        &second,
        "views",
        Arc::new(move || {
            r2.lock().unwrap().push("second views".to_owned());
            Ok(())
        }),
    );
    let r3 = Arc::clone(&ran);
    resets.register(
        &second,
        "stylesWatch",
        Arc::new(move || {
            r3.lock().unwrap().push("second styles".to_owned());
            Ok(())
        }),
    );
    second.emit("render-process-gone").unwrap();
    assert_eq!(*ran.lock().unwrap(), vec!["second views", "second styles"]);
}

/// ts: a callback that throws still lets the other keys run, and the error is not swallowed
#[test]
fn throwing_callback_still_runs_other_keys_and_propagates_error() {
    let resets = SenderResets::new();
    let sender = FakeSender::new();
    let ran = Arc::new(Mutex::new(Vec::<String>::new()));
    resets.register(&sender, "views", Arc::new(|| Err("unmount failed".to_owned())));
    let r = Arc::clone(&ran);
    resets.register(
        &sender,
        "stylesWatch",
        Arc::new(move || {
            r.lock().unwrap().push("stylesWatch".to_owned());
            Ok(())
        }),
    );
    let err = sender.emit("did-navigate").unwrap_err();
    assert!(err.contains("unmount failed"), "unexpected error: {err}");
    assert_eq!(*ran.lock().unwrap(), vec!["stylesWatch"]);
}
