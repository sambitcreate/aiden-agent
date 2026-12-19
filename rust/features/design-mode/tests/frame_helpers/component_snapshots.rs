//! port-of: renderer/design/component-snapshots.test.tsx

use std::collections::{HashMap, HashSet};

use aiden_design_canvas::components::common::{DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::component_frame::{ComponentSnapshotError, ComponentSnapshotResult};
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::frame_helpers::component_snapshots::{
    BoardSaveGenerationStore, BoardSaveState, COMPONENT_SNAPSHOT_DEBOUNCE_MS, COMPONENT_SNAPSHOT_MAX_BATCH,
    COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS, COMPONENT_SNAPSHOT_SAVE_RECHECK_MS, COMPONENT_SNAPSHOT_SAVE_SETTLE_MS,
    COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS, CanvasViewSize, CanvasViewportTransform, ComponentSnapshotCancelCall,
    ComponentSnapshotProps, ComponentSnapshotScheduler, SelectOffLiveTargetsInput, board_run_key_for,
    select_off_live_component_targets,
};
use aiden_feature_design_mode::frame_helpers::frame_snapshots::{
    ComponentSnapshotKeyInput, FrameSnapshotCache, FrameSnapshotKey, FrameSnapshotSource, SnapshotScheme,
    component_snapshot_key,
};

fn card(id: &str, x: f64, y: f64, w: f64, h: f64, vw: i64, vh: i64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Component, id, "page-1");
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f.app_root = Some(".".to_owned());
    f.component_file = Some("src/Button.canvas.tsx".to_owned());
    f.export_name = Some(id.to_owned());
    f.viewport = Some(AppViewport { width: vw, height: vh });
    f.scale = Some(1.0);
    f.created_by = DesignAuthor::Person;
    f
}

fn default_card(id: &str) -> DesignFrame {
    card(id, 0.0, 0.0, 260.0, 176.0, 260, 140)
}

fn running_board() -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: "ws-1".to_owned(),
        app_root: ".".to_owned(),
        framework: None,
        framework_label: Some("Vite".to_owned()),
        phase: DesignAppPhase::Running,
        since: 10,
        origin: Some("http://127.0.0.1:5174".to_owned()),
        port: Some(5174),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::AppVite,
        revision: 1,
    }
}

fn board_snap() -> DesignBoardSnapshot {
    DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![running_board()] }
}

fn base_props(frames: Vec<DesignFrame>, live: HashSet<String>) -> ComponentSnapshotProps {
    ComponentSnapshotProps {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        frames,
        viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 1.0 },
        view: CanvasViewSize { w: 1200.0, h: 800.0 },
        live,
        board_snapshot: Some(board_snap()),
        app_scheme: SnapshotScheme::Light,
        enabled: true,
        hidden: false,
    }
}

fn ok_snapshot(data_url: &str, vw: i64, vh: i64, scheme: &str) -> ComponentSnapshotResult {
    ComponentSnapshotResult::Ok {
        data_url: data_url.to_owned(),
        origin: "http://127.0.0.1:5174".to_owned(),
        viewport: AppViewport { width: vw, height: vh },
        app_scheme: scheme.to_owned(),
        frame_dark: false,
        width: vw,
        height: vh,
        bytes: data_url.len(),
    }
}

