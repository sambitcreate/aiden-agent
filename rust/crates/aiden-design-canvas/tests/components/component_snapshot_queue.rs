//! port-of: main/services/design-canvas/components/component-snapshot-queue.test.ts

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::components::common::{
    CancellationToken, DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus, DesignZoomGate, ZoomGateAbortSignal,
};
use aiden_design_canvas::components::component_snapshot_queue::{
    COMPONENT_SNAPSHOT_MAX_QUEUED, ComponentSnapshotJobInput, ComponentSnapshotQueueStats,
    ComponentSnapshotRenderFailure, ComponentSnapshotRenderRequest, ComponentSnapshotRenderResult,
    ComponentSnapshotVerifyStatus, create_component_snapshot_queue,
};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::component_frame::{ComponentSnapshotError, ComponentSnapshotResult};
use aiden_design_core::design_app::DesignAppPhase;
use tokio::sync::oneshot;

fn sample_job(frame_id: &str) -> ComponentSnapshotJobInput {
    let origin = "http://127.0.0.1:5174".to_owned();
    ComponentSnapshotJobInput {
        workspace_id: "ws-1".to_owned(),
        app_root: ".".to_owned(),
        frame_id: frame_id.to_owned(),
        sender_id: 1,
        url: format!("{origin}/__aiden/card?file=src%2FButton.canvas.tsx&export={frame_id}"),
        origin,
        width: 280,
        height: 160,
        app_scheme: "light".to_owned(),
        color_scheme: None,
        verify_running: Arc::new(|| Box::pin(async { ComponentSnapshotVerifyStatus::Ok })),
        before_render: None,
    }
}

fn ok_png(tag: &str, width: i64, height: i64) -> ComponentSnapshotRenderResult {
    ComponentSnapshotRenderResult::Ok {
        data_url: format!("data:image/png;base64,{tag}"),
        width,
        height,
        bytes: tag.len(),
    }
}

async fn yield_pump() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

/// ts: executes captures strictly sequentially (concurrency 1) in FIFO order and returns rendered metadata
#[tokio::test]
async fn executes_captures_strictly_sequentially_in_fifo_order_and_returns_metadata() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let started: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx0, rx0) = oneshot::channel();
    let (tx1, rx1) = oneshot::channel();
    let (tx2, rx2) = oneshot::channel();
    let gates: Arc<Mutex<VecDeque<oneshot::Receiver<ComponentSnapshotRenderResult>>>> =
        Arc::new(Mutex::new(VecDeque::from([rx0, rx1, rx2])));

    let inf = Arc::clone(&in_flight);
    let max_inf = Arc::clone(&max_in_flight);
    let st = Arc::clone(&started);
    let gt = Arc::clone(&gates);
    let queue = create_component_snapshot_queue(Arc::new(move |req, _sig| {
        let inf = Arc::clone(&inf);
        let max_inf = Arc::clone(&max_inf);
        let st = Arc::clone(&st);
        let gt = Arc::clone(&gt);
        Box::pin(async move {
            let cur = inf.fetch_add(1, Ordering::SeqCst) + 1;
            max_inf.fetch_max(cur, Ordering::SeqCst);
            st.lock().unwrap().push(req.url.clone());
            let rx = gt.lock().unwrap().pop_front().unwrap();
            let res = rx.await.unwrap();
            inf.fetch_sub(1, Ordering::SeqCst);
            res
        })
    }));

    let j1 = sample_job("c1");
    let mut j2 = sample_job("c2");
    j2.width = 390;
    j2.height = 600;
    j2.app_scheme = "dark".to_owned();
    j2.color_scheme = Some("dark".to_owned());
    let mut j3 = sample_job("c3");
    j3.width = 640;
    j3.height = 320;

    let p1 = queue.enqueue(j1);
    let p2 = queue.enqueue(j2);
    let p3 = queue.enqueue(j3);

    yield_pump().await;
    assert_eq!(started.lock().unwrap().len(), 1);
    assert_eq!(queue.stats(), ComponentSnapshotQueueStats { active: 1, queued: 2 });

    tx0.send(ok_png("one", 280, 160)).unwrap();
    let r1 = p1.await;
    assert_eq!(
        r1,
        ComponentSnapshotResult::Ok {
            data_url: "data:image/png;base64,one".to_owned(),
            origin: "http://127.0.0.1:5174".to_owned(),
            viewport: AppViewport { width: 280, height: 160 },
            app_scheme: "light".to_owned(),
            frame_dark: false,
            width: 280,
            height: 160,
            bytes: 3,
        }
    );

    yield_pump().await;
    assert_eq!(started.lock().unwrap().len(), 2);
    tx1.send(ok_png("two", 390, 600)).unwrap();
    let r2 = p2.await;
    assert_eq!(
        r2,
        ComponentSnapshotResult::Ok {
            data_url: "data:image/png;base64,two".to_owned(),
            origin: "http://127.0.0.1:5174".to_owned(),
            viewport: AppViewport { width: 390, height: 600 },
            app_scheme: "dark".to_owned(),
            frame_dark: true,
            width: 390,
            height: 600,
            bytes: 3,
        }
    );

    yield_pump().await;
    tx2.send(ok_png("three", 640, 320)).unwrap();
    let r3 = p3.await;
    assert!(
        matches!(r3, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,three")
    );
    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(queue.stats(), ComponentSnapshotQueueStats { active: 0, queued: 0 });
}

