//! port-of: renderer/design/nodes/component-node.test.tsx

use std::cell::RefCell;
use std::rc::Rc;

use aiden_design_canvas::components::common::{DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::app_frame_errors::{AppFrameErrorReport, AppFrameErrorReportOrigin, PageErrorKind};
use aiden_design_core::app_frame_events::{
    AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent, DesignAppFrameMountResult,
};
use aiden_design_core::component_frame::COMPONENT_SIZE_PRESETS as SHARED_PRESETS;
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::schema::{DesignAuthor, DesignColorScheme, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::nodes::app_node::{APP_FRAME_REFUSED_TOAST_GAP_MS, RefusedNavigationToast};
use aiden_feature_design_mode::nodes::component_node::{
    COMPONENT_SIZE_PRESETS, ComponentColorSchemePatch, ComponentNodeOverlayState, ComponentNodePort,
    ComponentNodeState, ComponentOverlayAction, board_run_key_for, component_node_overlay,
};
use aiden_feature_design_mode::nodes::shared::{
    CanvasBounds, ComponentSnapshotKeyInput, FrameSignalKind, FrameSnapshotKey, FrameSnapshotSource,
    PendingFrameCapture, RetiringFrameState, ScreenRect, SharedNodeStores, SnapshotScheme, component_snapshot_key,
};
use aiden_json::Value;
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use crate::{all_texts, test_component_node_view};

#[derive(Default)]
struct TestComponentPort {
    left: RefCell<Vec<String>>,
    color_scheme_patches: RefCell<Vec<ComponentColorSchemePatch>>,
    downloaded: RefCell<Vec<(String, DesignExportFormat)>>,
    mount_requests: RefCell<Vec<(String, String, String)>>,
    posted: RefCell<Vec<(Value, String)>>,
    captures: RefCell<Vec<PendingFrameCapture>>,
    clipboard: RefCell<Vec<String>>,
    entered: RefCell<Vec<String>>,
    toasts: RefCell<Vec<RefusedNavigationToast>>,
    reports: RefCell<Vec<AppFrameErrorReport>>,
}

impl ComponentNodePort for TestComponentPort {
    fn on_enter(&self, frame_id: &str) {
        self.entered.borrow_mut().push(frame_id.to_owned());
    }
    fn on_refused_toast(&self, toast: RefusedNavigationToast) {
        self.toasts.borrow_mut().push(toast);
    }
    fn on_error_report(&self, report: AppFrameErrorReport) {
        self.reports.borrow_mut().push(report);
    }
    fn on_leave(&self, frame_id: &str) {
        self.left.borrow_mut().push(frame_id.to_owned());
    }
    fn on_color_scheme_patch(&self, patch: ComponentColorSchemePatch) {
        self.color_scheme_patches.borrow_mut().push(patch);
    }
    fn on_download(&self, frame_id: &str, format: DesignExportFormat) {
        self.downloaded.borrow_mut().push((frame_id.to_owned(), format));
    }
    fn on_mount_request(&self, chat_id: &str, frame_id: &str, mount_token: &str) {
        self.mount_requests.borrow_mut().push((chat_id.to_owned(), frame_id.to_owned(), mount_token.to_owned()));
    }
    fn post_command(&self, payload: Value, origin: &str) {
        self.posted.borrow_mut().push((payload, origin.to_owned()));
    }
    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.captures.borrow_mut().push(pending);
    }
    fn write_clipboard(&self, text: &str) {
        self.clipboard.borrow_mut().push(text.to_owned());
    }
}

fn sample_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Component, "Primary", "page-1");
    f.w = 200.0;
    f.h = 176.0;
    f.app_root = Some(".".to_owned());
    f.component_file = Some("src/Button.canvas.tsx".to_owned());
    f.export_name = Some("Primary".to_owned());
    f.viewport = Some(AppViewport { width: 400, height: 280 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Person;
    f
}

fn board(phase: DesignAppPhase) -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: "ws-1".to_owned(),
        app_root: ".".to_owned(),
        framework: None,
        framework_label: Some("Vite".to_owned()),
        phase,
        since: 1,
        origin: if phase == DesignAppPhase::Running { Some("http://127.0.0.1:5174".to_owned()) } else { None },
        port: if phase == DesignAppPhase::Running { Some(5174) } else { None },
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::AppVite,
        revision: 1,
    }
}