/// ts: selectOffLiveComponentTargets respects zoom floor, area sort, M1 screen upgrade, m9 non-touching peek, and batch cap
#[test]
fn select_off_live_component_targets_respects_zoom_area_m1_m9_and_batch_cap() {
    let mut cache = FrameSnapshotCache::new(2, 24 * 1024 * 1024);
    let run_key = board_run_key_for(Some(&running_board())).expect("run key");
    let key_for = |w: i64, h: i64| {
        component_snapshot_key(&ComponentSnapshotKeyInput {
            board_run_key: &run_key,
            save_gen: 0,
            viewport: AppViewport { width: w, height: h },
            app_scheme: SnapshotScheme::Light,
            dark: false,
        })
    };

    cache.set("screen-card", key_for(260, 140).into(), "data:screen", None, FrameSnapshotSource::Screen);
    cache.set("done-card", key_for(260, 140).into(), "data:offscreen", None, FrameSnapshotSource::Offscreen);

    let mut hidden_card = card("hidden-card", 0.0, 0.0, 400.0, 300.0, 400, 264);
    hidden_card.hidden = Some(true);
    let frames = vec![
        card("live-card", 0.0, 0.0, 400.0, 300.0, 400, 264),
        hidden_card,
        card("offscreen-card", 5000.0, 0.0, 300.0, 200.0, 300, 164),
        card("small-card", 10.0, 10.0, 200.0, 120.0, 200, 84),
        card("large-card", 250.0, 10.0, 480.0, 240.0, 480, 204),
        card("screen-card", 10.0, 300.0, 260.0, 176.0, 260, 140),
        card("done-card", 300.0, 300.0, 260.0, 176.0, 260, 140),
        card("skipped-card", 600.0, 300.0, 260.0, 176.0, 260, 140),
    ];

    let live = HashSet::from(["live-card".to_owned()]);
    let skipped = HashMap::from([("skipped-card".to_owned(), key_for(260, 140))]);
    let snap = board_snap();
    let zero_save = |_: &str| BoardSaveState::default();

    // Zoom < 0.25 -> empty.
    assert!(
        select_off_live_component_targets(&SelectOffLiveTargetsInput {
            frames: &frames,
            viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 0.24 },
            view: CanvasViewSize { w: 1200.0, h: 800.0 },
            live: &live,
            board_snapshot: Some(&snap),
            save_state_of: &zero_save,
            app_scheme: SnapshotScheme::Light,
            cache: &cache,
            skipped: &skipped,
            captured_keys: None,
            forced: None,
            enabled: true,
            hidden: false,
        })
        .is_empty()
    );

    // Hidden or disabled -> empty.
    assert!(
        select_off_live_component_targets(&SelectOffLiveTargetsInput {
            frames: &frames,
            viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 1.0 },
            view: CanvasViewSize { w: 1200.0, h: 800.0 },
            live: &live,
            board_snapshot: Some(&snap),
            save_state_of: &zero_save,
            app_scheme: SnapshotScheme::Light,
            cache: &cache,
            skipped: &skipped,
            captured_keys: None,
            forced: None,
            enabled: true,
            hidden: true,
        })
        .is_empty()
    );
    assert!(
        select_off_live_component_targets(&SelectOffLiveTargetsInput {
            frames: &frames,
            viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 1.0 },
            view: CanvasViewSize { w: 1200.0, h: 800.0 },
            live: &live,
            board_snapshot: Some(&snap),
            save_state_of: &zero_save,
            app_scheme: SnapshotScheme::Light,
            cache: &cache,
            skipped: &skipped,
            captured_keys: None,
            forced: None,
            enabled: false,
            hidden: false,
        })
        .is_empty()
    );

    // Zoom >= 0.25 -> sorted by area desc, includes screen-card (M1).
    let targets = select_off_live_component_targets(&SelectOffLiveTargetsInput {
        frames: &frames,
        viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 0.25 },
        view: CanvasViewSize { w: 1200.0, h: 800.0 },
        live: &live,
        board_snapshot: Some(&snap),
        save_state_of: &zero_save,
        app_scheme: SnapshotScheme::Light,
        cache: &cache,
        skipped: &skipped,
        captured_keys: None,
        forced: None,
        enabled: true,
        hidden: false,
    });
    assert_eq!(
        targets.iter().map(|t| t.frame_id.as_str()).collect::<Vec<_>>(),
        vec!["large-card", "screen-card", "small-card"]
    );

    // m9: peek during selection must NOT have promoted screen-card above done-card in LRU.
    cache.set("evictor", "k".into(), "data:evictor", None, FrameSnapshotSource::Offscreen);
    assert_eq!(cache.peek("screen-card", &key_for(260, 140).into()), None);
    assert_eq!(
        cache.peek("done-card", &key_for(260, 140).into()).map(|p| p.data_url).as_deref(),
        Some("data:offscreen")
    );

    // R2-m1: screen capture at previously captured key upgrades back to offscreen, evicted stays skipped.
    let mut r2_cache = FrameSnapshotCache::new(2, 24 * 1024 * 1024);
    r2_cache.set("screen-replaced", key_for(260, 140).into(), "data:screen-blur", None, FrameSnapshotSource::Screen);
    let r2_captured = HashMap::from([
        ("screen-replaced".to_owned(), key_for(260, 140)),
        ("evicted-card".to_owned(), key_for(260, 140)),
    ]);
    let r2_frames = vec![
        card("screen-replaced", 10.0, 10.0, 260.0, 176.0, 260, 140),
        card("evicted-card", 300.0, 10.0, 260.0, 176.0, 260, 140),
    ];
    let empty_live = HashSet::new();
    let empty_skipped = HashMap::new();
    let r2_targets = select_off_live_component_targets(&SelectOffLiveTargetsInput {
        frames: &r2_frames,
        viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 1.0 },
        view: CanvasViewSize { w: 1200.0, h: 800.0 },
        live: &empty_live,
        board_snapshot: Some(&snap),
        save_state_of: &zero_save,
        app_scheme: SnapshotScheme::Light,
        cache: &r2_cache,
        skipped: &empty_skipped,
        captured_keys: Some(&r2_captured),
        forced: None,
        enabled: true,
        hidden: false,
    });
    assert_eq!(r2_targets.iter().map(|t| t.frame_id.as_str()).collect::<Vec<_>>(), vec!["screen-replaced"]);

    // Batch cap (24).
    let many: Vec<DesignFrame> =
        (0..30).map(|i| card(&format!("c-{i}"), f64::from(i * 10), 0.0, 100.0, 100.0, 100, 64)).collect();
    let capped = select_off_live_component_targets(&SelectOffLiveTargetsInput {
        frames: &many,
        viewport: CanvasViewportTransform { x: 0.0, y: 0.0, zoom: 1.0 },
        view: CanvasViewSize { w: 1200.0, h: 800.0 },
        live: &empty_live,
        board_snapshot: Some(&snap),
        save_state_of: &zero_save,
        app_scheme: SnapshotScheme::Light,
        cache: &cache,
        skipped: &empty_skipped,
        captured_keys: None,
        forced: None,
        enabled: true,
        hidden: false,
    });
    assert_eq!(capped.len(), COMPONENT_SNAPSHOT_MAX_BATCH);
}

