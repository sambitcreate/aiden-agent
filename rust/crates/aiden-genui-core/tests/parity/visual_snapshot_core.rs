//! port-of: main/services/visual-snapshot-core.test.ts

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_genui_core::aiden_ui::{ChatUiVisualV1, CompileAumOptions, compile_aum};
use aiden_genui_core::snapshot_core::{
    CancelSignal, CapturedImage, CapturedSnapshot, SnapshotAttachment, SnapshotVisual, VisualPreviewJob,
    VisualPreviewOutcome, VisualSnapshotJob, VisualSnapshotQueue, abortable_sleep, snapshot_attachment,
    visual_snapshot_attachment_id, visual_snapshot_images,
};
use aiden_genui_core::visual_snapshots::is_visual_snapshot_attachment_id;
use aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES;
use base64::Engine as _;

const PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn png_bytes() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PNG_B64).expect("png")
}

fn visual_referencing(markup: &str) -> ChatUiVisualV1 {
    let compiled = compile_aum(markup, CompileAumOptions::default());
    ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_owned(),
        id: "ui-1".to_owned(),
        tool_call_id: None,
        title: "Chart".to_owned(),
        catalog_version: 1,
        tree: compiled.tree.expect("compiled tree"),
        data_json: compiled.data_json,
        state: None,
        fallback_text: compiled.fallback_text,
        layout: None,
    }
}

fn image(id: &str) -> SnapshotAttachment {
    SnapshotAttachment {
        id: id.to_owned(),
        name: format!("{id}.png"),
        mime_type: "image/png".to_owned(),
        kind: "image".to_owned(),
        size: png_bytes().len() as u64,
        data: Some(PNG_B64.to_owned()),
    }
}

fn message_images() -> Vec<SnapshotAttachment> {
    vec![
        image("photo-1"),
        image("photo-2"),
        image("photo-4"),
        SnapshotAttachment {
            id: "notes".to_owned(),
            name: "notes.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            kind: "text".to_owned(),
            size: 4,
            data: None,
        },
        SnapshotAttachment { mime_type: "image/svg+xml".to_owned(), ..image("vector") },
        SnapshotAttachment { data: None, ..image("empty") },
        SnapshotAttachment { size: MAX_INLINE_IMAGE_BYTES + 1, ..image("huge") },
        image(&visual_snapshot_attachment_id("chat-1", "m-1", "ui-1")),
    ]
}

fn job(chat_id: &str, visual_ids: &[&str]) -> VisualSnapshotJob {
    VisualSnapshotJob {
        chat_id: chat_id.to_owned(),
        message_id: "m-1".to_owned(),
        visuals: visual_ids
            .iter()
            .map(|id| SnapshotVisual::Html { visual_id: (*id).to_owned(), title: (*id).to_owned(), layout: None })
            .collect(),
    }
}

/// ts: a literal image reference draws only that message image, in message order
#[test]
fn a_literal_image_reference_draws_only_that_message_image_in_message_order() {
    let visual = visual_referencing(
        r#"<Visual><Image attachment="photo-4" alt="A" /><Image attachment="photo-1" alt="B" /><Image attachment="notes" alt="C" /><Image attachment="vector" alt="D" /><Image attachment="empty" alt="E" /><Image attachment="huge" alt="F" /></Visual>"#,
    );
    let ids: Vec<String> = visual_snapshot_images(&visual, Some(&message_images())).into_iter().map(|a| a.id).collect();
    assert_eq!(ids, vec!["photo-1", "photo-4"]);
    assert!(visual_snapshot_images(&visual, None).is_empty());
}