fn make_comp(
    frame: DesignFrame,
    design_live: bool,
    live: bool,
    snap: Option<DesignBoardSnapshot>,
) -> (ComponentNodeState, Rc<TestComponentPort>) {
    let port = Rc::new(TestComponentPort::default());
    let state =
        ComponentNodeState::with_stores_and_port(frame, design_live, live, snap, SharedNodeStores::new(), port.clone());
    (state, port)
}

fn mount_comp(state: ComponentNodeState) -> Harness<ComponentNodeState> {
    Harness::mount(state, test_component_node_view, (800.0, 600.0), false)
}

fn json_val(v: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or_else(|err| panic!("valid json: {err}"))
}

/// ts: componentNodeOverlay maps board phases, 6-live cap, and live-off flag accurately
#[test]
fn component_node_overlay_maps_board_phases_6_live_cap_and_live_off_flag_accurately() {
    let running = board(DesignAppPhase::Running);
    assert_eq!(
        component_node_overlay(false, true, Some(&running), None, false).map(|o| o.title),
        Some("Live apps are off".to_owned())
    );
    assert_eq!(
        component_node_overlay(true, true, None, None, false),
        Some(ComponentNodeOverlayState {
            title: "Not running".to_owned(),
            detail: Some("Start the component board to preview this card live.".to_owned()),
            action: Some(ComponentOverlayAction::Start),
            fix_with_aiden: false,
        })
    );
    let consent = board(DesignAppPhase::Consent);
    assert_eq!(
        component_node_overlay(true, true, Some(&consent), None, false).map(|o| o.title),
        Some("Waiting for approval".to_owned())
    );
    let mut installing = board(DesignAppPhase::Installing);
    installing.runtime = DesignBoardRuntime::BundledVite;
    assert_eq!(
        component_node_overlay(true, true, Some(&installing), None, false),
        Some(ComponentNodeOverlayState {
            title: "Installing…".to_owned(),
            detail: Some("Installing the component board runtime.".to_owned()),
            action: None,
            fix_with_aiden: false,
        })
    );
    let starting = board(DesignAppPhase::Starting);
    assert_eq!(
        component_node_overlay(true, true, Some(&starting), None, false).map(|o| o.title),
        Some("Starting…".to_owned())
    );
    let mut crashed_board = board(DesignAppPhase::Crashed);
    crashed_board.exit_code = Some(Some(1));
    let crashed = component_node_overlay(true, true, Some(&crashed_board), None, false).expect("crashed overlay");
    assert_eq!(crashed.title, "Crashed");
    assert_eq!(crashed.action, Some(ComponentOverlayAction::Retry));
    assert!(crashed.fix_with_aiden);
    assert_eq!(
        component_node_overlay(true, false, Some(&running), None, false).map(|o| o.title),
        Some("Not live".to_owned())
    );
    let ok_mount = DesignAppFrameMountResult::Ok {
        origin: "http://127.0.0.1:5174".to_owned(),
        card_path: Some("/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary".to_owned()),
    };
    assert_eq!(component_node_overlay(true, true, Some(&running), Some(&ok_mount), false), None);
}