/// ts: M2: module-level boardSaveGenerations keeps counting while canvas is unmounted
#[test]
fn module_level_board_save_generations_keeps_counting_while_unmounted() {
    let mut saves = BoardSaveGenerationStore::new();
    saves.ensure_subscribed();
    assert_eq!(saves.save_gen("ws-1", "."), 0);
    saves.record_save("ws-1", ".", 1000);
    assert_eq!(saves.save_gen("ws-1", "."), 1);

    // Canvas unmounted: subscription remains active and keeps counting saves.
    assert!(saves.is_subscribed());
    saves.record_save("ws-1", ".", 2000);
    assert_eq!(saves.save_gen("ws-1", "."), 2, "remounted canvas reads monotonic saveGen");
}

/// ts: M3 + R2-n2: save burst settles 850 ms trailing and identical-bytes recapture triggers 1 bounded recheck
#[test]
fn save_burst_settles_850ms_and_identical_bytes_triggers_one_recheck() {
    let mut now = 10_000u64;
    let mut saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::default();
    let mut flush_count = 0usize;
    let mut captured = Vec::new();
    let mut cancels = Vec::new();

    let props = base_props(vec![default_card("c1")], HashSet::new());
    let mut sched = ComponentSnapshotScheduler::mount(props.clone(), now, &saves, &cache);

    // Initial capture after 150 ms debounce.
    now += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    let eff = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || {
        flush_count += 1;
        true
    });
    let cap1 = eff.capture.expect("initial capture");
    captured.push(cap1.frame_id.clone());
    let _ = sched.complete_capture(
        cap1.ticket,
        ok_snapshot("data:image/png;base64,V1", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(captured.len(), 1);
    assert_eq!(flush_count, 1);

    // Burst of 3 saves spaced 200 ms apart -> settles 850 ms after the LAST save.
    for _ in 0..3 {
        now += 200;
        let _ = sched.tick(200, &saves, &mut cache, &mut || {
            flush_count += 1;
            true
        });
        saves.record_save("ws-1", ".", now);
        let _ = sched.sync_saves(&saves, &cache);
    }

    // 500 ms after last save: still settling, no recapture yet.
    now += 500;
    let eff_mid = sched.tick(500, &saves, &mut cache, &mut || {
        flush_count += 1;
        true
    });
    assert!(eff_mid.capture.is_none());
    assert_eq!(captured.len(), 1, "must wait full 850 ms trailing settle after burst");

    // Finish remaining 350 ms -> recapture runs, returns identical V1 -> schedules 1-shot recheck at +1000 ms.
    let rem = COMPONENT_SNAPSHOT_SAVE_SETTLE_MS - 500;
    now += rem;
    let eff2 = sched.tick(rem, &saves, &mut cache, &mut || {
        flush_count += 1;
        true
    });
    let cap2 = eff2.capture.expect("save recapture");
    captured.push(cap2.frame_id.clone());
    let _ = sched.complete_capture(
        cap2.ticket,
        ok_snapshot("data:image/png;base64,V1", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(captured.len(), 2);

    // 1-shot recheck runs at +1000 ms and returns V2.
    now += COMPONENT_SNAPSHOT_SAVE_RECHECK_MS;
    let eff3 = sched.tick(COMPONENT_SNAPSHOT_SAVE_RECHECK_MS, &saves, &mut cache, &mut || {
        flush_count += 1;
        true
    });
    let cap3 = eff3.capture.expect("1-shot recheck capture");
    captured.push(cap3.frame_id.clone());
    let _ = sched.complete_capture(
        cap3.ticket,
        ok_snapshot("data:image/png;base64,V2", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(captured.len(), 3, "1-shot recheck ran after 1000 ms");
    assert_eq!(flush_count, 3, "R2-n2: recheck reused flushCanvas");
    let key3 = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: &board_run_key_for(Some(&running_board())).expect("run key"),
        save_gen: 3,
        viewport: AppViewport { width: 260, height: 140 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    });
    assert_eq!(
        cache.peek("c1", &FrameSnapshotKey::String(key3)).map(|p| p.data_url).as_deref(),
        Some("data:image/png;base64,V2")
    );

    // Advancing further triggers NO second recheck.
    now += 5000;
    let eff_none = sched.tick(5000, &saves, &mut cache, &mut || {
        flush_count += 1;
        true
    });
    assert!(eff_none.capture.is_none());
    assert_eq!(captured.len(), 3);

    // R1-m1: another identical-bytes save enters its 1-shot recheck; promoting live cancels it locally!
    now += 100;
    let _ = sched.tick(100, &saves, &mut cache, &mut || true);
    saves.record_save("ws-1", ".", now);
    let _ = sched.sync_saves(&saves, &cache);
    let eff4 = sched.tick(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS, &saves, &mut cache, &mut || true);
    let cap4 = eff4.capture.expect("4th capture");
    captured.push(cap4.frame_id.clone());
    let _ = sched.complete_capture(
        cap4.ticket,
        ok_snapshot("data:image/png;base64,V2", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(captured.len(), 4);

    let eff5 = sched.tick(COMPONENT_SNAPSHOT_SAVE_RECHECK_MS, &saves, &mut cache, &mut || true);
    let cap5 = eff5.capture.expect("pending recheck capture");
    captured.push(cap5.frame_id.clone());
    assert_eq!(captured.len(), 5);
    assert!(cancels.is_empty());

    let mut live_props = props;
    live_props.live = HashSet::from(["c1".to_owned()]);
    let cancel_eff = sched.update(live_props, &saves, &cache);
    cancels.extend(cancel_eff.cancels);
    assert_eq!(
        cancels,
        vec![ComponentSnapshotCancelCall { chat_id: "chat-1".to_owned(), frame_ids: Some(vec!["c1".to_owned()]) }]
    );
    let _ = sched.complete_capture(
        cap5.ticket,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled },
        &saves,
        &mut cache,
        &mut || true,
    );
    let _ = sched.unmount();
}

/// ts: B1 + m2: appearance scheme flips re-key, mismatched metadata is discarded, and flushCanvas=false skips capture
#[test]
fn scheme_flip_rekeys_mismatched_metadata_discarded_and_flush_false_skips() {
    let saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::default();
    let mut props = base_props(vec![default_card("c1")], HashSet::new());
    let mut sched = ComponentSnapshotScheduler::mount(props.clone(), 5000, &saves, &cache);

    // m2: flushCanvas returns false -> no capture runs.
    let eff1 = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || false);
    assert!(eff1.capture.is_none(), "capture must not run when flushCanvas fails");

    // Flip appearance scheme to dark while main transiently returns light -> discarded!
    props.app_scheme = SnapshotScheme::Dark;
    let _ = sched.update(props, &saves, &cache);
    let eff2 = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true);
    let cap2 = eff2.capture.expect("dark capture");
    let _ = sched.complete_capture(
        cap2.ticket,
        ok_snapshot("data:image/png;base64,light", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );

    let dark_key = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: &board_run_key_for(Some(&running_board())).expect("run key"),
        save_gen: 0,
        viewport: AppViewport { width: 260, height: 140 },
        app_scheme: SnapshotScheme::Dark,
        dark: false,
    });
    assert_eq!(
        cache.peek("c1", &FrameSnapshotKey::String(dark_key.clone())),
        None,
        "mismatched appScheme PNG must be discarded"
    );

    // Next retry returns matching dark metadata -> stored!
    let eff3 = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS + 10, &saves, &mut cache, &mut || true);
    let cap3 = eff3.capture.expect("retry dark capture");
    let _ = sched.complete_capture(
        cap3.ticket,
        ok_snapshot("data:image/png;base64,dark", 260, 140, "dark"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(
        cache.peek("c1", &FrameSnapshotKey::String(dark_key)).map(|p| p.data_url).as_deref(),
        Some("data:image/png;base64,dark")
    );
    let _ = sched.unmount();
}

/// ts: R2-n1 + M4 + n4: separate cancel/timeout retry counters continue batch to next card before skipping
#[test]
fn separate_cancel_and_timeout_retry_counters_continue_batch_before_skipping() {
    let saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::default();
    let frames = vec![card("a", 0.0, 0.0, 400.0, 276.0, 400, 240), card("b", 450.0, 0.0, 260.0, 176.0, 260, 140)];
    let mut sched = ComponentSnapshotScheduler::mount(base_props(frames, HashSet::new()), 1000, &saves, &cache);
    let mut order = Vec::new();

    // Pass 1: 'a' gets canceled (1/2), batch continues immediately to 'b'!
    let eff1 = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true);
    let cap_a1 = eff1.capture.expect("a1");
    order.push(cap_a1.frame_id.clone());
    let eff_b = sched.complete_capture(
        cap_a1.ticket,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled },
        &saves,
        &mut cache,
        &mut || true,
    );
    let cap_b = eff_b.capture.expect("batch continues to b");
    order.push(cap_b.frame_id.clone());
    let _ = sched.complete_capture(
        cap_b.ticket,
        ok_snapshot("data:image/png;base64,B_OK", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(order, vec!["a", "b"]);

    // Retry after 500 ms -> 'a' gets timeout (timeout retry 1/1).
    let eff2 = sched.tick(COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS, &saves, &mut cache, &mut || true);
    let cap_a2 = eff2.capture.expect("a2");
    order.push(cap_a2.frame_id.clone());
    let _ = sched.complete_capture(
        cap_a2.ticket,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Timeout },
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(order, vec!["a", "b", "a"]);

    // Retry after 1500 ms -> 'a' gets 2nd canceled (cancel retry 2/2 — still not skipped).
    let eff3 = sched.tick(COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS, &saves, &mut cache, &mut || true);
    let cap_a3 = eff3.capture.expect("a3");
    order.push(cap_a3.frame_id.clone());
    let _ = sched.complete_capture(
        cap_a3.ticket,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled },
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(order, vec!["a", "b", "a", "a"]);

    // Retry after 500 ms -> 'a' gets 2nd timeout (2 > 1 -> skipped!).
    let eff4 = sched.tick(COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS, &saves, &mut cache, &mut || true);
    let cap_a4 = eff4.capture.expect("a4");
    order.push(cap_a4.frame_id.clone());
    let _ = sched.complete_capture(
        cap_a4.ticket,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Timeout },
        &saves,
        &mut cache,
        &mut || true,
    );
    assert_eq!(order, vec!["a", "b", "a", "a", "a"]);

    let key_a = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: &board_run_key_for(Some(&running_board())).expect("run key"),
        save_gen: 0,
        viewport: AppViewport { width: 400, height: 240 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    });
    assert!(sched.is_skipped("a", &key_a), "a is marked skipped after exceeding timeout retry budget");
}

/// ts: M4: promoting a card to live or unmounting cancels in-flight capture locally without retrying
#[test]
fn promoting_to_live_or_unmounting_cancels_in_flight_without_retrying() {
    let saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::default();
    let props = base_props(vec![default_card("c1")], HashSet::new());
    let mut sched = ComponentSnapshotScheduler::mount(props.clone(), 0, &saves, &cache);
    let mut capture_count = 0usize;

    let eff1 = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true);
    let cap = eff1.capture.expect("capture started");
    capture_count += 1;
    assert_eq!(capture_count, 1);

    // Promote c1 to live while capture is in flight -> immediate frame-scoped cancel, zero retry.
    let mut live_props = props;
    live_props.live = HashSet::from(["c1".to_owned()]);
    let cancel_eff = sched.update(live_props, &saves, &cache);
    assert_eq!(
        cancel_eff.cancels,
        vec![ComponentSnapshotCancelCall { chat_id: "chat-1".to_owned(), frame_ids: Some(vec!["c1".to_owned()]) }]
    );
    let _ = sched.complete_capture(
        cap.ticket,
        ComponentSnapshotResult::Err { error: ComponentSnapshotError::Canceled },
        &saves,
        &mut cache,
        &mut || true,
    );
    let after_wait = sched.tick(2000, &saves, &mut cache, &mut || true);
    assert!(after_wait.capture.is_none(), "locally canceled capture must not retry");
    assert_eq!(capture_count, 1);

    // Unmount -> calls workspace-scoped cancelComponentSnapshots(chatId).
    let unmount_eff = sched.unmount();
    assert_eq!(
        unmount_eff.cancels.last(),
        Some(&ComponentSnapshotCancelCall { chat_id: "chat-1".to_owned(), frame_ids: None })
    );
}