/// ts: a snapshot never includes snapshot pictures, even when the visual names one
#[test]
fn a_snapshot_never_includes_snapshot_pictures_even_when_the_visual_names_one() {
    let snapshot_id = visual_snapshot_attachment_id("chat-1", "m-1", "ui-1");
    let visual = visual_referencing(&format!(r#"<Visual><Image attachment="{snapshot_id}" alt="G" /></Visual>"#));
    assert!(visual_snapshot_images(&visual, Some(&message_images())).is_empty());
}

/// ts: a computed image reference draws every eligible message image, since its id is only known on the desktop
#[test]
fn a_computed_image_reference_draws_every_eligible_message_image_since_its_id_is_only_known_on_the_desktop() {
    let visual = visual_referencing(
        r#"<Visual><Data name="ids">["photo-4"]</Data><Image attachment={"photo-" + 1} alt="A" /><Each in={$ids}><Image attachment={$item} alt="B" /></Each></Visual>"#,
    );
    let ids: Vec<String> = visual_snapshot_images(&visual, Some(&message_images())).into_iter().map(|a| a.id).collect();
    assert_eq!(ids, vec!["photo-1", "photo-2", "photo-4"]);
}

/// ts: attachment ids are reserved and stable per chat, message, and visual
#[test]
fn attachment_ids_are_reserved_and_stable_per_chat_message_and_visual() {
    let id = visual_snapshot_attachment_id("chat", "m-1", "ui-1");
    assert!(is_visual_snapshot_attachment_id(&id));
    assert_eq!(visual_snapshot_attachment_id("chat", "m-1", "ui-1"), id);
    assert_ne!(visual_snapshot_attachment_id("chat", "m-1", "ui-2"), id);
    let bytes = png_bytes();
    let attachment = snapshot_attachment(
        "chat",
        "m-1",
        &CapturedSnapshot {
            visual_id: "ui-1".to_owned(),
            title: "Q3 / revenue".to_owned(),
            bytes: bytes.clone(),
            mime_type: "image/png",
        },
    );
    assert_eq!(attachment.id, id);
    assert_eq!(attachment.name, "Q3 revenue.png");
    assert_eq!(attachment.size, bytes.len() as u64);
    assert_eq!(attachment.kind, "image");
}

/// ts: jobs run one capture at a time, in order, and store only successes
#[test]
fn jobs_run_one_capture_at_a_time_in_order_and_store_only_successes() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let stored = Arc::new(Mutex::new(Vec::new()));
    let active = Arc::new(Mutex::new(0usize));

    let order_c = Arc::clone(&order);
    let active_c = Arc::clone(&active);
    let stored_c = Arc::clone(&stored);
    let queue = VisualSnapshotQueue::new(
        move |visual, _, _| {
            {
                let mut a = active_c.lock().expect("lock");
                *a += 1;
                assert_eq!(*a, 1, "never two captures at once");
            }
            order_c.lock().expect("lock").push(visual.visual_id().to_owned());
            let _ok = abortable_sleep(5, &CancelSignal::new()).is_ok();
            *active_c.lock().expect("lock") -= 1;
            if visual.visual_id() == "bad" {
                None
            } else {
                Some(CapturedImage { bytes: png_bytes(), mime_type: "image/png" })
            }
        },
        move |chat_id, _, snaps| {
            let ids: Vec<String> = snaps.into_iter().map(|s| s.visual_id).collect();
            stored_c.lock().expect("lock").push((chat_id.to_owned(), ids));
        },
        6000,
    );
    queue.enqueue(job("a", &["a1", "bad", "a2"]));
    queue.enqueue(job("b", &["b1"]));
    queue.idle();
    assert_eq!(*order.lock().expect("lock"), vec!["a1", "bad", "a2", "b1"]);
    assert_eq!(
        *stored.lock().expect("lock"),
        vec![("a".to_owned(), vec!["a1".to_owned(), "a2".to_owned()]), ("b".to_owned(), vec!["b1".to_owned()])]
    );
}

/// ts: a capture that never finishes is abandoned after the timeout and the queue moves on
#[test]
fn a_capture_that_never_finishes_is_abandoned_after_the_timeout_and_the_queue_moves_on() {
    let aborted = Arc::new(Mutex::new(Vec::new()));
    let stored = Arc::new(Mutex::new(Vec::new()));
    let aborted_c = Arc::clone(&aborted);
    let stored_c = Arc::clone(&stored);
    let queue = VisualSnapshotQueue::new(
        move |visual, signal, _| {
            if visual.visual_id() == "hang" {
                let _aborted = abortable_sleep(5000, signal).is_err();
                if signal.is_aborted() {
                    aborted_c.lock().expect("lock").push(visual.visual_id().to_owned());
                }
                None
            } else {
                Some(CapturedImage { bytes: png_bytes(), mime_type: "image/png" })
            }
        },
        move |_, _, snaps| {
            for s in snaps {
                stored_c.lock().expect("lock").push(s.visual_id);
            }
        },
        20,
    );
    queue.enqueue(job("a", &["hang", "ok"]));
    queue.idle();
    assert_eq!(*aborted.lock().expect("lock"), vec!["hang"]);
    assert_eq!(*stored.lock().expect("lock"), vec!["ok"]);
}

/// ts: cancelling a chat drops its queued jobs and never stores an in-flight one
#[test]
fn cancelling_a_chat_drops_its_queued_jobs_and_never_stores_an_in_flight_one() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let started = Arc::new((Mutex::new(false), Condvar::new()));
    let stored = Arc::new(Mutex::new(Vec::new()));

    let gate_c = Arc::clone(&gate);
    let started_c = Arc::clone(&started);
    let stored_c = Arc::clone(&stored);
    let queue = VisualSnapshotQueue::new(
        move |visual, _, _| {
            if visual.visual_id() == "a1" {
                if let Ok(mut s) = started_c.0.lock() {
                    *s = true;
                    started_c.1.notify_all();
                }
                let g = gate_c.0.lock().expect("lock");
                drop(gate_c.1.wait_while(g, |open| !*open));
            }
            Some(CapturedImage { bytes: png_bytes(), mime_type: "image/png" })
        },
        move |chat_id, _, _| {
            stored_c.lock().expect("lock").push(chat_id.to_owned());
        },
        6000,
    );
    queue.enqueue(job("a", &["a1"]));
    queue.enqueue(job("a", &["a2"]));
    queue.enqueue(job("b", &["b1"]));
    {
        let s = started.0.lock().expect("lock");
        drop(started.1.wait_while(s, |v| !*v));
    }
    queue.cancel_chat("a");
    {
        let mut g = gate.0.lock().expect("lock");
        *g = true;
        gate.1.notify_all();
    }
    queue.idle();
    assert_eq!(*stored.lock().expect("lock"), vec!["b"]);
}