/// ts: ComponentNodeView renders Start board when stopped, Retry + Fix with Aiden when crashed, and Live apps are off when disabled
#[test]
fn component_node_view_renders_start_board_when_stopped_retry_fix_when_crashed_and_live_apps_off_when_disabled() {
    let render_text = |snap: DesignBoardSnapshot, design_live: bool, live: bool| -> String {
        let h = mount_comp(ComponentNodeState::new(sample_frame("card-1"), design_live, live, Some(snap)));
        all_texts(&h).join(" ")
    };

    let stopped = render_text(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![] }, true, true);
    assert!(stopped.contains("Not running"), "{stopped}");
    assert!(stopped.contains("Start board"), "{stopped}");
    assert!(!stopped.contains("Explore 3 directions"));
    assert!(!stopped.contains("Adopt"));
    assert!(!stopped.contains("Move page file to Trash"));

    let mut crashed_b = board(DesignAppPhase::Crashed);
    crashed_b.exit_code = Some(Some(1));
    let crashed =
        render_text(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![crashed_b] }, true, true);
    assert!(crashed.contains("Crashed"), "{crashed}");
    assert!(crashed.contains("Retry"), "{crashed}");
    assert!(crashed.contains("Fix with Aiden"), "{crashed}");

    let mut inst_b = board(DesignAppPhase::Installing);
    inst_b.runtime = DesignBoardRuntime::BundledVite;
    let installing =
        render_text(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![inst_b] }, true, true);
    assert!(installing.contains("Installing…"), "{installing}");
    assert!(installing.contains("Installing the component board runtime."), "{installing}");
    assert!(!installing.contains("Start board"));
    assert!(!installing.contains("Retry"));

    let not_live = render_text(
        DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![board(DesignAppPhase::Running)] },
        true,
        false,
    );
    assert!(not_live.contains("Not live"), "{not_live}");

    let live_off = render_text(
        DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![board(DesignAppPhase::Running)] },
        false,
        true,
    );
    assert!(live_off.contains("Live apps are off"), "{live_off}");
}

/// ts: COMPONENT_SIZE_PRESETS matches shared canonical presets (UI m1)
#[test]
fn component_size_presets_matches_shared_canonical_presets() {
    assert_eq!(COMPONENT_SIZE_PRESETS, SHARED_PRESETS);
    let formatted: Vec<String> =
        COMPONENT_SIZE_PRESETS.iter().map(|p| format!("{}:{}x{}", p.label, p.width, p.height)).collect();
    assert_eq!(formatted, vec!["Compact:280x160", "Card:400x240", "Wide:640x320", "Mobile:390x600"]);
}

/// ts: UI B1 + n8 + M2: mounted iframe has inert before entering, drops inert + sets data-app-frame-entered when entered, leaves on own escape or crash, and offers Dark + Download
#[test]
fn mounted_iframe_inert_before_entering_drops_inert_when_entered_leaves_on_escape_or_crash_and_offers_dark_download() {
    let mut wide = sample_frame("card-1");
    wide.w = 640.0;
    wide.h = 356.0;
    wide.viewport = Some(AppViewport { width: 640, height: 320 });
    wide.scale = Some(1.0);
    let snap = DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![board(DesignAppPhase::Running)] };
    let (mut state, port) = make_comp(wide, true, true, Some(snap));
    state.selected = true;
    let token = port.mount_requests.borrow().first().expect("mount request").2.clone();
    state.resolve_mount(
        &token,
        DesignAppFrameMountResult::Ok {
            origin: "http://127.0.0.1:5174".to_owned(),
            card_path: Some("/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary".to_owned()),
        },
    );
    let mut h = mount_comp(state);

    let iframe = h.state().iframe().expect("mounted component iframe exists");
    assert!(iframe.inert, "unentered component card iframe must be inert");
    assert!(!iframe.entered_attr);

    // UI M2: Dark toggle button updates colorScheme
    let dark_btn = h.by_role("button", "Show Primary dark").expect("Dark button");
    h.click_node(&dark_btn);
    assert_eq!(
        *port.color_scheme_patches.borrow(),
        vec![ComponentColorSchemePatch { frame_id: "card-1".to_owned(), color_scheme: Some(DesignColorScheme::Dark) }]
    );

    // UI M2 + m2-R2: Download menu on wide card invokes download(id, "png")
    let download_btn = h.by_role("button", "Download Primary").expect("Download button");
    h.click_node(&download_btn);
    let png_item = h.by_role("menuitem", "PNG image").expect("PNG menu item");
    h.click_node(&png_item);
    assert_eq!(*port.downloaded.borrow(), vec![("card-1".to_owned(), DesignExportFormat::Png)]);

    // Enter the card -> inert disappears and data-app-frame-entered="true" appears
    h.update(|s, _| s.set_entered(true));
    let entered_iframe = h.state().iframe().expect("entered iframe");
    assert!(!entered_iframe.inert, "entered component card iframe must NOT be inert");
    assert!(entered_iframe.entered_attr);

    // Bridge escape message from another source is ignored; from own iframe leaves
    let guest = h.state().iframe_window_id().expect("guest window");
    let other = Some(guest + 77);
    let esc_msg = json_val(serde_json::json!({ "type": "aiden-app:escape" }));
    h.update(|s, _| s.receive_message("http://127.0.0.1:5174", other, &esc_msg));
    assert_eq!(*port.left.borrow(), Vec::<String>::new(), "escape from non-iframe source is ignored");
    h.update(|s, _| s.receive_message("http://127.0.0.1:5174", Some(guest), &esc_msg));
    assert_eq!(*port.left.borrow(), vec!["card-1".to_owned()], "escape from card iframe calls leave");

    // UI n8: board crash while entered calls leave
    port.left.borrow_mut().clear();
    h.update(|s, _| {
        s.set_entered(true);
        let mut crashed = board(DesignAppPhase::Crashed);
        crashed.exit_code = Some(Some(1));
        s.set_board_snapshot(Some(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![crashed] }));
    });
    assert_eq!(*port.left.borrow(), vec!["card-1".to_owned()], "board crash clears entered state");
}