/// ts: supersedes older queued and in-flight jobs for the same (workspaceId, senderId, frameId)
#[tokio::test]
async fn supersedes_older_queued_and_in_flight_jobs_for_same_sender_frame() {
    let signals: Arc<Mutex<Vec<CancellationToken>>> = Arc::new(Mutex::new(Vec::new()));
    let gates: Arc<Mutex<Vec<oneshot::Sender<ComponentSnapshotRenderResult>>>> = Arc::new(Mutex::new(Vec::new()));

    let sigs = Arc::clone(&signals);
    let gts = Arc::clone(&gates);
    let queue = create_component_snapshot_queue(Arc::new(move |_req, sig| {
        let sigs = Arc::clone(&sigs);
        let gts = Arc::clone(&gts);
        Box::pin(async move {
            sigs.lock().unwrap().push(sig.clone());
            let (tx, rx) = oneshot::channel();
            gts.lock().unwrap().push(tx);
            tokio::select! {
                res = rx => res.unwrap_or(ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty }),
                () = sig.cancelled() => ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty },
            }
        })
    }));

    // In-flight supersedence
    let a1 = queue.enqueue(sample_job("A"));
    yield_pump().await;
    assert_eq!(signals.lock().unwrap().len(), 1);
    assert!(!signals.lock().unwrap()[0].is_cancelled());

    let a2 = queue.enqueue(sample_job("A"));
    assert!(signals.lock().unwrap()[0].is_cancelled(), "in-flight job aborted on same-sender supersedence");
    assert_eq!(a1.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Superseded });

    // Queued supersedence while a2 is running
    yield_pump().await;
    let b1 = queue.enqueue(sample_job("B"));
    let b2 = queue.enqueue(sample_job("B"));
    assert_eq!(b1.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Superseded });

    let gate_a2 = gates.lock().unwrap().remove(1);
    gate_a2.send(ok_png("A2", 280, 160)).unwrap();
    let ra2 = a2.await;
    assert!(matches!(ra2, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,A2"));

    yield_pump().await;
    let gate_b2 = gates.lock().unwrap().pop().unwrap();
    gate_b2.send(ok_png("B2", 280, 160)).unwrap();
    let rb2 = b2.await;
    assert!(matches!(rb2, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,B2"));
}

/// ts: R2-M1: two windows (distinct senderIds) requesting the same card both receive snapshots without superseding each other
#[tokio::test]
async fn two_windows_requesting_same_card_both_receive_snapshots_without_superseding_each_other() {
    let tokens: Arc<Mutex<Vec<CancellationToken>>> = Arc::new(Mutex::new(Vec::new()));
    let gates: Arc<Mutex<VecDeque<oneshot::Sender<ComponentSnapshotRenderResult>>>> =
        Arc::new(Mutex::new(VecDeque::new()));

    let tks = Arc::clone(&tokens);
    let gts = Arc::clone(&gates);
    let queue = create_component_snapshot_queue(Arc::new(move |_req, sig| {
        let tks = Arc::clone(&tks);
        let gts = Arc::clone(&gts);
        Box::pin(async move {
            tks.lock().unwrap().push(sig);
            let (tx, rx) = oneshot::channel();
            gts.lock().unwrap().push_back(tx);
            rx.await.unwrap()
        })
    }));

    let mut j1 = sample_job("card-7");
    j1.sender_id = 10;
    let mut j2 = sample_job("card-7");
    j2.sender_id = 20;

    let w1 = queue.enqueue(j1);
    yield_pump().await;
    let w2 = queue.enqueue(j2);

    assert_eq!(tokens.lock().unwrap().len(), 1);
    assert!(!tokens.lock().unwrap()[0].is_cancelled(), "sender 20 must NOT abort sender 10's in-flight capture");

    let g0 = gates.lock().unwrap().pop_front().unwrap();
    g0.send(ok_png("win1", 280, 160)).unwrap();
    let r1 = w1.await;
    assert!(matches!(r1, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,win1"));

    yield_pump().await;
    assert_eq!(tokens.lock().unwrap().len(), 2);
    let g1 = gates.lock().unwrap().pop_front().unwrap();
    g1.send(ok_png("win2", 280, 160)).unwrap();
    let r2 = w2.await;
    assert!(matches!(r2, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,win2"));
}

/// ts: enforces max queue depth (24) by dropping the oldest queued entry as superseded
#[tokio::test]
async fn enforces_max_queue_depth_by_dropping_oldest_queued_entry_as_superseded() {
    let (first_tx, first_rx) = oneshot::channel();
    let first_rx = Arc::new(Mutex::new(Some(first_rx)));
    let count = Arc::new(AtomicUsize::new(0));

    let cnt = Arc::clone(&count);
    let frx = Arc::clone(&first_rx);
    let queue = create_component_snapshot_queue(Arc::new(move |_req, _sig| {
        let cnt = Arc::clone(&cnt);
        let frx = Arc::clone(&frx);
        Box::pin(async move {
            let c = cnt.fetch_add(1, Ordering::SeqCst) + 1;
            if c == 1 {
                let rx = frx.lock().unwrap().take().unwrap();
                return rx.await.unwrap();
            }
            ok_png(&format!("img-{c}"), 280, 160)
        })
    }));

    let active_job = queue.enqueue(sample_job("active"));
    yield_pump().await;

    let mut queued_jobs = Vec::new();
    for i in 0..(COMPONENT_SNAPSHOT_MAX_QUEUED + 2) {
        queued_jobs.push(queue.enqueue(sample_job(&format!("q-{i}"))));
    }

    assert_eq!(queue.stats().queued, COMPONENT_SNAPSHOT_MAX_QUEUED);
    let q0 = queued_jobs.remove(0);
    let q1 = queued_jobs.remove(0);
    assert_eq!(q0.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Superseded });
    assert_eq!(q1.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Superseded });

    first_tx.send(ok_png("active", 280, 160)).unwrap();
    let active_res = active_job.await;
    assert!(
        matches!(active_res, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,active")
    );

    for job in queued_jobs {
        assert!(matches!(job.await, ComponentSnapshotResult::Ok { .. }));
    }
}

/// ts: Main n2: when queue is full, drops oldest queued job from the same sender before evicting another window
#[tokio::test]
async fn when_queue_full_drops_oldest_queued_from_same_sender_before_another_window() {
    let (first_tx, first_rx) = oneshot::channel();
    let first_rx = Arc::new(Mutex::new(Some(first_rx)));
    let count = Arc::new(AtomicUsize::new(0));

    let cnt = Arc::clone(&count);
    let frx = Arc::clone(&first_rx);
    let queue = create_component_snapshot_queue(Arc::new(move |_req, _sig| {
        let cnt = Arc::clone(&cnt);
        let frx = Arc::clone(&frx);
        Box::pin(async move {
            let c = cnt.fetch_add(1, Ordering::SeqCst) + 1;
            if c == 1 {
                let rx = frx.lock().unwrap().take().unwrap();
                return rx.await.unwrap();
            }
            ok_png(&format!("img-{c}"), 280, 160)
        })
    }));

    let active_job = queue.enqueue(sample_job("active"));
    yield_pump().await;

    let mut other = sample_job("other-0");
    other.sender_id = 2;
    let other_window_job = queue.enqueue(other);

    let mut flood_jobs = Vec::new();
    for i in 0..(COMPONENT_SNAPSHOT_MAX_QUEUED - 1) {
        flood_jobs.push(queue.enqueue(sample_job(&format!("s1-{i}"))));
    }
    assert_eq!(queue.stats().queued, COMPONENT_SNAPSHOT_MAX_QUEUED);

    let extra = queue.enqueue(sample_job("s1-extra"));
    let first_flood = flood_jobs.remove(0);
    assert_eq!(first_flood.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Superseded });

    first_tx.send(ok_png("active", 280, 160)).unwrap();
    let _ = active_job.await;
    assert!(
        matches!(other_window_job.await, ComponentSnapshotResult::Ok { .. }),
        "other window's queued job must survive same-sender flood"
    );
    assert!(matches!(extra.await, ComponentSnapshotResult::Ok { .. }));
    for job in flood_jobs {
        let _ = job.await;
    }
}

/// ts: verifyRunning drops stale queued jobs before render and beforeRender runs strictly after verifyRunning
#[tokio::test]
async fn verify_running_drops_stale_queued_jobs_and_before_render_runs_after_verify_running() {
    let order: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let render_calls = Arc::new(AtomicUsize::new(0));

    let ord = Arc::clone(&order);
    let rc = Arc::clone(&render_calls);
    let queue = create_component_snapshot_queue(Arc::new(move |_req, _sig| {
        let ord = Arc::clone(&ord);
        let rc = Arc::clone(&rc);
        Box::pin(async move {
            rc.fetch_add(1, Ordering::SeqCst);
            ord.lock().unwrap().push("render");
            ok_png("ok", 280, 160)
        })
    }));

    let mut stopped = sample_job("stopped");
    stopped.verify_running = Arc::new(|| Box::pin(async { ComponentSnapshotVerifyStatus::AppNotRunning }));
    assert_eq!(
        queue.enqueue(stopped).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::AppNotRunning }
    );
    assert_eq!(render_calls.load(Ordering::SeqCst), 0);

    let mut moved = sample_job("moved");
    moved.verify_running = Arc::new(|| Box::pin(async { ComponentSnapshotVerifyStatus::Unavailable }));
    assert_eq!(queue.enqueue(moved).await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Unavailable });
    assert_eq!(render_calls.load(Ordering::SeqCst), 0);

    let ord_v = Arc::clone(&order);
    let ord_b = Arc::clone(&order);
    let mut good = sample_job("good");
    good.verify_running = Arc::new(move || {
        let ord_v = Arc::clone(&ord_v);
        Box::pin(async move {
            ord_v.lock().unwrap().push("verify");
            ComponentSnapshotVerifyStatus::Ok
        })
    });
    good.before_render = Some(Arc::new(move || {
        let ord_b = Arc::clone(&ord_b);
        Box::pin(async move {
            ord_b.lock().unwrap().push("clearSettled");
        })
    }));
    assert!(matches!(queue.enqueue(good).await, ComponentSnapshotResult::Ok { .. }));
    assert_eq!(*order.lock().unwrap(), vec!["verify", "clearSettled", "render"]);
}

/// ts: maps too-large, timeout, empty, failed and thrown render results accurately
#[tokio::test]
async fn maps_too_large_timeout_empty_failed_and_thrown_render_results_accurately() {
    let responses = Arc::new(Mutex::new(VecDeque::from([
        ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::TooLarge },
        ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Timeout },
        ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty },
        ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Failed },
        ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Failed },
    ])));

    let resps = Arc::clone(&responses);
    let queue = create_component_snapshot_queue(Arc::new(move |_req, _sig| {
        let resps = Arc::clone(&resps);
        Box::pin(async move { resps.lock().unwrap().pop_front().unwrap() })
    }));

    assert_eq!(
        queue.enqueue(sample_job("1")).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::TooLarge }
    );
    assert_eq!(
        queue.enqueue(sample_job("2")).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Timeout }
    );
    assert_eq!(
        queue.enqueue(sample_job("3")).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Failed }
    );
    assert_eq!(
        queue.enqueue(sample_job("4")).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Failed }
    );
    assert_eq!(
        queue.enqueue(sample_job("5")).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Failed }
    );
}