/// Captures by visual id: `slow` has a browser that starts for longer than a visual may take to draw,
/// `down` one that never starts, and `busy` draws for ever.
fn capture_with_a_browser(visual: &SnapshotVisual, signal: &CancelSignal) -> Option<CapturedImage> {
    signal.browser_starting();
    match visual.visual_id() {
        "slow" => abortable_sleep(1_500, signal).ok()?,
        "down" => abortable_sleep(60_000, signal).ok()?,
        _ => {}
    }
    signal.browser_up();
    if visual.visual_id() == "busy" {
        abortable_sleep(60_000, signal).ok()?;
    }
    Some(CapturedImage { bytes: png_bytes(), mime_type: "image/png" })
}

/// Rust-only: each HTML visual starts a browser of its own; main's is already up.
#[test]
fn a_visual_has_its_whole_time_once_its_browser_is_up_and_the_start_has_a_limit_of_its_own() {
    for (visual, browser_start, stored) in [("slow", 60_000, vec!["slow", "ok"]), ("down", 50, vec!["ok"])] {
        let drawn = Arc::new(Mutex::new(Vec::new()));
        let store = Arc::clone(&drawn);
        let queue = VisualSnapshotQueue::new(
            |visual, signal, _| capture_with_a_browser(visual, signal),
            move |_, _, snapshots| {
                store.lock().expect("lock").extend(snapshots.into_iter().map(|snapshot| snapshot.visual_id));
            },
            1_000,
        )
        .with_browser_start(Duration::from_millis(browser_start));
        queue.enqueue(job("a", &[visual, "ok"]));
        queue.idle();
        assert_eq!(*drawn.lock().expect("lock"), stored);
    }
}

/// ts: a preview that never settles times out, and one that draws nothing fails
/// What the model is told: a browser that did not start is not the visual's fault, and the time named
/// for one that never settles is the time it had to be drawn.
#[test]
fn a_preview_says_which_limit_it_ran_into() {
    let preview = |id: &str, stop: Option<&CancelSignal>| {
        let queue = VisualSnapshotQueue::new_with_preview(
            |_, _, _| None,
            |visual, signal, _| Ok(capture_with_a_browser(visual, signal).map(Into::into)),
            |_, _, _| {},
            1_000,
            1_000,
            60_000,
        )
        .with_browser_start(Duration::from_millis(4_000));
        let visual = job("a", &[id]).visuals.remove(0);
        queue.preview(VisualPreviewJob { chat_id: "a".to_owned(), visual }, stop)
    };
    let message = "The browser that draws it did not start within 4 s.".to_owned();
    assert_eq!(preview("down", None), VisualPreviewOutcome::Failed { message });
    assert_eq!(preview("busy", None), VisualPreviewOutcome::Timeout { timeout_ms: 1_000, queued: false });
    assert!(matches!(preview("slow", None), VisualPreviewOutcome::Captured { .. }));

    // Stop, while the browser starts.
    let stop = CancelSignal::new();
    let stopper = stop.clone();
    std::thread::spawn(move || {
        drop(abortable_sleep(100, &CancelSignal::new()));
        stopper.abort();
    });
    assert_eq!(preview("down", Some(&stop)), VisualPreviewOutcome::Cancelled);
}

/// ts: a disposed queue refuses new work
#[test]
fn a_disposed_queue_refuses_new_work() {
    let captures = Arc::new(Mutex::new(0usize));
    let captures_c = Arc::clone(&captures);
    let queue = VisualSnapshotQueue::new(
        move |_, _, _| {
            *captures_c.lock().expect("lock") += 1;
            Some(CapturedImage { bytes: png_bytes(), mime_type: "image/png" })
        },
        |_, _, _| {},
        6000,
    );
    queue.dispose();
    queue.enqueue(job("a", &["a1"]));
    queue.idle();
    assert_eq!(*captures.lock().expect("lock"), 0);
}

/// ts: finished snapshot waits leave no abort listeners behind
#[test]
fn finished_snapshot_waits_leave_no_abort_listeners_behind() {
    let signal = CancelSignal::new();
    for _ in 0..20 {
        assert!(abortable_sleep(1, &signal).is_ok());
    }
    assert!(!signal.is_aborted());
}

/// ts: a snapshot wait rejects when its capture is cancelled, even after the fact
#[test]
fn a_snapshot_wait_rejects_when_its_capture_is_cancelled_even_after_the_fact() {
    let signal = CancelSignal::new();
    let sig_clone = signal.clone();
    let handle = std::thread::spawn(move || abortable_sleep(60_000, &sig_clone));
    let _ok = abortable_sleep(5, &CancelSignal::new()).is_ok();
    signal.abort();
    let err1 = handle.join().expect("join").expect_err("cancelled");
    assert!(err1.contains("Snapshot cancelled"), "{err1}");
    let err2 = abortable_sleep(60_000, &signal).expect_err("already cancelled");
    assert!(err2.contains("Snapshot cancelled"), "{err2}");
}