/// ts: R1-M1: cache eviction under tight budget does not loop offscreen captures (3 cards in limit-2 cache = exactly 3 captures)
#[test]
fn cache_eviction_under_tight_budget_does_not_loop_offscreen_captures() {
    let mut now = 1000u64;
    let mut saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::new(2, 24 * 1024 * 1024);
    let frames = vec![
        card("c1", 0.0, 0.0, 260.0, 176.0, 260, 140),
        card("c2", 300.0, 0.0, 260.0, 176.0, 260, 140),
        card("c3", 600.0, 0.0, 260.0, 176.0, 260, 140),
    ];
    let mut sched = ComponentSnapshotScheduler::mount(base_props(frames, HashSet::new()), now, &saves, &cache);
    let mut captured = Vec::new();

    // Drain initial batch of 3 cards through limit-2 cache.
    now += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    let mut next_cap = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true).capture;
    while let Some(cap) = next_cap {
        captured.push(cap.frame_id.clone());
        let data_url = format!("data:image/png;base64,{}-{}", cap.frame_id, captured.len());
        next_cap = sched
            .complete_capture(cap.ticket, ok_snapshot(&data_url, 260, 140, "light"), &saves, &mut cache, &mut || true)
            .capture;
    }
    assert_eq!(captured, vec!["c1", "c2", "c3"]);

    // Advance well past several debounce windows -> evicted c1 must NOT loop!
    for _ in 0..5 {
        now += COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4;
        let eff = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4, &saves, &mut cache, &mut || true);
        assert!(eff.capture.is_none());
    }
    assert_eq!(captured.len(), 3, "evicted card must not trigger a recapture loop while its key is unchanged");

    // Once saveGen changes, all 3 cards re-target cleanly once, then settle again.
    saves.record_save("ws-1", ".", now);
    let _ = sched.sync_saves(&saves, &cache);
    let mut next_cap = sched.tick(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS, &saves, &mut cache, &mut || true).capture;
    while let Some(cap) = next_cap {
        captured.push(cap.frame_id.clone());
        let data_url = format!("data:image/png;base64,{}-{}", cap.frame_id, captured.len());
        next_cap = sched
            .complete_capture(cap.ticket, ok_snapshot(&data_url, 260, 140, "light"), &saves, &mut cache, &mut || true)
            .capture;
    }
    assert_eq!(captured.len(), 6, "saveGen change re-targets all 3 cards once");

    let eff = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4, &saves, &mut cache, &mut || true);
    assert!(eff.capture.is_none());
    assert_eq!(captured.len(), 6, "settled again after saveGen recapture with no eviction loop");
    let _ = sched.unmount();
}

