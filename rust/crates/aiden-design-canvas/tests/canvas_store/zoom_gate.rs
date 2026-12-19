//! port-of: main/services/design-canvas/zoom-gate.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::canvas_store::{
    DesignZoomGate, ZoomGateAbortSignal, ZoomGuard, create_design_zoom_gate, shared_design_zoom_gate,
};
use pretty_assertions::assert_eq;
use tokio::task::JoinHandle;

async fn flush() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

struct Tracked {
    handle: JoinHandle<Result<(), String>>,
    guard: Arc<Mutex<Option<ZoomGuard>>>,
}

impl Tracked {
    fn inside(&self) -> bool {
        self.guard.lock().unwrap().is_some()
    }

    fn leave(&self) {
        let g = self.guard.lock().unwrap().take().expect("window was never let in");
        g.leave();
    }

    fn leave_twice(&self) {
        let g = self.guard.lock().unwrap().take().expect("window was never let in");
        g.leave();
        g.leave();
    }
}

fn track(
    gate: &DesignZoomGate,
    zoom: f64,
    order: &Arc<Mutex<Vec<String>>>,
    name: &str,
    signal: Option<ZoomGateAbortSignal>,
) -> Tracked {
    let gate = gate.clone();
    let order = Arc::clone(order);
    let label = name.to_owned();
    let guard_slot: Arc<Mutex<Option<ZoomGuard>>> = Arc::new(Mutex::new(None));
    let slot_clone = Arc::clone(&guard_slot);
    let handle = tokio::spawn(async move {
        let guard = gate.enter(zoom, signal).await.map_err(|e| e.to_string())?;
        order.lock().unwrap().push(label);
        *slot_clone.lock().unwrap() = Some(guard);
        Ok(())
    });
    Tracked { handle, guard: guard_slot }
}

/// ts: windows at one zoom open together, and a window at another zoom waits until they have all closed
#[tokio::test]
async fn windows_at_one_zoom_open_together_and_another_zoom_waits() {
    let gate = create_design_zoom_gate();
    let order = Arc::new(Mutex::new(Vec::new()));
    let inspect_a = track(&gate, 1.0, &order, "inspect A", None);
    let inspect_b = track(&gate, 1.0, &order, "inspect B", None);
    let png = track(&gate, 2.0, &order, "png", None);
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["inspect A", "inspect B"]);
    assert!(!png.inside());

    inspect_a.leave();
    flush().await;
    assert!(!png.inside(), "one 1x window is still open");

    inspect_b.leave();
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["inspect A", "inspect B", "png"]);
    png.leave();
}

/// ts: a window that arrives at the open zoom queues behind one already waiting at another, so neither zoom is held back for ever
#[tokio::test]
async fn window_at_open_zoom_queues_behind_other_zoom_waiter() {
    let gate = create_design_zoom_gate();
    let order = Arc::new(Mutex::new(Vec::new()));
    let first = track(&gate, 1.0, &order, "first 1x", None);
    flush().await;
    let png = track(&gate, 2.0, &order, "png", None);
    flush().await;
    let late = track(&gate, 1.0, &order, "late 1x", None);
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["first 1x"]);

    first.leave();
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["first 1x", "png"]);
    assert!(!late.inside());

    png.leave();
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["first 1x", "png", "late 1x"]);
    late.leave();
}

/// ts: every waiter at the next zoom is let in at once
#[tokio::test]
async fn every_waiter_at_next_zoom_is_let_in_at_once() {
    let gate = create_design_zoom_gate();
    let order = Arc::new(Mutex::new(Vec::new()));
    let inspect = track(&gate, 1.0, &order, "inspect", None);
    flush().await;
    let png_a = track(&gate, 2.0, &order, "png A", None);
    flush().await;
    let inspect_2 = track(&gate, 1.0, &order, "inspect 2", None);
    flush().await;
    let png_b = track(&gate, 2.0, &order, "png B", None);
    flush().await;
    inspect.leave();
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["inspect", "png A", "png B"]);
    png_a.leave();
    png_b.leave();
    flush().await;
    inspect_2.leave();
}