/// ts: UI m2-R2: default compact (260px) card folds Dark and Download (PDF) into More menu
#[test]
fn default_compact_260px_card_folds_dark_and_download_pdf_into_more_menu() {
    let mut compact = sample_frame("card-1");
    compact.w = 260.0;
    compact.h = 176.0;
    compact.viewport = Some(AppViewport { width: 260, height: 140 });
    compact.scale = Some(1.0);
    let snap = DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![board(DesignAppPhase::Running)] };
    let (mut state, port) = make_comp(compact, true, true, Some(snap));
    state.selected = true;
    let mut h = mount_comp(state);

    // Header must NOT show standalone Dark or Download buttons on a 260px card
    assert!(h.by_role("button", "Show Primary dark").is_none());
    assert!(h.by_role("button", "Download Primary").is_none());

    // Open More menu -> toggle Dark checkbox item
    let more_btn = h.by_role("button", "Component card options").expect("More button");
    h.click_node(&more_btn);
    let dark_item = h.by_role("menuitemcheckbox", "Dark").expect("Dark menuitemcheckbox");
    h.click_node(&dark_item);
    assert_eq!(
        *port.color_scheme_patches.borrow(),
        vec![ComponentColorSchemePatch { frame_id: "card-1".to_owned(), color_scheme: Some(DesignColorScheme::Dark) }]
    );

    // Re-open More menu -> open Download submenu -> click PDF
    let more_btn = h.by_role("button", "Component card options").expect("More button");
    h.click_node(&more_btn);
    let dl_sub = h.by_role("menuitem", "Download").expect("Download submenu trigger");
    h.click_node(&dl_sub);
    let pdf_item = h.by_role("menuitem", "PDF").expect("PDF menuitem");
    h.click_node(&pdf_item);
    assert_eq!(*port.downloaded.borrow(), vec![("card-1".to_owned(), DesignExportFormat::Pdf)]);
}