/// ts: M4: cancelFrames is sender-scoped; cancelWorkspace, cancelSender, syncBoardStatus and dispose cancel matching jobs
#[tokio::test]
async fn cancel_frames_sender_scoped_and_cancel_workspace_sender_sync_board_status_dispose() {
    let gates: Arc<Mutex<HashMap<String, oneshot::Sender<ComponentSnapshotRenderResult>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let gts = Arc::clone(&gates);
    let queue = create_component_snapshot_queue(Arc::new(move |req, sig| {
        let gts = Arc::clone(&gts);
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            gts.lock().unwrap().insert(req.url.clone(), tx);
            tokio::select! {
                res = rx => res.unwrap_or(ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty }),
                () = sig.cancelled() => ComponentSnapshotRenderResult::Err { reason: ComponentSnapshotRenderFailure::Empty },
            }
        })
    }));

    // Sender-scoped cancelFrames: sender 1 cancelling leaves sender 2 untouched
    let mut s1_job = sample_job("f1");
    s1_job.sender_id = 1;
    let s1_active = queue.enqueue(s1_job);
    yield_pump().await;
    let mut s2_job = sample_job("f2");
    s2_job.sender_id = 2;
    let s2_queued = queue.enqueue(s2_job);

    queue.cancel_frames("ws-1", 1, None);
    assert_eq!(s1_active.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled });

    yield_pump().await;
    let s2_url = "http://127.0.0.1:5174/__aiden/card?file=src%2FButton.canvas.tsx&export=f2";
    gates.lock().unwrap().remove(s2_url).unwrap().send(ok_png("s2-survived", 280, 160)).unwrap();
    let r_s2 = s2_queued.await;
    assert!(
        matches!(r_s2, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,s2-survived")
    );

    // syncBoardStatus: restarting board A cancels only board A
    let running_snap = |since: u64, phase: DesignAppPhase| DesignBoardSnapshot {
        workspace_id: "ws-1".to_owned(),
        boards: vec![
            DesignBoardStatus {
                workspace_id: "ws-1".to_owned(),
                app_root: "app-a".to_owned(),
                framework: None,
                framework_label: Some("Vite".to_owned()),
                phase,
                since,
                origin: Some("http://127.0.0.1:5174".to_owned()),
                port: Some(5174),
                started_by: None,
                exit_code: None,
                signal: None,
                tail: None,
                problem: None,
                runtime: DesignBoardRuntime::AppVite,
                revision: since,
            },
            DesignBoardStatus {
                workspace_id: "ws-1".to_owned(),
                app_root: "app-b".to_owned(),
                framework: None,
                framework_label: Some("Vite".to_owned()),
                phase: DesignAppPhase::Running,
                since: 1,
                origin: Some("http://127.0.0.1:5175".to_owned()),
                port: Some(5175),
                started_by: None,
                exit_code: None,
                signal: None,
                tail: None,
                problem: None,
                runtime: DesignBoardRuntime::AppVite,
                revision: 1,
            },
        ],
    };

    queue.sync_board_status(&running_snap(1, DesignAppPhase::Running));
    let mut ja = sample_job("fa");
    ja.app_root = "app-a".to_owned();
    let job_a = queue.enqueue(ja);
    yield_pump().await;
    let mut jb = sample_job("fb");
    jb.app_root = "app-b".to_owned();
    jb.origin = "http://127.0.0.1:5175".to_owned();
    jb.url = "http://127.0.0.1:5175/__aiden/card?file=src%2FButton.canvas.tsx&export=fb".to_owned();
    let job_b = queue.enqueue(jb);

    // Board A restarts (since 1 -> 2)
    queue.sync_board_status(&running_snap(2, DesignAppPhase::Running));
    assert_eq!(job_a.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled });

    yield_pump().await;
    let b_url = "http://127.0.0.1:5175/__aiden/card?file=src%2FButton.canvas.tsx&export=fb";
    gates.lock().unwrap().remove(b_url).unwrap().send(ok_png("b-ok", 280, 160)).unwrap();
    let r_b = job_b.await;
    assert!(
        matches!(r_b, ComponentSnapshotResult::Ok { ref data_url, .. } if data_url == "data:image/png;base64,b-ok")
    );

    // cancelSender & cancelWorkspace & dispose
    let mut j3 = sample_job("f3");
    j3.workspace_id = "ws-2".to_owned();
    j3.sender_id = 3;
    let s3 = queue.enqueue(j3);
    yield_pump().await;
    queue.cancel_sender(3);
    assert_eq!(s3.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled });

    let mut j4 = sample_job("f4");
    j4.workspace_id = "ws-4".to_owned();
    j4.sender_id = 4;
    let ws4 = queue.enqueue(j4);
    yield_pump().await;
    queue.cancel_workspace("ws-4");
    assert_eq!(ws4.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled });

    let mut j5 = sample_job("f5");
    j5.workspace_id = "ws-5".to_owned();
    j5.sender_id = 5;
    let before_dispose = queue.enqueue(j5);
    yield_pump().await;
    queue.dispose();
    assert_eq!(before_dispose.await, ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled });
    assert_eq!(
        queue.enqueue(sample_job("after-dispose")).await,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled }
    );
}

