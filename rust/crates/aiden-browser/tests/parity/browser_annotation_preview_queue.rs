//! port-of: renderer/lib/browser-annotation-preview-queue.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_browser::annotations::{BrowserAnnotationPreviewQueue, PreviewTimer, schedule_browser_annotation_preview};

struct ManualTimer {
    seq: Mutex<u64>,
    scheduled: Mutex<BTreeMap<u64, Box<dyn FnOnce() + Send + 'static>>>,
}

impl ManualTimer {
    fn new() -> Self {
        Self { seq: Mutex::new(0), scheduled: Mutex::new(BTreeMap::new()) }
    }

    fn fire_all(&self) {
        let callbacks: Vec<_> = {
            let mut map = self.scheduled.lock().unwrap();
            std::mem::take(&mut *map).into_values().collect()
        };
        for cb in callbacks {
            cb();
        }
    }
}

impl PreviewTimer for ManualTimer {
    type Token = u64;

    fn schedule(&self, callback: Box<dyn FnOnce() + Send + 'static>) -> u64 {
        let mut seq = self.seq.lock().unwrap();
        *seq += 1;
        let id = *seq;
        self.scheduled.lock().unwrap().insert(id, callback);
        id
    }

    fn cancel(&self, token: u64) {
        self.scheduled.lock().unwrap().remove(&token);
    }
}

/// ts: Cancel waits for an in-flight preview and discards its stale snapshot
#[tokio::test]
async fn cancel_waits_for_an_in_flight_preview_and_discards_its_stale_snapshot() {
    let queue = Arc::new(BrowserAnnotationPreviewQueue::new());
    let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();

    let q1 = Arc::clone(&queue);
    let e1 = Arc::clone(&events);
    let running = tokio::spawn(async move {
        q1.run(|| async move {
            e1.lock().unwrap().push("preview");
            rx.await.unwrap();
            Ok::<_, &'static str>("stale image")
        })
        .await
    });
    tokio::task::yield_now().await;

    let q2 = Arc::clone(&queue);
    let e2 = Arc::clone(&events);
    let skipped = tokio::spawn(async move {
        q2.run(|| async move {
            e2.lock().unwrap().push("queued preview");
            Ok::<_, &'static str>("unused")
        })
        .await
    });
    tokio::task::yield_now().await;

    let q3 = Arc::clone(&queue);
    let e3 = Arc::clone(&events);
    let reset = tokio::spawn(async move {
        q3.reset(|| async move {
            e3.lock().unwrap().push("restore");
        })
        .await;
    });
    tokio::task::yield_now().await;

    tx.send(()).unwrap();
    assert_eq!(running.await.unwrap().unwrap(), None);
    assert_eq!(skipped.await.unwrap().unwrap(), None);
    reset.await.unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["preview", "restore"]);
}

/// ts: failed previews still restore and the next annotation starts after restoration
#[tokio::test]
async fn failed_previews_still_restore_and_the_next_annotation_starts_after_restoration() {
    let queue = BrowserAnnotationPreviewQueue::new();
    let failure = queue.run(|| async { Err::<&'static str, _>("page changed") }).await;
    assert_eq!(failure, Err("page changed"));

    let restored = Arc::new(Mutex::new(false));
    let r1 = Arc::clone(&restored);
    queue
        .reset(|| async move {
            *r1.lock().unwrap() = true;
        })
        .await;

    let r2 = Arc::clone(&restored);
    let next = queue
        .run(|| async move {
            assert!(*r2.lock().unwrap());
            Ok::<_, &'static str>("fresh snapshot")
        })
        .await
        .unwrap();
    assert_eq!(next, Some("fresh snapshot"));
}

/// ts: reverting before debounce fires still settles pending with the complete baseline state
#[test]
fn reverting_before_debounce_fires_still_settles_pending_with_the_complete_baseline_state() {
    let timer = ManualTimer::new();
    let applied = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let pending = Arc::new(Mutex::new(true));

    let a1 = Arc::clone(&applied);
    let cancel = schedule_browser_annotation_preview(
        &timer,
        move || {
            a1.lock().unwrap().push("temporary");
            Ok::<_, ()>("temporary")
        },
        |_| panic!("canceled debounce settled"),
    );
    cancel();

    let a2 = Arc::clone(&applied);
    let p2 = Arc::clone(&pending);
    let _keep = schedule_browser_annotation_preview(
        &timer,
        move || {
            a2.lock().unwrap().push("baseline");
            Ok::<_, ()>("baseline")
        },
        move |_| {
            *p2.lock().unwrap() = false;
        },
    );
    timer.fire_all();
    assert_eq!(*applied.lock().unwrap(), vec!["baseline"]);
    assert!(!*pending.lock().unwrap());
}

/// ts: reverting an in-flight preview restores CSS even when the requested baseline was completed before
#[tokio::test]
async fn reverting_an_in_flight_preview_restores_css_even_when_the_requested_baseline_was_completed_before() {
    let queue = Arc::new(BrowserAnnotationPreviewQueue::new());
    let css = Arc::new(Mutex::new("baseline"));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();

    let q1 = Arc::clone(&queue);
    let c1 = Arc::clone(&css);
    let pending = tokio::spawn(async move {
        q1.run(|| async move {
            *c1.lock().unwrap() = "temporary";
            rx.await.unwrap();
            Ok::<_, &'static str>("temporary")
        })
        .await
    });
    tokio::task::yield_now().await;

    let q2 = Arc::clone(&queue);
    let c2 = Arc::clone(&css);
    let baseline = tokio::spawn(async move {
        q2.run(|| async move {
            *c2.lock().unwrap() = "baseline";
            Ok::<_, &'static str>("baseline")
        })
        .await
    });
    tokio::task::yield_now().await;

    tx.send(()).unwrap();
    assert!(pending.await.unwrap().is_ok());
    assert_eq!(baseline.await.unwrap().unwrap(), Some("baseline"));
    assert_eq!(*css.lock().unwrap(), "baseline");
}