/// ts: 6c: off-live component card renders crisp snapshot without Not live, hides live-only chrome (m4), adds 0 tabbable elements (m5), and clears on board stop/restart (m6)
#[test]
fn off_live_component_card_renders_crisp_snapshot_without_not_live_hides_live_only_chrome_adds_0_tabbable_and_clears_on_stop_restart()
 {
    let mut running = board(DesignAppPhase::Running);
    running.since = 10;
    let run_key = board_run_key_for(Some(&running)).expect("run key");
    let frame = sample_frame("snap-card");
    let key0 = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: &run_key,
        save_gen: 0,
        viewport: AppViewport { width: 400, height: 280 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    });
    let key1 = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: &run_key,
        save_gen: 1,
        viewport: AppViewport { width: 400, height: 280 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    });

    // Pure helper: has_snapshot hides Not live
    assert_eq!(component_node_overlay(true, false, Some(&running), None, true), None);
    assert_eq!(
        component_node_overlay(true, false, Some(&running), None, false).map(|o| o.title),
        Some("Not live".to_owned())
    );

    let snap = DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![running.clone()] };
    let state = ComponentNodeState::new(frame, true, false, Some(snap));
    assert!(state.stores.snapshots.borrow_mut().set(
        "snap-card",
        FrameSnapshotKey::String(key0),
        "data:image/png;base64,OFFSCREEN0",
        None,
        FrameSnapshotSource::Offscreen,
    ));
    {
        let mut fb = state.stores.feedback.borrow_mut();
        fb.note_page_error("snap-card", PageErrorKind::Error, "boom", None, 100.0);
        fb.hide_frame_error("snap-card");
        fb.note_frame_signal("snap-card", FrameSignalKind::Hmr, 200.0, true);
        fb.mark_frame_updated("snap-card", 200);
    }

    let mut h = mount_comp(state);
    let img = h.state().off_live_snapshot_img().expect("off-live snapshot img rendered");
    assert_eq!(img.src, "data:image/png;base64,OFFSCREEN0");
    let texts = all_texts(&h).join(" ");
    assert!(!texts.contains("Not live"));
    assert!(texts.contains("Snapshot. Select to load live."));

    // m5: 0 tabbable/focusable elements inside snapshot wrapper
    let wrapper = h.by_key("component-node-snap-card-snapshot-wrapper").expect("snapshot wrapper");
    let prefix = format!("{}/", wrapper.info.path);
    let tabbable = h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&prefix) && matches!(e.role, "button" | "link" | "textbox"))
        .count();
    assert_eq!(tabbable, 0);

    // m4: live-only Show error button and updated dot are suppressed while off-live
    assert!(h.by_key("component-node-snap-card-updated-dot").is_none());
    assert!(h.by_role("button", "Show error").is_none());

    // Flicker-free save refresh: saveGen bumps 0 -> 1 before new PNG arrives -> keeps lastGood
    h.update(|s, _| s.set_save_gen(1));
    assert_eq!(h.state().off_live_snapshot_img().map(|i| i.src), Some("data:image/png;base64,OFFSCREEN0".to_owned()));

    // If new saveGen is marked skipped -> falls back cleanly to Not live
    h.update(|s, _| {
        s.skipped_snapshot_keys.insert(key1.clone());
        s.reconcile();
    });
    assert_eq!(h.state().off_live_snapshot_img(), None);
    assert!(all_texts(&h).join(" ").contains("Not live"));

    // Restore exact snapshot, then stop the board -> stale snapshot clears immediately (m6)
    h.update(|s, _| {
        s.skipped_snapshot_keys.clear();
        s.set_save_gen(0);
    });
    assert!(h.state().off_live_snapshot_img().is_some());

    let mut stopped = board(DesignAppPhase::Stopped);
    stopped.origin = None;
    h.update(|s, _| {
        s.set_board_snapshot(Some(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![stopped] }));
    });
    assert_eq!(h.state().off_live_snapshot_img(), None);
    assert!(all_texts(&h).join(" ").contains("Not running"));
    assert!(h.by_role("img", "Primary").is_some(), "FrameSkeleton renders when board stops");

    // Board restarts with new since (11) -> old since=10 snapshot does NOT show
    let mut restarted = board(DesignAppPhase::Running);
    restarted.since = 11;
    h.update(|s, _| {
        s.set_board_snapshot(Some(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![restarted] }));
    });
    assert_eq!(h.state().off_live_snapshot_img(), None);
    assert!(all_texts(&h).join(" ").contains("Not live"));

    // UI m2: cache eviction immediately drops the rendered image with zero data URL retained
    h.update(|s, _| {
        s.set_board_snapshot(Some(DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![running] }));
    });
    assert!(h.state().off_live_snapshot_img().is_some(), "snapshot visible while cached");
    h.update(|s, _| s.stores.snapshots.borrow_mut().forget("snap-card"));
    assert_eq!(h.state().off_live_snapshot_img(), None, "evicting clears rendered img immediately");
    assert!(all_texts(&h).join(" ").contains("Not live"));
}