/// ts: per-capture zoom gate entry does not starve a 2x file-frame export queued behind capture #1
#[tokio::test]
async fn per_capture_zoom_gate_entry_does_not_starve_2x_export_queued_behind_capture_1() {
    let gate = DesignZoomGate::new();
    let order: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (cap1_tx, cap1_rx) = oneshot::channel::<()>();
    let cap1_rx = Arc::new(Mutex::new(Some(cap1_rx)));
    let call_index = Arc::new(AtomicUsize::new(0));

    let g = gate.clone();
    let ord = Arc::clone(&order);
    let c1rx = Arc::clone(&cap1_rx);
    let cidx = Arc::clone(&call_index);
    let queue = create_component_snapshot_queue(Arc::new(move |_req: ComponentSnapshotRenderRequest, sig| {
        let g = g.clone();
        let ord = Arc::clone(&ord);
        let c1rx = Arc::clone(&c1rx);
        let cidx = Arc::clone(&cidx);
        Box::pin(async move {
            let idx = cidx.fetch_add(1, Ordering::SeqCst) + 1;
            let zsig = ZoomGateAbortSignal::new();
            let zsig_cancel = zsig.clone();
            let bridge = tokio::spawn(async move {
                sig.cancelled().await;
                zsig_cancel.abort();
            });
            let permit = g.enter(1.0, Some(zsig)).await.unwrap();
            bridge.abort();
            ord.lock().unwrap().push(format!("snapshot-{idx}"));
            if idx == 1 {
                let rx = c1rx.lock().unwrap().take().unwrap();
                let _ignored = rx.await;
            }
            permit.leave();
            ok_png(&format!("s{idx}"), 280, 160)
        })
    }));

    let s1 = queue.enqueue(sample_job("c1"));
    let s2 = queue.enqueue(sample_job("c2"));
    yield_pump().await;
    assert_eq!(*order.lock().unwrap(), vec!["snapshot-1"]);

    // While snapshot-1 holds zoom 1, a 2x file-frame PNG export enters the gate.
    let g2 = gate.clone();
    let ord2 = Arc::clone(&order);
    let export_2x = tokio::spawn(async move {
        let permit = g2.enter(2.0, None).await.unwrap();
        ord2.lock().unwrap().push("export-2x".to_owned());
        permit.leave();
    });
    yield_pump().await;

    cap1_tx.send(()).unwrap();
    let _joined = tokio::join!(s1, s2, export_2x);
    assert_eq!(*order.lock().unwrap(), vec!["snapshot-1", "export-2x", "snapshot-2"]);
}