/// ts: a stopped waiter leaves the queue, and anyone behind it at the open zoom goes in
#[tokio::test]
async fn stopped_waiter_leaves_queue_and_behind_at_open_zoom_goes_in() {
    let gate = create_design_zoom_gate();
    let order = Arc::new(Mutex::new(Vec::new()));
    let stop = ZoomGateAbortSignal::new();
    let inspect = track(&gate, 1.0, &order, "inspect", None);
    flush().await;
    let png = track(&gate, 2.0, &order, "png", Some(stop.clone()));
    flush().await;
    let late = track(&gate, 1.0, &order, "late 1x", None);
    flush().await;
    assert!(!late.inside());

    stop.abort();
    let err = png.handle.await.unwrap().unwrap_err();
    assert!(err.contains("stopped"), "expected stopped error, got {err}");
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["inspect", "late 1x"]);
    inspect.leave();
    late.leave();
}

/// ts: a window that leaves twice counts once
#[tokio::test]
async fn window_that_leaves_twice_counts_once() {
    let gate = create_design_zoom_gate();
    let order = Arc::new(Mutex::new(Vec::new()));
    let a = track(&gate, 1.0, &order, "a", None);
    let b = track(&gate, 1.0, &order, "b", None);
    flush().await;
    let png = track(&gate, 2.0, &order, "png", None);
    flush().await;
    a.leave_twice();
    flush().await;
    assert!(!png.inside(), "b is still open");
    b.leave();
    flush().await;
    assert!(png.inside());
    png.leave();
}

/// ts: a request already stopped is refused without waiting
#[tokio::test]
async fn request_already_stopped_is_refused_without_waiting() {
    let gate = create_design_zoom_gate();
    let err = gate.enter(1.0, Some(ZoomGateAbortSignal::aborted())).await.err().unwrap().to_string();
    assert!(err.contains("stopped"), "expected stopped error, got {err}");
    let order = Arc::new(Mutex::new(Vec::new()));
    let png = track(&gate, 2.0, &order, "png", None);
    flush().await;
    assert_eq!(*order.lock().unwrap(), vec!["png"]);
    png.leave();
}

#[tokio::test]
async fn dropped_waiter_does_not_deadlock_leave_or_leak_slots() {
    let gate = create_design_zoom_gate();
    let g1 = gate.enter(1.0, None).await.unwrap();

    // Start entering at zoom 2 and drop that future after 10 ms (S2 repro).
    let timed = tokio::time::timeout(Duration::from_millis(10), gate.enter(2.0, None)).await;
    assert!(timed.is_err(), "zoom 2 waiter must still be waiting while zoom 1 is open");

    // Releasing zoom 1 must return promptly without deadlocking.
    tokio::time::timeout(Duration::from_secs(1), async {
        g1.leave();
    })
    .await
    .expect("leave() deadlocked after waiter drop");

    // Subsequent enter at any zoom must succeed immediately.
    let g2 = tokio::time::timeout(Duration::from_secs(1), gate.enter(2.0, None))
        .await
        .expect("subsequent enter hung")
        .unwrap();
    g2.leave();
}

#[tokio::test]
async fn dropped_waiter_unblocks_open_zoom_waiter_behind_it() {
    let gate = create_design_zoom_gate();
    let g1 = gate.enter(1.0, None).await.unwrap();

    // Queue a zoom-2 waiter and a late zoom-1 waiter behind it.
    let gate_z2 = gate.clone();
    let z2_task = tokio::spawn(async move { gate_z2.enter(2.0, None).await });
    flush().await;

    let order = Arc::new(Mutex::new(Vec::new()));
    let late = track(&gate, 1.0, &order, "late 1x", None);
    flush().await;
    assert!(!late.inside(), "late 1x waits behind zoom 2");

    // Aborting/dropping the zoom-2 task removes it from the queue and admits late 1x immediately.
    z2_task.abort();
    let _ = z2_task.await;
    flush().await;
    assert!(late.inside(), "late 1x must be admitted once dropped zoom 2 waiter leaves the queue");

    late.leave();
    g1.leave();
}

#[tokio::test]
async fn shared_design_zoom_gate_returns_single_process_wide_instance() {
    let a = shared_design_zoom_gate();
    let b = shared_design_zoom_gate();
    assert!(Arc::ptr_eq(&a, &b));
}