/// ts: 6c (UI n2): off-live snapshot img renders at viewport × scale from top-left even when frame w/h differs
#[test]
fn off_live_snapshot_img_renders_at_viewport_times_scale_even_when_frame_wh_differs() {
    let mut running = board(DesignAppPhase::Running);
    running.since = 20;
    let run_key = board_run_key_for(Some(&running)).expect("run key");
    let mut custom = sample_frame("geom-card");
    custom.w = 320.0;
    custom.h = 260.0;
    custom.viewport = Some(AppViewport { width: 400, height: 280 });
    custom.scale = Some(0.5);
    let key = component_snapshot_key(&ComponentSnapshotKeyInput {
        board_run_key: &run_key,
        save_gen: 0,
        viewport: AppViewport { width: 400, height: 280 },
        app_scheme: SnapshotScheme::Light,
        dark: false,
    });
    let snap = DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![running] };
    let state = ComponentNodeState::new(custom, true, false, Some(snap));
    assert!(state.stores.snapshots.borrow_mut().set(
        "geom-card",
        FrameSnapshotKey::String(key),
        "data:image/png;base64,GEOM",
        None,
        FrameSnapshotSource::Offscreen,
    ));
    let h = mount_comp(state);
    let img = h.state().off_live_snapshot_img().expect("off-live snapshot img rendered");
    assert_eq!(img.width_px, 200.0, "img width matches viewport.width * scale");
    assert_eq!(img.height_px, 140.0, "img height matches viewport.height * scale");
}

/// ts: 6c (m6): useRetiringFrame with empty string version performs zero screen captures
#[test]
fn use_retiring_frame_with_empty_string_version_performs_zero_screen_captures() {
    let mut retiring = RetiringFrameState::new(true);
    let req = retiring.sync(
        "empty-ver-card",
        &FrameSnapshotKey::String(String::new()),
        false,
        true,
        true,
        Some(ScreenRect { x: 0.0, y: 0.0, width: 200.0, height: 140.0 }),
        CanvasBounds { left: 0.0, top: 0.0, right: 1280.0, bottom: 800.0 },
        false,
        0,
    );
    assert_eq!(req, None);
    assert!(!retiring.is_retiring(false, true));
}

const CARD_ROUTE: &str = "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary";

/// A live card whose page main admitted, and that mount's token.
fn mounted_card() -> (Harness<ComponentNodeState>, Rc<TestComponentPort>, String) {
    let snap = DesignBoardSnapshot { workspace_id: "ws-1".to_owned(), boards: vec![board(DesignAppPhase::Running)] };
    let (mut state, port) = make_comp(sample_frame("card-1"), true, true, Some(snap));
    let token = port.mount_requests.borrow()[0].2.clone();
    state.resolve_mount(
        &token,
        DesignAppFrameMountResult::Ok {
            origin: "http://127.0.0.1:5174".to_owned(),
            card_path: Some(CARD_ROUTE.to_owned()),
        },
    );
    (mount_comp(state), port, token)
}