#[test]
fn chat_switch_during_in_flight_capture_allows_next_batch_to_capture() {
    let mut now = 1000u64;
    let saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::new(60, 24 * 1024 * 1024);
    let frames_a = vec![card("c1", 0.0, 0.0, 260.0, 176.0, 260, 140)];
    let mut sched = ComponentSnapshotScheduler::mount(base_props(frames_a, HashSet::new()), now, &saves, &cache);

    // Start an in-flight capture on chat-1.
    now += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    let first = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true);
    let in_flight = first.capture.expect("chat-1 capture starts");
    assert_eq!(in_flight.chat_id, "chat-1");

    // Switch chat while the capture is still in flight.
    let mut props_b = base_props(vec![card("c2", 0.0, 0.0, 260.0, 176.0, 260, 140)], HashSet::new());
    props_b.chat_id = "chat-2".to_owned();
    let switch_eff = sched.update(props_b, &saves, &cache);
    assert_eq!(switch_eff.cancels, vec![ComponentSnapshotCancelCall { chat_id: "chat-1".to_owned(), frame_ids: None }]);

    // A late completion from chat-1 is ignored and must not wedge chat-2.
    let late = sched.complete_capture(
        in_flight.ticket,
        ok_snapshot("data:image/png;base64,LATE", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert!(late.capture.is_none());

    // After debounce, chat-2 must start and finish its own batch cleanly.
    now += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    let second = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true);
    let next_cap = second.capture.expect("chat-2 batch must capture after chat switch");
    assert_eq!(next_cap.chat_id, "chat-2");
    assert_eq!(next_cap.frame_id, "c2");
    let _ = sched.complete_capture(
        next_cap.ticket,
        ok_snapshot("data:image/png;base64,CHAT2", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );
    assert!(cache.peek_latest("c2").is_some(), "chat-2 snapshot stored");
    let _ = now;
    let _ = sched.unmount();
}

/// The saves are stamped with the wall clock; ticks run behind it when frames come late.
#[test]
fn a_save_stamped_ahead_of_the_ticks_is_pictured_once_it_settles() {
    let mut saves = BoardSaveGenerationStore::new();
    let mut cache = FrameSnapshotCache::default();
    let props = base_props(vec![default_card("c1")], HashSet::new());
    let mut sched = ComponentSnapshotScheduler::mount(props, 10_000, &saves, &cache);
    let first = sched.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS, &saves, &mut cache, &mut || true).capture.expect("first");
    let _ = sched.complete_capture(
        first.ticket,
        ok_snapshot("data:image/png;base64,V1", 260, 140, "light"),
        &saves,
        &mut cache,
        &mut || true,
    );

    // A minute of wall time went by that the ticks never counted.
    let wall = 70_000;
    saves.record_save("ws-1", ".", wall);
    sched.catch_up(wall);
    let _ = sched.sync_saves(&saves, &cache);
    let before = sched.tick(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS - 1, &saves, &mut cache, &mut || true);
    assert!(before.capture.is_none(), "the save hasn't settled");
    assert!(sched.tick(1, &saves, &mut cache, &mut || true).capture.is_some(), "the saved card is pictured");
}