#[test]
fn a_card_says_what_its_page_was_stopped_from_doing_and_escape_closes_the_list() {
    let (mut h, _, token) = mounted_card();
    let blocked = |mount_token: &str, count, host: &str| DesignAppFrameEvent::Blocked {
        frame_id: "card-1".to_owned(),
        mount_token: mount_token.to_owned(),
        count,
        hosts: vec![host.to_owned()],
    };
    h.update(|s, _| s.receive_main_event(blocked("another-mount", 9, "other.test")));
    assert!(h.by_role("button", "9 blocked").is_none());
    h.update(|s, _| {
        s.receive_main_event(blocked(&token, 1, "example.com"));
        s.receive_main_event(DesignAppFrameEvent::DialogSuppressed {
            frame_id: "card-1".to_owned(),
            mount_token: token.clone(),
            dialog: AppFrameDialogKind::Alert,
        });
    });
    let label = h.by_role("button", "1 blocked").expect("the label");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Blocked requests").is_some());
    let texts = all_texts(&h);
    for said in ["example.com", "Dialogs are turned off on the canvas: alert"] {
        assert!(texts.iter().any(|t| t == said), "{said} in {texts:?}");
    }
    h.press("Escape");
    h.settle();
    assert!(h.by_role("dialog", "Blocked requests").is_none());

    // Another page starts with nothing blocked.
    h.update(|s, _| {
        s.set_live(false);
        s.set_live(true);
    });
    assert!(h.by_role("button", "1 blocked").is_none());
}

#[test]
fn a_cards_refused_links_share_one_toast_per_gap_and_the_last_one_wins() {
    let (mut h, port, token) = mounted_card();
    h.update(|s, _| {
        for url in ["https://one.test/", "https://two.test/", "https://three.test/"] {
            s.receive_main_event(DesignAppFrameEvent::NavigationRefused {
                frame_id: "card-1".to_owned(),
                mount_token: token.clone(),
                url: url.to_owned(),
            });
        }
        s.advance_ms(APP_FRAME_REFUSED_TOAST_GAP_MS - 1);
    });
    let urls = |port: &TestComponentPort| port.toasts.borrow().iter().map(|t| t.url.clone()).collect::<Vec<_>>();
    assert_eq!(urls(&port), [Some("https://one.test/".to_owned())]);
    h.update(|s, _| s.advance_ms(1));
    assert_eq!(urls(&port), [Some("https://one.test/".to_owned()), Some("https://three.test/".to_owned())]);
}

#[test]
fn a_cards_page_and_load_errors_are_reported_for_canvas_read() {
    let (mut h, port, token) = mounted_card();
    let guest = h.state().iframe_window_id();
    let boom = json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" }));
    h.update(|s, _| {
        s.receive_message("http://127.0.0.1:5174", guest, &boom);
        s.receive_main_event(DesignAppFrameEvent::LoadFailed {
            frame_id: "card-1".to_owned(),
            mount_token: token.clone(),
            failure: AppFrameLoadFailure::Http { status: 500 },
        });
    });
    let reports = port.reports.borrow();
    let told: Vec<_> = reports
        .iter()
        .map(|r| (r.frame_id.as_str(), r.error.as_ref().map(|e| (e.origin, e.message.contains("500")))))
        .collect();
    assert_eq!(
        told,
        [
            ("card-1", Some((AppFrameErrorReportOrigin::Page, false))),
            ("card-1", Some((AppFrameErrorReportOrigin::Load, true))),
        ]
    );
    assert_eq!(reports[0].error.as_ref().map(|e| e.message.as_str()), Some("Boom"));
}

#[test]
fn a_double_click_enters_a_mounted_card_but_not_a_locked_or_covered_one() {
    let (mut h, port, token) = mounted_card();
    h.update(|s, _| s.double_click());
    assert_eq!(*port.entered.borrow(), ["card-1"]);
    h.update(|s, _| {
        s.frame.locked = Some(true);
        s.double_click();
        s.frame.locked = None;
        s.receive_main_event(DesignAppFrameEvent::LoadFailed {
            frame_id: "card-1".to_owned(),
            mount_token: token.clone(),
            failure: AppFrameLoadFailure::Http { status: 500 },
        });
        s.double_click();
    });
    assert_eq!(*port.entered.borrow(), ["card-1"]);
}
