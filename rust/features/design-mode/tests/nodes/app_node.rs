//! port-of: renderer/design/nodes/app-node.test.tsx

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::{AppResizeMode, AppViewport, parse_app_frame_name};
use aiden_design_core::app_frame_errors::{
    AppFrameErrorReport, AppFrameErrorReportDetail, AppFrameErrorReportOrigin, DesignAppFrameError,
    DesignAppFrameErrorAt, PageErrorKind,
};
use aiden_design_core::app_frame_events::{
    AppFrameDialogKind, AppFrameLoadFailure, DesignAppFrameEvent, DesignAppFrameMountError, DesignAppFrameMountResult,
};
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};
use aiden_design_core::element_chips::{ChipErrorOrigin, DesignChip};
use aiden_design_core::inspect_values::{InspectCommand, InspectReply};
use aiden_design_core::schema::{
    DesignAuthor, DesignColorScheme, DesignFrame, DesignFrameKind, DesignGuide, DesignRect,
};
use aiden_feature_design_mode::nodes::app_node::{
    APP_FRAME_CAPTURE_SETTLE_MS, AppFrameSharedStores, AppFrameState, AppMountRequest, AppNodePort,
    ElementSourceRequest,
};
use aiden_feature_design_mode::nodes::shared::{
    DesignAppLogs, DesignAppLogsQuery, ERROR_CARD_LOGS_KEY, ElementChipStore, FocusTarget, FrameEvent, FrameProbeKind,
    FrameReply, FrameSnapshotKey, FrameSnapshotSource, PendingFrameCapture, RequestResolution, ScreenRect,
    split_tokens,
};
use aiden_json::Value;
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, col, el};

use crate::{all_texts, raw_inspected, subtree_texts, test_app_frame_view};

const ORIGIN: &str = "http://127.0.0.1:5173";

#[derive(Default)]
struct TestAppPort {
    mount_requests: RefCell<Vec<AppMountRequest>>,
    start_calls: RefCell<Vec<(String, String)>>,
    retry_calls: RefCell<Vec<(String, String)>>,
    entered_events: RefCell<Vec<String>>,
    left_events: RefCell<Vec<String>>,
    open_in_browser_calls: RefCell<Vec<String>>,
    posted_commands: RefCell<Vec<(Value, String)>>,
    capture_calls: RefCell<Vec<PendingFrameCapture>>,
    element_source_requests: RefCell<Vec<ElementSourceRequest>>,
    log_read_calls: RefCell<Vec<DesignAppLogsQuery>>,
    clipboard_writes: RefCell<Vec<String>>,
    resize_starts: RefCell<Vec<(String, AppResizeMode)>>,
    color_scheme_patches: RefCell<Vec<Option<DesignColorScheme>>>,
    point_used_calls: RefCell<Vec<String>>,
    error_reports: RefCell<Vec<AppFrameErrorReport>>,
}

impl AppNodePort for TestAppPort {
    fn on_mount_request(&self, req: AppMountRequest) {
        self.mount_requests.borrow_mut().push(req);
    }
    fn on_start_app(&self, chat_id: &str, app_root: &str) {
        self.start_calls.borrow_mut().push((chat_id.to_owned(), app_root.to_owned()));
    }
    fn on_retry_app(&self, chat_id: &str, app_root: &str) {
        self.retry_calls.borrow_mut().push((chat_id.to_owned(), app_root.to_owned()));
    }
    fn on_enter(&self, frame_id: &str) {
        self.entered_events.borrow_mut().push(frame_id.to_owned());
    }
    fn on_leave(&self, frame_id: &str) {
        self.left_events.borrow_mut().push(frame_id.to_owned());
    }
    fn on_open_in_browser(&self, url: &str) {
        self.open_in_browser_calls.borrow_mut().push(url.to_owned());
    }
    fn post_command(&self, payload: Value, origin: &str) {
        self.posted_commands.borrow_mut().push((payload, origin.to_owned()));
    }
    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.capture_calls.borrow_mut().push(pending);
    }
    fn on_element_source_request(&self, req: ElementSourceRequest) {
        self.element_source_requests.borrow_mut().push(req);
    }
    fn on_log_read(&self, query: &DesignAppLogsQuery) {
        self.log_read_calls.borrow_mut().push(query.clone());
    }
    fn write_clipboard(&self, text: &str) {
        self.clipboard_writes.borrow_mut().push(text.to_owned());
    }
    fn on_resize_start(&self, frame_id: &str, mode: AppResizeMode) {
        self.resize_starts.borrow_mut().push((frame_id.to_owned(), mode));
    }
    fn on_color_scheme_patch(&self, scheme: Option<DesignColorScheme>) {
        self.color_scheme_patches.borrow_mut().push(scheme);
    }
    fn on_point_used(&self, kind: &str) {
        self.point_used_calls.borrow_mut().push(kind.to_owned());
    }
    fn on_error_report(&self, report: AppFrameErrorReport) {
        self.error_reports.borrow_mut().push(report);
    }
}

fn peek_chips(store: &ElementChipStore, chat_id: &str) -> Vec<DesignChip> {
    store.peek(chat_id).map(|p| p.chips).unwrap_or_default()
}

fn app_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, "Pricing", "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.app_root = Some(".".to_owned());
    f.route = Some("/pricing".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn app_status(phase: DesignAppPhase) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "ws-1".to_owned(),
        app_root: ".".to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: None,
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase,
        since: 1,
        origin: if phase == DesignAppPhase::Running { Some(ORIGIN.to_owned()) } else { None },
        port: if phase == DesignAppPhase::Running { Some(5173) } else { None },
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 3,
    }
}

fn snapshot_of(apps: Vec<DesignAppStatus>) -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps,
        candidates: vec![],
        chosen: vec![],
    }
}

fn json_val(v: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or_else(|err| panic!("valid json: {err}"))
}

fn mount_app(state: AppFrameState) -> Harness<AppFrameState> {
    Harness::mount(state, test_app_frame_view, (1000.0, 900.0), false)
}

fn app_frame_with_composer_view(state: &AppFrameState, cx: &mut Cx<AppFrameState>) -> El {
    col()
        .w_full()
        .h_full()
        .child(el().key("composer").role("textbox").label("Composer").w(200.0).h(32.0).focusable(true))
        .child(test_app_frame_view(state, cx))
}

fn mount_live_with_composer(frame: DesignFrame) -> (Harness<AppFrameState>, Rc<TestAppPort>) {
    let port = Rc::new(TestAppPort::default());
    let mut s = AppFrameState::with_shared_and_port(
        frame,
        true,
        true,
        Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)]))),
        AppFrameSharedStores::new(),
        false,
        port.clone(),
    );
    if let Some(req) = port.mount_requests.borrow().first().cloned() {
        s.resolve_mount(&req.mount_token, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    }
    (Harness::mount(s, app_frame_with_composer_view, (1000.0, 900.0), false), port)
}

fn make_app(
    frame: DesignFrame,
    design_live: bool,
    live: bool,
    apps: Option<DesignAppsSnapshot>,
) -> (AppFrameState, Rc<TestAppPort>) {
    let port = Rc::new(TestAppPort::default());
    let s = AppFrameState::with_shared_and_port(
        frame,
        design_live,
        live,
        Some(apps),
        AppFrameSharedStores::new(),
        false,
        port.clone(),
    );
    (s, port)
}

/// Mounts a running live app frame whose mount immediately succeeds with `ORIGIN`.
fn mount_live(frame: DesignFrame) -> (Harness<AppFrameState>, Rc<TestAppPort>) {
    let (mut s, port) = make_app(frame, true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    if let Some(req) = port.mount_requests.borrow().first().cloned() {
        s.resolve_mount(&req.mount_token, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    }
    (mount_app(s), port)
}

/// Mounts a running live app frame with a cached SNAP picture underneath (like `erroringFrame()`).
fn erroring_frame(id: &str) -> (Harness<AppFrameState>, Rc<TestAppPort>) {
    let f = app_frame(id);
    let shared = AppFrameSharedStores::new();
    assert!(shared.stores.snapshots.borrow_mut().set(
        &f.id,
        FrameSnapshotKey::Number(0),
        "data:image/png;base64,SNAP",
        None,
        FrameSnapshotSource::Screen,
    ));
    let port = Rc::new(TestAppPort::default());
    let mut s = AppFrameState::with_shared_and_port(
        f,
        true,
        true,
        Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)]))),
        shared,
        false,
        port.clone(),
    );
    if let Some(req) = port.mount_requests.borrow().first().cloned() {
        s.resolve_mount(&req.mount_token, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    }
    (mount_app(s), port)
}

fn log_lines(count: usize, width: usize) -> Vec<String> {
    (0..count).map(|i| format!("line {i} {}", "x".repeat(width))).collect()
}

// ── The iframe's contract ──

/// ts: a live app frame frames main's origin plus the route, sandboxed without modals, popups, downloads or top navigation
#[test]
fn live_app_frame_frames_mains_origin_plus_route_sandboxed_without_modals_popups_downloads_or_top_navigation() {
    let f = app_frame("app-contract");
    let (h, port) = mount_live(f.clone());
    let iframe = h.state().iframe().expect("mounted iframe");
    let expected_sandbox: HashSet<String> =
        ["allow-scripts", "allow-same-origin", "allow-forms"].into_iter().map(str::to_owned).collect();
    assert_eq!(split_tokens(&iframe.sandbox, ' '), expected_sandbox);
    let allow = split_tokens(&iframe.allow, ';');
    for feature in [
        "camera",
        "microphone",
        "geolocation",
        "display-capture",
        "clipboard-read",
        "clipboard-write",
        "picture-in-picture",
        "fullscreen",
        "usb",
        "hid",
        "serial",
        "bluetooth",
        "payment",
        "autoplay",
    ] {
        assert!(allow.contains(&format!("{feature} 'none'")), "{feature} is denied");
    }
    assert!(allow.iter().all(|e| e.ends_with("'none'")), "allow list grants nothing");
    assert_eq!(iframe.referrer_policy, "no-referrer");
    assert_eq!(iframe.src, format!("{ORIGIN}/pricing"));
    assert_eq!(iframe.frame_id, f.id);
    assert!(!iframe.has_v1_frame_id_attr, "v1 comment listener never matches an app iframe");
    let parsed = parse_app_frame_name(&iframe.name);
    assert_eq!(parsed, Some((f.id, port.mount_requests.borrow()[0].mount_token.clone())));
}

/// ts: no iframe exists until main answers the mount, which names the frame and a fresh token, never a URL
#[test]
fn no_iframe_exists_until_main_answers_the_mount_which_names_frame_and_token_never_url() {
    let f = app_frame("app-mount-wait");
    let (s, port) = make_app(f.clone(), true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    let mut h = mount_app(s);
    assert_eq!(port.mount_requests.borrow().len(), 1);
    assert_eq!(h.state().iframe(), None, "nothing is framed before main records the placement");
    let req = port.mount_requests.borrow()[0].clone();
    assert_eq!(req.chat_id, "chat-1");
    assert_eq!(req.frame_id, f.id);
    assert!(req.mount_token.len() >= 16);
    h.update(|s, _| {
        s.resolve_mount(&req.mount_token, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    });
    assert!(h.state().iframe().is_some());
}

/// ts: 3c: a frame the canvas hasn't saved yet (one an undo brought back) is saved before main is asked to mount it
#[test]
fn unsaved_frame_is_saved_before_main_is_asked_to_mount_it() {
    let f = app_frame("app-unsaved");
    let port = Rc::new(TestAppPort::default());
    let s = AppFrameState::with_shared_and_port(
        f,
        true,
        true,
        Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)]))),
        AppFrameSharedStores::new(),
        true,
        port.clone(),
    );
    let mut h = mount_app(s);
    assert_eq!(port.mount_requests.borrow().len(), 0, "main isn't asked while the save is pending");
    h.update(|s, _| {
        s.finish_before_mount();
        let tok = port.mount_requests.borrow()[0].mount_token.clone();
        s.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    });
    assert_eq!(port.mount_requests.borrow().len(), 1);
    assert!(h.state().iframe().is_some());
    assert!(!all_texts(&h).iter().any(|t| t == "This frame can't show the app."));
}

/// ts: an IPv6 origin isn't framed: the frame asks to restart the app on 127.0.0.1
#[test]
fn ipv6_origin_isnt_framed_and_asks_to_restart_on_127_0_0_1() {
    let mut a = app_status(DesignAppPhase::Running);
    a.origin = Some("http://[::1]:5173".to_owned());
    let (mut s, port) = make_app(app_frame("app-ipv6"), true, true, Some(snapshot_of(vec![a])));
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    s.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: "http://[::1]:5173".to_owned(), card_path: None });
    let h = mount_app(s);
    assert!(all_texts(&h).join(" ").contains("This app runs on IPv6 localhost"));
    assert_eq!(h.state().iframe(), None);
}

/// ts: a restart on another port mounts again with a new token and a new iframe
#[test]
fn restart_on_another_port_mounts_again_with_new_token_and_new_iframe() {
    let (mut h, port) = mount_live(app_frame("app-restart"));
    let first_inst = h.state().iframe().expect("first iframe").instance_id;
    let first_tok = port.mount_requests.borrow()[0].mount_token.clone();
    let mut a2 = app_status(DesignAppPhase::Running);
    a2.origin = Some("http://127.0.0.1:5174".to_owned());
    a2.port = Some(5174);
    a2.revision = 9;
    h.update(|s, _| {
        s.set_apps_snapshot(snapshot_of(vec![a2]));
        let tok2 = port.mount_requests.borrow()[1].mount_token.clone();
        s.resolve_mount(
            &tok2,
            DesignAppFrameMountResult::Ok { origin: "http://127.0.0.1:5174".to_owned(), card_path: None },
        );
    });
    assert_eq!(port.mount_requests.borrow().len(), 2);
    assert_ne!(port.mount_requests.borrow()[1].mount_token, first_tok);
    assert_ne!(h.state().iframe().expect("second iframe").instance_id, first_inst);
}

// ── Inert and the focus guard (S75) ──

/// ts: the iframe is inert until entered, and an Esc from its own page leaves; one from another window doesn't
#[test]
fn iframe_is_inert_until_entered_and_esc_from_own_page_leaves_other_window_doesnt() {
    let (mut h, port) = mount_live(app_frame("app-inert"));
    assert!(h.state().iframe().expect("iframe").inert);

    h.update(|s, _| s.set_entered(true));
    assert!(!h.state().iframe().expect("entered iframe").inert);
    let guest = h.state().iframe_window_id().expect("guest");
    let esc = json_val(serde_json::json!({ "type": "aiden-app:escape" }));
    h.update(|s, _| s.receive_bridge_message(ORIGIN, Some(guest + 50), esc.clone()));
    assert_eq!(port.left_events.borrow().len(), 0, "another window's Esc changes nothing");
    h.update(|s, _| s.receive_bridge_message(ORIGIN, Some(guest), esc));
    assert_eq!(port.left_events.borrow().len(), 1);
    assert!(h.state().iframe().expect("left iframe").inert, "leaving makes it inert again");
}

/// ts: a page that pulls focus into a not-entered app frame gives it straight back to the composer
#[test]
fn page_pulling_focus_into_not_entered_app_frame_gives_it_back_to_composer() {
    let (mut h, _) = mount_live_with_composer(app_frame("app-guard-1"));
    h.focus("composer");
    assert_eq!(h.focused().as_deref(), Some("composer"));
    h.update(|s, tx| {
        s.shared.stores.focus_guard.borrow_mut().focus_control_with_tx("composer", false, false, tx);
        for _ in 0..5 {
            s.shared.stores.focus_guard.borrow_mut().focus_iframe_with_tx("app-guard-1", false, s.now_ms, tx);
            assert_eq!(
                s.shared.stores.focus_guard.borrow().active(),
                FocusTarget::Control { id: "composer".to_owned(), disabled: false, inert: false }
            );
        }
    });
    assert_eq!(h.focused().as_deref(), Some("composer"));
}

/// ts: in Chromium's order (the composer's focusout on the body, then the window's blur on the iframe) the composer gets focus back
#[test]
fn chromium_order_focusout_then_window_blur_returns_focus_to_composer() {
    let (mut h, _) = mount_live_with_composer(app_frame("app-guard-2"));
    for _ in 0..3 {
        h.focus("composer");
        h.update(|s, tx| {
            let now = s.now_ms;
            let mut g = s.shared.stores.focus_guard.borrow_mut();
            g.focus_control_with_tx("composer", false, false, tx);
            g.blur_to_body_with_tx(now, tx);
            g.focus_iframe_with_tx("app-guard-2", false, now, tx);
            g.on_window_blur_with_tx(now, tx);
        });
        assert_eq!(h.focused().as_deref(), Some("composer"));
    }
}

/// ts: the guard is up from the commit that puts the iframe in: a page that takes focus as its frame appears is answered
#[test]
fn guard_is_up_from_commit_that_puts_iframe_in() {
    let (mut h, _) = mount_live_with_composer(app_frame("app-guard-3"));
    assert!(h.state().shared.stores.focus_guard.borrow().is_active());
    h.focus("composer");
    h.update(|s, tx| {
        let now = s.now_ms;
        let mut g = s.shared.stores.focus_guard.borrow_mut();
        g.focus_control_with_tx("composer", false, false, tx);
        g.blur_to_body_with_tx(now, tx);
        g.focus_iframe_with_tx("app-guard-3", false, now, tx);
        g.on_window_blur_with_tx(now, tx);
    });
    assert_eq!(h.focused().as_deref(), Some("composer"));
}

/// ts: a window blur long after the composer lost focus doesn't send focus back to it
#[test]
fn window_blur_long_after_composer_lost_focus_doesnt_send_focus_back() {
    let (mut h, _) = mount_live_with_composer(app_frame("app-guard-4"));
    h.focus("composer");
    h.update(|s, tx| {
        s.shared.stores.focus_guard.borrow_mut().focus_control_with_tx("composer", false, false, tx);
    });
    assert_eq!(h.focused().as_deref(), Some("composer"));
    h.update(|s, tx| {
        let mut g = s.shared.stores.focus_guard.borrow_mut();
        g.blur_to_body_with_tx(1000, tx);
        // 300 ms > SAME_MOVE_MS (250 ms)
        g.focus_iframe_with_tx("app-guard-4", false, 1300, tx);
        g.on_window_blur_with_tx(1300, tx);
        assert_eq!(g.active(), FocusTarget::Body);
    });
    assert_eq!(h.focused(), None);
}

/// ts: with nothing of Aiden's focused, a page that takes focus is blurred back to the body
#[test]
fn with_nothing_focused_page_taking_focus_is_blurred_back_to_body() {
    let (mut h, _) = mount_live_with_composer(app_frame("app-guard-5"));
    h.update(|s, tx| {
        let now = s.now_ms;
        let mut g = s.shared.stores.focus_guard.borrow_mut();
        g.blur_to_body_with_tx(now, tx);
        g.focus_iframe_with_tx("app-guard-5", false, now, tx);
        g.on_window_blur_with_tx(now, tx);
        assert_eq!(g.active(), FocusTarget::Body);
    });
    assert_eq!(h.focused(), None);
}

/// ts: an entered app frame keeps the focus the person gave it
#[test]
fn entered_app_frame_keeps_focus_person_gave_it() {
    let (mut h, _) = mount_live_with_composer(app_frame("app-guard-6"));
    h.focus("composer");
    h.update(|s, tx| {
        s.on_iframe_load();
        s.set_entered(true);
        s.shared.stores.focus_guard.borrow_mut().focus_control_with_tx("composer", false, false, tx);
    });
    h.update(|s, tx| {
        let now = s.now_ms;
        let mut g = s.shared.stores.focus_guard.borrow_mut();
        g.focus_iframe_with_tx("app-guard-6", true, now, tx);
        assert_eq!(g.active(), FocusTarget::AppIframe { frame_id: "app-guard-6".to_owned(), entered: true });
    });
    assert_eq!(h.focused().as_deref(), Some("app-frame-iframe-app-guard-6"));
}

/// ts: the focus guard goes away with the last app frame
#[test]
fn focus_guard_goes_away_with_last_app_frame() {
    let shared = AppFrameSharedStores::new();
    let snap = Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    let port1 = Rc::new(TestAppPort::default());
    let mut first = AppFrameState::with_shared_and_port(
        app_frame("app-g-1"),
        true,
        true,
        snap.clone(),
        shared.clone(),
        false,
        port1.clone(),
    );
    let t1 = port1.mount_requests.borrow()[0].mount_token.clone();
    first.resolve_mount(&t1, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let port2 = Rc::new(TestAppPort::default());
    let mut second = AppFrameState::with_shared_and_port(
        app_frame("app-g-2"),
        true,
        true,
        snap,
        shared.clone(),
        false,
        port2.clone(),
    );
    let t2 = port2.mount_requests.borrow()[0].mount_token.clone();
    second.resolve_mount(&t2, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });

    // Release second: guard stays active for first
    second.unmount();
    assert!(shared.stores.focus_guard.borrow().is_active());
    {
        let mut g = shared.stores.focus_guard.borrow_mut();
        g.focus_control("composer", false, false);
        g.focus_iframe("app-g-1", false, 1000);
        assert_eq!(g.active(), FocusTarget::Control { id: "composer".to_owned(), disabled: false, inert: false });
    }

    // Release first: guard is now inactive; stray iframe keeps focus
    first.unmount();
    assert!(!shared.stores.focus_guard.borrow().is_active());
    {
        let mut g = shared.stores.focus_guard.borrow_mut();
        g.focus_control("field", false, false);
        g.focus_iframe("gone", false, 1000);
        assert_eq!(g.active(), FocusTarget::AppIframe { frame_id: "gone".to_owned(), entered: false });
    }
}

// ── States over the last picture (D16, S77) ──

/// ts: each phase shows its sentence over the last picture, with only the button that phase offers
#[test]
fn each_phase_shows_sentence_over_last_picture_with_only_offered_buttons() {
    let mut stopped = app_status(DesignAppPhase::Stopped);
    stopped.origin = None;
    stopped.port = None;
    let consent = app_status(DesignAppPhase::Consent);
    let installing = app_status(DesignAppPhase::Installing);
    let starting = app_status(DesignAppPhase::Starting);
    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    let mut exposed = app_status(DesignAppPhase::Stopped);
    exposed.problem = Some(DesignAppProblem::Exposed);
    let mut attached = app_status(DesignAppPhase::Stopped);
    attached.source = DesignAppSource::Attached;
    attached.url = Some("http://127.0.0.1:4321".to_owned());

    let cases: Vec<(DesignAppStatus, &str, Vec<&str>)> = vec![
        (stopped, "Not running", vec!["Start app"]),
        (consent, "Waiting for you to allow the app to run", vec![]),
        (installing, "Starting…", vec![]),
        (starting, "Starting…", vec![]),
        (crashed, "The app's dev server stopped (exit code 1).", vec!["Fix with Aiden", "Copy", "Retry"]),
        (exposed, "listened beyond this computer", vec![]),
        (attached, "Not connected", vec!["Connect"]),
    ];

    for (idx, (status, expected_text, expected_buttons)) in cases.into_iter().enumerate() {
        let f = app_frame(&format!("app-phase-{idx}"));
        let shared = AppFrameSharedStores::new();
        assert!(shared.stores.snapshots.borrow_mut().set(
            &f.id,
            FrameSnapshotKey::Number(0),
            "data:image/png;base64,SNAP",
            None,
            FrameSnapshotSource::Screen,
        ));
        let port = Rc::new(TestAppPort::default());
        let s = AppFrameState::with_shared_and_port(
            f,
            true,
            true,
            Some(Some(snapshot_of(vec![status]))),
            shared,
            false,
            port.clone(),
        );
        let h = mount_app(s);
        let texts = all_texts(&h).join(" ");
        assert!(texts.contains(expected_text), "case {idx}: missing `{expected_text}` in `{texts}`");
        assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,SNAP"));
        let buttons: Vec<String> =
            h.all_by_role("button").into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
        assert_eq!(buttons, expected_buttons);
        assert_eq!(port.mount_requests.borrow().len(), 0);
        assert_eq!(h.state().iframe(), None);
    }
}

/// ts: Start app and Retry ask main for this frame's app root, and show Starting… at once
#[test]
fn start_app_and_retry_ask_main_for_app_root_and_show_starting_at_once() {
    let mut f = app_frame("app-start");
    f.app_root = Some("apps/web".to_owned());
    let mut stopped = app_status(DesignAppPhase::Stopped);
    stopped.app_root = "apps/web".to_owned();
    let (s, port) = make_app(f, true, true, Some(snapshot_of(vec![stopped])));
    let mut h = mount_app(s);
    let start_btn = h.by_role("button", "Start app").expect("Start app");
    h.click_node(&start_btn);
    assert!(all_texts(&h).iter().any(|t| t == "Starting…"), "instant rule: Starting… before main answers");
    assert_eq!(*port.start_calls.borrow(), vec![("chat-1".to_owned(), "apps/web".to_owned())]);

    let crashed = app_status(DesignAppPhase::Crashed);
    let (s2, port2) = make_app(app_frame("app-retry"), true, true, Some(snapshot_of(vec![crashed])));
    let mut h2 = mount_app(s2);
    let retry_btn = h2.by_role("button", "Retry").expect("Retry");
    h2.click_node(&retry_btn);
    assert_eq!(*port2.retry_calls.borrow(), vec![("chat-1".to_owned(), ".".to_owned())]);
}

/// ts: too many live frames is a label over the picture, with no button and no iframe
#[test]
fn too_many_live_frames_is_label_over_picture_with_no_button_and_no_iframe() {
    let (mut s, port) =
        make_app(app_frame("app-many"), true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    s.resolve_mount(&tok, DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::TooManyFrames });
    let h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "Too many live frames"));
    assert_eq!(h.all_by_role("button").len(), 0);
    assert_eq!(h.state().iframe(), None);
}

/// ts: a running app keeps the last picture showing until its page has loaded
#[test]
fn running_app_keeps_last_picture_showing_until_page_has_loaded() {
    let (mut h, _) = erroring_frame("app-keep-snap");
    assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,SNAP"));
    h.update(|s, _| s.on_iframe_load());
    assert_eq!(h.state().displayed_snapshot(), None, "the page replaces the picture once it has loaded");
}

/// ts: with live apps off, an app frame says so over its last picture and never mounts
#[test]
fn with_live_apps_off_app_frame_says_so_over_last_picture_and_never_mounts() {
    let f = app_frame("app-off");
    let shared = AppFrameSharedStores::new();
    assert!(shared.stores.snapshots.borrow_mut().set(
        &f.id,
        FrameSnapshotKey::Number(0),
        "data:image/png;base64,SNAP",
        None,
        FrameSnapshotSource::Screen,
    ));
    let port = Rc::new(TestAppPort::default());
    let s = AppFrameState::with_shared_and_port(
        f,
        false,
        true,
        Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)]))),
        shared,
        false,
        port.clone(),
    );
    let h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "Live apps are off"));
    assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,SNAP"));
    assert_eq!(port.mount_requests.borrow().len(), 0);
    assert_eq!(h.state().iframe(), None);
}

/// ts: a frame outside the six live ones shows its picture and doesn't mount
#[test]
fn frame_outside_six_live_shows_picture_and_doesnt_mount() {
    let (s, port) =
        make_app(app_frame("app-not-live"), true, false, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    let h = mount_app(s);
    assert_eq!(port.mount_requests.borrow().len(), 0);
    assert_eq!(h.state().iframe(), None);
    assert!(h.by_role("img", "Pricing").is_some(), "the skeleton names the frame");
}

/// ts: a frame whose app root isn't in the workspace says so
#[test]
fn frame_whose_app_root_isnt_in_workspace_says_so() {
    let mut other = app_status(DesignAppPhase::Running);
    other.app_root = "apps/other".to_owned();
    let s = AppFrameState::new(app_frame("app-unknown-root"), true, true, Some(snapshot_of(vec![other])));
    let h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "This app isn't in this workspace"));
    assert_eq!(h.state().iframe(), None);
}

// ── Main's notices ──

/// ts: the blocked label counts main's totals for this mount only and lists the hosts escaped
#[test]
fn blocked_label_counts_mains_totals_for_this_mount_only_and_lists_hosts_escaped() {
    let f = app_frame("app-blocked");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::Blocked {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
            count: 1,
            hosts: vec!["example.com".to_owned()],
        });
        s.receive_main_event(DesignAppFrameEvent::Blocked {
            frame_id: f.id.clone(),
            mount_token: tok,
            count: 3,
            hosts: vec!["example.com".to_owned(), "evil\u{202E}test".to_owned()],
        });
        s.receive_main_event(DesignAppFrameEvent::Blocked {
            frame_id: f.id.clone(),
            mount_token: "x".repeat(32),
            count: 50,
            hosts: vec!["other.test".to_owned()],
        });
    });
    let label = h.by_role("button", "3 blocked").expect("3 blocked button");
    h.click_node(&label);
    let items: Vec<String> = h
        .all_by_role("listitem")
        .into_iter()
        .filter_map(|n| n.info.key.clone())
        .flat_map(|k| subtree_texts(&h, &k))
        .collect();
    assert_eq!(items, vec!["example.com", "evil\\u{202E}test"]);
    assert!(all_texts(&h).iter().any(|t| t == "Design mode only lets apps reach localhost for now."));
}

/// ts: a full host list says others may be missing, and suppressed dialogs are listed by kind
#[test]
fn full_host_list_says_others_may_be_missing_and_suppressed_dialogs_listed_by_kind() {
    let f = app_frame("app-full-hosts");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let hosts: Vec<String> = (0..20).map(|i| format!("host-{i}.test")).collect();
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::Blocked {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
            count: 40,
            hosts,
        });
        s.receive_main_event(DesignAppFrameEvent::DialogSuppressed {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
            dialog: AppFrameDialogKind::Alert,
        });
        s.receive_main_event(DesignAppFrameEvent::DialogSuppressed {
            frame_id: f.id.clone(),
            mount_token: tok,
            dialog: AppFrameDialogKind::Print,
        });
    });
    let label = h.by_role("button", "40 blocked").expect("40 blocked");
    h.click_node(&label);
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "Other hosts may not be listed."));
    assert!(texts.iter().any(|t| t == "Dialogs are turned off on the canvas: alert, print"));
}

/// ts: refused links within a second make one toast with the latest, and Open in browser opens it
#[test]
fn refused_links_within_a_second_make_one_toast_with_latest_and_open_in_browser_opens_it() {
    let f = app_frame("app-refused");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::NavigationRefused {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
            url: "https://first.example/".to_owned(),
        });
        for i in 2..=5 {
            s.receive_main_event(DesignAppFrameEvent::NavigationRefused {
                frame_id: f.id.clone(),
                mount_token: tok.clone(),
                url: format!("https://site-{i}.example/"),
            });
        }
        s.advance_ms(1000);
    });
    let matching: Vec<String> = all_texts(&h).into_iter().filter(|t| t.contains("is outside the app")).collect();
    assert_eq!(matching, vec!["site-5.example is outside the app"]);
    let open = h.by_role("button", "Open in browser").expect("Open in browser");
    h.click_node(&open);
    assert_eq!(*port.open_in_browser_calls.borrow(), vec!["https://site-5.example/".to_owned()]);
}

/// ts: when main says the frame landed on a blocked page, it goes back to the page's last in-app path
#[test]
fn when_main_says_blocked_page_it_goes_back_to_last_in_app_path() {
    let f = app_frame("app-restore-path");
    let (mut h, port) = mount_live(f.clone());
    h.update(|s, _| s.set_entered(true));
    let start = h.state().iframe().expect("iframe").src;
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");

    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
        });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, start);

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/pricing/annual" })),
        );
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore {
            frame_id: f.id.clone(),
            mount_token: "z".repeat(16),
        });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, start, "another mount's notice changes nothing");

    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore { frame_id: f.id.clone(), mount_token: tok });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing/annual"));
}

/// ts: a frame nobody has entered is put back once; its next way out stops it, however long after, until Reload
#[test]
fn unentered_frame_is_put_back_once_next_way_out_stops_it_until_reload() {
    let f = app_frame("app-unentered-restore");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let restore = |h: &mut Harness<AppFrameState>| {
        let fid = f.id.clone();
        let t = tok.clone();
        h.update(|s, _| s.receive_main_event(DesignAppFrameEvent::NavigationRestore { frame_id: fid, mount_token: t }));
    };

    restore(&mut h);
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"));
    h.update(|s, _| {
        s.observe_iframe_navigation(format!("{ORIGIN}/untouched"));
        s.advance_ms(60_000);
    });
    restore(&mut h);
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/untouched"));
    assert!(all_texts(&h).iter().any(|t| t == "This page leads outside the app."));

    let reload = h.by_role("button", "Reload").expect("Reload");
    h.click_node(&reload);
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"));
    assert!(!all_texts(&h).iter().any(|t| t == "This page leads outside the app."));

    restore(&mut h);
    assert!(!all_texts(&h).iter().any(|t| t == "This page leads outside the app."));
    restore(&mut h);
    assert!(all_texts(&h).iter().any(|t| t == "This page leads outside the app."));
}

/// ts: an entered frame gets three restores; after a path, the next goes to the route whatever the page says; a fourth leaves the frame and stops
#[test]
fn entered_frame_gets_three_restores_after_path_goes_to_route_fourth_leaves_and_stops() {
    let f = app_frame("app-entered-restore");
    let (mut h, port) = mount_live(f.clone());
    h.update(|s, _| s.set_entered(true));
    assert!(!h.state().iframe().expect("iframe").inert);
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/sso" })),
        );
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
        });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/sso"), "first, the page it was on");

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/sso" })),
        );
        s.advance_ms(2_000);
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
        });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"), "then the frame's route");

    h.update(|s, _| {
        s.advance_ms(2_000);
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore {
            frame_id: f.id.clone(),
            mount_token: tok.clone(),
        });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"));
    assert_eq!(port.left_events.borrow().len(), 0);

    h.update(|s, _| {
        s.observe_iframe_navigation(format!("{ORIGIN}/untouched"));
        s.advance_ms(2_000);
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore { frame_id: f.id.clone(), mount_token: tok });
    });
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/untouched"), "no fourth reload");
    assert!(all_texts(&h).iter().any(|t| t == "This page leads outside the app."));
    assert!(!port.left_events.borrow().is_empty(), "the frame is left");
    assert!(h.state().iframe().expect("iframe").inert, "and goes inert behind the card");
    h.update(|s, _| s.double_click());
    assert_eq!(port.entered_events.borrow().len(), 0, "a stuck frame can't be entered");
}

/// ts: an entered frame that stays up a while between ways out gets its restores back
#[test]
fn entered_frame_staying_up_between_ways_out_gets_restores_back() {
    let f = app_frame("app-stay-restore");
    let (mut h, port) = mount_live(f.clone());
    h.update(|s, _| s.set_entered(true));
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    for _ in 0..6 {
        h.update(|s, _| {
            s.observe_iframe_navigation(format!("{ORIGIN}/elsewhere"));
            s.advance_ms(20_000);
            s.receive_main_event(DesignAppFrameEvent::NavigationRestore {
                frame_id: f.id.clone(),
                mount_token: tok.clone(),
            });
        });
        assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"));
    }
    assert!(!all_texts(&h).iter().any(|t| t == "This page leads outside the app."));
}

/// ts: Reload clears the stuck state at once: a way out in the same moment is put back
#[test]
fn reload_clears_stuck_state_at_once_way_out_same_moment_is_put_back() {
    let f = app_frame("app-reload-sync");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let ev = DesignAppFrameEvent::NavigationRestore { frame_id: f.id.clone(), mount_token: tok };
    h.update(|s, _| {
        s.receive_main_event(ev.clone());
        s.receive_main_event(ev.clone());
    });
    assert!(h.by_role("button", "Reload").is_some());
    h.update(|s, _| {
        s.reload();
        s.observe_iframe_navigation(format!("{ORIGIN}/untouched"));
        s.receive_main_event(ev);
    });
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"));
}

/// ts: 3b: a route change drops the old route's path, error and stuck state, and frames the new route
#[test]
fn route_change_drops_old_path_error_and_stuck_state_and_frames_new_route() {
    let f = app_frame("app-route-change");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/pricing?tab=2" })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "/pricing?tab=2"));
    let ev = DesignAppFrameEvent::NavigationRestore { frame_id: f.id.clone(), mount_token: tok };
    h.update(|s, _| {
        s.receive_main_event(ev.clone());
        s.receive_main_event(ev.clone());
    });
    assert!(all_texts(&h).iter().any(|t| t == "This page leads outside the app."));

    h.update(|s, _| s.set_route("/about", Some("/about")));
    assert!(!all_texts(&h).iter().any(|t| t == "/pricing?tab=2"));
    assert!(h.by_role("button", "Error").is_none());
    assert!(!all_texts(&h).iter().any(|t| t == "This page leads outside the app."));
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/about"));
    h.update(|s, _| s.receive_main_event(ev));
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/about"));
    assert!(!all_texts(&h).iter().any(|t| t == "This page leads outside the app."));
}

// ── The page's bridge: untrusted and bounded ──

/// ts: a page's first message is heard from the moment its frame is in the page
#[test]
fn pages_first_message_is_heard_from_moment_frame_is_in_page() {
    let (mut h, _) = mount_live(app_frame("app-first-msg"));
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/pricing?tab=2" })),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "/pricing?tab=2"));
}

/// ts: the in-app path comes only from this frame's own page, and an error label opens the escaped message
#[test]
fn in_app_path_comes_only_from_own_page_and_error_label_opens_escaped_message() {
    let (mut h, _) = mount_live(app_frame("app-own-page"));
    let guest = h.state().iframe_window_id().expect("guest");
    let elsewhere = json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/elsewhere" }));
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest + 10), elsewhere.clone());
        s.receive_bridge_message("http://127.0.0.1:9999", Some(guest), elsewhere);
    });
    assert!(!all_texts(&h).iter().any(|t| t == "/elsewhere"));
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:route", "path": "/pricing/annual" })),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "/pricing/annual"));

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(
                serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom \u{202E} here" }),
            ),
        );
    });
    assert!(h.by_role("group", "Error in this page").is_some());
    assert!(all_texts(&h).iter().any(|t| t == "Boom here"));
    let show_page = h.by_role("button", "Show page").expect("Show page");
    h.click_node(&show_page);
    assert!(h.by_role("group", "Error in this page").is_none());

    let err_label = h.by_role("button", "Error").expect("Error label");
    let key = err_label.info.key.clone().expect("error label key");
    h.focus(&key);
    assert_eq!(h.focused().as_deref(), Some(key.as_str()));
    h.click_node(&err_label);
    assert!(h.by_role("group", "Error in this page").is_some());
}

/// ts: a flood of bridge messages is cut to 60 a second
#[test]
fn flood_of_bridge_messages_is_cut_to_60_a_second() {
    let (mut h, _) = mount_live(app_frame("app-flood-1"));
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        for idx in 1..=200 {
            s.receive_bridge_message(
                ORIGIN,
                Some(guest),
                json_val(serde_json::json!({ "type": "aiden-app:route", "path": format!("/p/{idx}") })),
            );
        }
    });
    assert!(all_texts(&h).iter().any(|t| t == "/p/60"));
}

/// ts: a flood's messages past the 60 a second are dropped before their data is read, so a page can't make the canvas unpack them (S326)
#[test]
fn floods_messages_past_60_a_second_are_dropped_before_data_is_read() {
    let (mut h, _) = mount_live(app_frame("app-flood-2"));
    let guest = h.state().iframe_window_id().expect("guest");
    let mut reads = 0usize;
    h.update(|s, _| {
        for idx in 1..=200 {
            s.receive_bridge_message_lazy(ORIGIN, Some(guest), || {
                reads += 1;
                json_val(serde_json::json!({ "type": "aiden-app:route", "path": format!("/p/{idx}") }))
            });
        }
    });
    assert_eq!(reads, 60);
    assert!(all_texts(&h).iter().any(|t| t == "/p/60"));
}

/// ts: hot updates in a burst take one picture
#[test]
fn hot_updates_in_a_burst_take_one_picture() {
    let (mut h, port) = mount_live(app_frame("app-hmr-burst"));
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.on_iframe_load();
        for _ in 0..10 {
            s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        }
        s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 150);
    });
    assert_eq!(port.capture_calls.borrow().len(), 1);
}

/// ts: the Dark switch reaches this frame's page only, on its own origin
#[test]
fn dark_switch_reaches_this_frames_page_only_on_its_own_origin() {
    let (mut h, port) = mount_live(app_frame("app-dark"));
    h.update(|s, _| {
        s.on_iframe_load();
        s.set_color_scheme(Some(DesignColorScheme::Dark));
    });
    assert_eq!(
        *port.posted_commands.borrow(),
        vec![(json_val(serde_json::json!({ "type": "aiden-app:set-scheme", "dark": true })), ORIGIN.to_owned())]
    );
}

// ── Leaving: stopped app, retiring, new mount ──

/// ts: an app that stopped while live doesn't come back as an iframe when the frame then leaves the live set
#[test]
fn stopped_app_doesnt_come_back_as_iframe_when_leaving_live_set() {
    let (mut h, port) = mount_live(app_frame("app-stop-retire"));
    let mut stopped = app_status(DesignAppPhase::Stopped);
    stopped.revision = 9;
    h.update(|s, _| {
        s.on_iframe_load();
        s.set_apps_snapshot(snapshot_of(vec![stopped]));
    });
    assert!(all_texts(&h).iter().any(|t| t == "Not running"));
    assert_eq!(h.state().iframe(), None);
    h.update(|s, _| s.set_live(false));
    assert_eq!(h.state().iframe(), None, "no iframe for a used token on a dead origin");
    assert_eq!(port.mount_requests.borrow().len(), 1);
}

/// ts: a picture that was due when the app stopped isn't taken of the card that replaced the page
#[test]
fn picture_due_when_app_stopped_isnt_taken_of_card_replacing_page() {
    let (mut h, port) = mount_live(app_frame("app-stop-cap"));
    let guest = h.state().iframe_window_id().expect("guest");
    let mut stopped = app_status(DesignAppPhase::Stopped);
    stopped.revision = 9;
    h.update(|s, _| {
        s.on_iframe_load();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.set_apps_snapshot(snapshot_of(vec![stopped]));
        s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 150);
    });
    assert_eq!(port.capture_calls.borrow().len(), 0);
}

/// ts: a new mount's blocked label doesn't list the dialogs an earlier mount suppressed
#[test]
fn new_mounts_blocked_label_doesnt_list_earlier_mounts_suppressed_dialogs() {
    let f = app_frame("app-new-mount-dialogs");
    let (mut h, port) = mount_live(f.clone());
    let tok1 = port.mount_requests.borrow()[0].mount_token.clone();
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::DialogSuppressed {
            frame_id: f.id.clone(),
            mount_token: tok1,
            dialog: AppFrameDialogKind::Alert,
        });
    });
    assert!(h.by_role("button", "Dialogs off").is_some());

    let mut a2 = app_status(DesignAppPhase::Running);
    a2.origin = Some("http://127.0.0.1:5174".to_owned());
    a2.port = Some(5174);
    a2.revision = 9;
    h.update(|s, _| {
        s.set_apps_snapshot(snapshot_of(vec![a2]));
        let tok2 = port.mount_requests.borrow()[1].mount_token.clone();
        s.resolve_mount(
            &tok2,
            DesignAppFrameMountResult::Ok { origin: "http://127.0.0.1:5174".to_owned(), card_path: None },
        );
    });
    assert!(h.by_role("button", "Dialogs off").is_none());

    let tok2 = port.mount_requests.borrow()[1].mount_token.clone();
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::Blocked {
            frame_id: f.id.clone(),
            mount_token: tok2,
            count: 1,
            hosts: vec!["example.com".to_owned()],
        });
    });
    let btn = h.by_role("button", "1 blocked").expect("1 blocked");
    h.click_node(&btn);
    assert!(!all_texts(&h).join(" ").contains("Dialogs are turned off"));
}

/// ts: double-clicking the blocked label, the error card or the Error label doesn't enter the frame
#[test]
fn double_clicking_blocked_label_error_card_or_error_label_doesnt_enter_frame() {
    let f = app_frame("app-no-enter-chrome");
    let (mut h, port) = mount_live(f.clone());
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::Blocked {
            frame_id: f.id.clone(),
            mount_token: tok,
            count: 1,
            hosts: vec!["example.com".to_owned()],
        });
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
    });
    assert!(h.by_role("button", "1 blocked").is_some());
    assert!(h.by_role("group", "Error in this page").is_some());
    // While error card is up, double-clicking the frame doesn't enter
    h.update(|s, _| s.double_click());
    assert_eq!(port.entered_events.borrow().len(), 0);
    // Hiding the card shows the Error label; clicking Error label doesn't enter
    let show_page = h.by_role("button", "Show page").expect("Show page");
    h.click_node(&show_page);
    let err_label = h.by_role("button", "Error").expect("Error label");
    h.click_node(&err_label);
    assert_eq!(port.entered_events.borrow().len(), 0);
}

/// ts: a stopped app frame can't be entered by double-click
#[test]
fn stopped_app_frame_cant_be_entered_by_double_click() {
    let (s, port) = make_app(
        app_frame("app-stopped-enter"),
        true,
        true,
        Some(snapshot_of(vec![app_status(DesignAppPhase::Stopped)])),
    );
    let mut h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "Not running"));
    h.update(|s, _| s.double_click());
    assert_eq!(port.entered_events.borrow().len(), 0);
}

/// ts: the Dark switch pressed before the page has loaded reaches it once it has
#[test]
fn dark_switch_pressed_before_load_reaches_page_once_loaded() {
    let (mut h, port) = mount_live(app_frame("app-dark-preload"));
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.set_color_scheme(Some(DesignColorScheme::Dark));
    });
    assert_eq!(port.posted_commands.borrow().len(), 0, "nothing goes to a page that hasn't loaded");
    h.update(|s, _| s.on_iframe_load());
    assert_eq!(
        *port.posted_commands.borrow(),
        vec![(json_val(serde_json::json!({ "type": "aiden-app:set-scheme", "dark": true })), ORIGIN.to_owned())]
    );
}

/// ts: an app frame draws the layout guide set on it
#[test]
fn app_frame_draws_layout_guide_set_on_it() {
    let mut f = app_frame("app-guide");
    f.guide = Some(DesignGuide::Columns12);
    let (h, _) = mount_live(f);
    assert!(h.by_key("design-guide-app-guide-columns-12").is_some());
    let cols = (0..12).filter(|i| h.by_key(&format!("design-guide-col-app-guide-{i}")).is_some()).count();
    assert_eq!(cols, 12);
}

/// ts: with live apps off, an app frame doesn't hold the focus guard: a page focus elsewhere is left alone
#[test]
fn with_live_apps_off_app_frame_doesnt_hold_focus_guard() {
    let s = AppFrameState::new(
        app_frame("app-off-guard"),
        false,
        true,
        Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])),
    );
    let mut h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "Live apps are off"));
    assert!(!h.state().shared.stores.focus_guard.borrow().is_active());
    h.update(|s, _| {
        let now = s.now_ms;
        let mut g = s.shared.stores.focus_guard.borrow_mut();
        g.focus_control("composer", false, false);
        g.focus_iframe("app-elsewhere", false, now);
        assert_eq!(g.active(), FocusTarget::AppIframe { frame_id: "app-elsewhere".to_owned(), entered: false });
    });
}

/// ts: an entered frame whose app restarts is left, and the new page mounts inert
#[test]
fn entered_frame_whose_app_restarts_is_left_and_new_page_mounts_inert() {
    let (mut h, port) = mount_live(app_frame("app-restart-inert"));
    h.update(|s, _| s.set_entered(true));
    assert!(!h.state().iframe().expect("first").inert);
    let first_inst = h.state().iframe().expect("first").instance_id;

    let mut a2 = app_status(DesignAppPhase::Running);
    a2.origin = Some("http://127.0.0.1:5174".to_owned());
    a2.port = Some(5174);
    a2.revision = 9;
    h.update(|s, _| {
        s.set_apps_snapshot(snapshot_of(vec![a2]));
        let tok2 = port.mount_requests.borrow()[1].mount_token.clone();
        s.resolve_mount(
            &tok2,
            DesignAppFrameMountResult::Ok { origin: "http://127.0.0.1:5174".to_owned(), card_path: None },
        );
    });
    let next = h.state().iframe().expect("restarted iframe");
    assert_ne!(next.instance_id, first_inst);
    assert!(next.inert, "the new page isn't entered");
    assert!(!port.left_events.borrow().is_empty(), "the canvas is told to leave");
}

/// ts: a frame entered while its app isn't running is left at once
#[test]
fn frame_entered_while_app_isnt_running_is_left_at_once() {
    let (mut s, port) = make_app(
        app_frame("app-enter-stopped"),
        true,
        true,
        Some(snapshot_of(vec![app_status(DesignAppPhase::Stopped)])),
    );
    s.set_entered(true);
    let h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "Not running"));
    assert!(!port.left_events.borrow().is_empty());
}

// ── Frame actions, 3b, 3c ──

/// ts: an app frame's actions are the Dark switch and Download as PNG or PDF, with no full window
#[test]
fn app_frames_actions_are_dark_switch_and_download_png_or_pdf_with_no_full_window() {
    let (mut s, port) =
        make_app(app_frame("app-actions"), false, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.show_frame_actions = true;
    let mut h = mount_app(s);
    assert!(h.all_by_role("button").iter().all(|b| !b.name().unwrap_or_default().contains("full window")));
    let dark_btn = h.by_role("button", "Show Pricing dark").expect("Dark button");
    h.click_node(&dark_btn);
    assert_eq!(*port.color_scheme_patches.borrow(), vec![Some(DesignColorScheme::Dark)]);

    let dl = h.by_role("button", "Download Pricing").expect("Download button");
    h.click_node(&dl);
    let items: Vec<String> =
        h.all_by_role("menuitem").into_iter().filter_map(|m| m.name().map(str::to_owned)).collect();
    assert_eq!(items, vec!["PNG image", "PDF"]);
    assert!(!all_texts(&h).iter().any(|t| t == "PDF paper"));
}

/// ts: 3b: a variant's label shows after the title in the frame's header
#[test]
fn variants_label_shows_after_title_in_frames_header() {
    let mut f = app_frame("app-variant");
    f.title = "Pricing v2".to_owned();
    f.label = Some("Calm".to_owned());
    let (h, _) = mount_live(f);
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "Pricing v2"));
    assert!(texts.iter().any(|t| t == "Calm"));
}

/// ts: 3c flag on: an app frame has edge and corner resize controls, each naming its own side
#[test]
fn flag_on_app_frame_has_edge_and_corner_resize_controls_each_naming_own_side() {
    let f = app_frame("app-resize-on");
    let (mut s, port) = make_app(f.clone(), true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.selected = true;
    s.show_node_chrome = true;
    let mut h = mount_app(s);
    for name in
        ["line-top", "line-right", "line-bottom", "line-left", "handle-tl", "handle-tr", "handle-bl", "handle-br"]
    {
        assert!(h.click(&format!("app-frame-app-resize-on-resize-{name}")), "clicked {name}");
    }
    let starts = port.resize_starts.borrow();
    assert_eq!(starts.len(), 8);
    assert!(starts.iter().all(|(id, _)| id == &f.id));
    let edge_modes: Vec<AppResizeMode> = starts[..4].iter().map(|(_, m)| *m).collect();
    assert_eq!(edge_modes, vec![AppResizeMode::Top, AppResizeMode::Right, AppResizeMode::Bottom, AppResizeMode::Left]);
    assert_eq!(starts[4..].iter().map(|(_, m)| *m).collect::<Vec<_>>(), vec![AppResizeMode::Corner; 4]);
}

/// ts: 3c flag off: one aspect-locked resizer, as today, that reports no side
#[test]
fn flag_off_one_aspect_locked_resizer_reports_no_side() {
    let (mut s, port) = make_app(
        app_frame("app-resize-off"),
        false,
        true,
        Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])),
    );
    s.selected = true;
    s.show_node_chrome = true;
    let mut h = mount_app(s);
    for idx in 0..8 {
        assert!(h.click(&format!("app-frame-app-resize-off-aspect-resize-{idx}")));
    }
    assert!(port.resize_starts.borrow().is_empty());
}

/// ts: 3c: breakpoints from an earlier route are forgotten
#[test]
fn breakpoints_from_earlier_route_are_forgotten() {
    let f = app_frame("app-bp");
    let (mut s, port) = make_app(f, true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.show_ruler = true;
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    s.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let mut h = mount_app(s);
    let guest = h.state().iframe_window_id().expect("guest");

    h.update(|s, _| {
        s.on_iframe_load();
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:breakpoints", "widths": [640, 768, 1024] })),
        );
    });
    assert_eq!(h.by_role("status", "Breakpoints").and_then(|n| n.info.text), Some("640,768,1024".to_owned()));

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest + 9),
            json_val(serde_json::json!({ "type": "aiden-app:breakpoints", "widths": [500] })),
        );
    });
    assert_eq!(h.by_role("status", "Breakpoints").and_then(|n| n.info.text), Some("640,768,1024".to_owned()));

    h.update(|s, _| s.set_route("/about", None));
    assert_eq!(h.by_role("status", "Breakpoints").and_then(|n| n.info.text), Some(String::new()));
}

/// ts: 3c: the end of a resize announces the final size once
#[test]
fn end_of_resize_announces_final_size_once() {
    let f = app_frame("app-resize-say");
    let mut s = AppFrameState::new(f.clone(), true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.show_node_chrome = true;
    let mut h = mount_app(s);
    assert_eq!(h.state().resize_announcement, "");

    h.update(|s, _| s.set_active_resize(Some((f.id.clone(), AppResizeMode::Right))));
    h.update(|s, _| {
        s.frame.viewport = Some(AppViewport { width: 1180, height: 800 });
        s.frame.w = 590.0;
        s.reconcile();
    });
    assert_eq!(h.state().resize_announcement, "", "nothing is said during the drag");

    h.update(|s, _| s.set_active_resize(None));
    assert_eq!(h.state().resize_announcement, "Viewport 1180 by 800");

    h.update(|s, _| s.set_active_resize(Some(("other".to_owned(), AppResizeMode::Right))));
    assert_eq!(h.state().resize_announcement, "Viewport 1180 by 800");
}

/// ts: 3c: with design live on, the device button names the size and the size text isn't shown twice
#[test]
fn with_design_live_on_device_button_names_size_and_size_text_not_shown_twice() {
    let mut f = app_frame("app-dev-btn");
    f.viewport = Some(AppViewport { width: 1180, height: 800 });
    f.w = 590.0;
    let mut s = AppFrameState::new(f, true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.show_node_chrome = true;
    let h = mount_app(s);
    assert!(h.by_role("button", "Viewport, 1180 by 800").is_some());
    assert_eq!(all_texts(&h).into_iter().filter(|t| t == "1180 × 800").count(), 1);
}

/// ts: 3c flag off: no device button, and the size text stays
#[test]
fn flag_off_no_device_button_and_size_text_stays() {
    let mut f = app_frame("app-dev-off");
    f.viewport = Some(AppViewport { width: 1180, height: 800 });
    f.w = 590.0;
    let mut s = AppFrameState::new(f, false, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.show_node_chrome = true;
    let h = mount_app(s);
    assert!(h.all_by_role("button").iter().all(|b| !b.name().unwrap_or_default().starts_with("Viewport")));
    assert!(all_texts(&h).iter().any(|t| t == "1180 × 800"));
}

/// ts: 3c: on a narrow frame every header action stays reachable, Dark and Download through More
#[test]
fn on_narrow_frame_every_header_action_stays_reachable_dark_and_download_through_more() {
    let mut f = app_frame("app-narrow");
    f.viewport = Some(AppViewport { width: 390, height: 844 });
    f.scale = Some(0.25);
    f.w = 98.0;
    f.h = 247.0;
    let mut s = AppFrameState::new(f, true, true, Some(snapshot_of(vec![app_status(DesignAppPhase::Running)])));
    s.show_node_chrome = true;
    let mut h = mount_app(s);
    let device = h.by_role("button", "Viewport, iPhone, 390 by 844").expect("device button");
    let more = h.by_role("button", "More actions for Pricing").expect("more button");
    assert_eq!(device.info.text.as_deref().unwrap_or(""), "", "an icon only");
    let header_actions = h.by_key("app-frame-app-narrow-header-actions").expect("header actions");
    let prefix = format!("{}/", header_actions.info.path);
    let header_buttons: Vec<String> = h
        .all_by_role("button")
        .into_iter()
        .filter(|b| b.info.path.starts_with(&prefix))
        .filter_map(|b| b.name().map(str::to_owned))
        .collect();
    assert_eq!(header_buttons, vec!["Viewport, iPhone, 390 by 844", "More actions for Pricing"]);

    h.click_node(&more);
    assert!(h.by_role("menuitemcheckbox", "Dark").is_some());
    assert!(h.by_role("menuitem", "Download").is_some());
}

// ── 4a: the page's inspect replies reach the canvas's probe ──

/// ts: 4a: an inspected reply from the page reaches the probe; one from another window or origin doesn't
#[test]
fn inspected_reply_from_page_reaches_probe_other_window_or_origin_doesnt() {
    let f = app_frame("app-probe-1");
    let (mut h, port) = mount_live(f.clone());
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    });
    assert_eq!(h.state().shared.stores.probes.borrow().frame_probe(&f.id).map(|p| p.kind), Some(FrameProbeKind::App));

    let mut req1 = None;
    h.update(|s, _| {
        req1 = s.request_inspect(InspectCommand::InspectRoot { request_id: "r1".to_owned() }, 1000);
    });
    let req1 = req1.expect("req1 started");
    assert_eq!(
        port.posted_commands.borrow().last(),
        Some(&(
            json_val(serde_json::json!({ "type": "aiden-app:inspect-root", "requestId": "r1" })),
            ORIGIN.to_owned()
        ))
    );

    let raw = serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(&raw_inspected())).expect("json");
    let reply = json_val(serde_json::json!({ "type": "aiden-app:inspected", "requestId": "r1", "element": raw }));
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest + 99), reply.clone());
        s.receive_bridge_message("http://127.0.0.1:9999", Some(guest), reply.clone());
        s.receive_bridge_message(ORIGIN, Some(guest), reply);
    });
    let got = h.state().shared.stores.probes.borrow().request_state(req1);
    match got {
        RequestResolution::Resolved(Some(inner)) => match *inner {
            FrameReply::App(AppBridgeMessage::Inspect(InspectReply::Inspected { element, .. })) => {
                assert_eq!(element.as_deref().map(|e| e.selector.as_str()), Some("#main > section:nth-of-type(2)"));
            }
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected resolution: {other:?}"),
    }

    let reply2 = json_val(serde_json::json!({ "type": "aiden-app:inspected", "requestId": "r2", "element": raw }));
    let mut req2 = None;
    h.update(|s, _| {
        req2 = s.request_inspect(InspectCommand::InspectRoot { request_id: "r2".to_owned() }, 1000);
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.receive_bridge_message(ORIGIN, Some(guest), reply2);
    });
    let req2 = req2.expect("req2 started");
    assert_eq!(h.state().shared.stores.probes.borrow().request_state(req2), RequestResolution::Resolved(None));
}

/// ts: 4a: the frame's scroll reaches the probe, and its page and screen points use the frame's scale
#[test]
fn frames_scroll_reaches_probe_and_page_and_screen_points_use_frames_scale() {
    let f = app_frame("app-probe-scroll");
    let (mut h, _) = mount_live(f.clone());
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.content_rect = Some(ScreenRect { x: 100.0, y: 50.0, width: 640.0, height: 400.0 });
        s.reconcile();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:scroll", "x": 0, "y": 300 })),
        );
    });
    let scroll = h.state().shared.stores.probes.borrow().frame_scroll(&f.id);
    assert_eq!((scroll.x, scroll.y), (0.0, 300.0));
    let probe = h.state().shared.stores.probes.borrow().frame_probe(&f.id).cloned().expect("probe");
    assert_eq!((probe.page_point)(110.0, 60.0), Some([20.0, 20.0]));
    assert_eq!((probe.page_point)(90.0, 60.0), None, "left of the page");
    let rect = (probe.screen_rect)(DesignRect { x: 40.0, y: 400.0, w: 200.0, h: 100.0 }).expect("screen rect");
    assert_eq!([rect.x, rect.y, rect.width, rect.height], [120.0, 100.0, 100.0, 50.0]);
}

// ── Phase 4b: save signals and updated dot ──

/// ts: 4b: hmr and a reload's ready are save signals, a mount's first ready isn't, and errors go to the feedback store
#[test]
fn hmr_and_reloads_ready_are_save_signals_mounts_first_ready_isnt_and_errors_go_to_feedback_store() {
    let f = app_frame("app-signals");
    let (mut h, _) = mount_live(f.clone());
    let signals = Rc::new(RefCell::new(Vec::<(String, f64)>::new()));
    let sig_clone = Rc::clone(&signals);
    let _sub = h.state().shared.stores.feedback.borrow_mut().on_frame_signal(move |fid, at| {
        sig_clone.borrow_mut().push((fid.to_owned(), at));
    });
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    });
    assert_eq!(signals.borrow().len(), 0, "first ready of this mount");

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    });
    assert_eq!(signals.borrow().len(), 2);

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "src/App.tsx", "line": 4 }
            })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Later" })),
        );
    });
    assert_eq!(
        h.state().shared.stores.feedback.borrow().frame_feedback(&f.id).error,
        Some(DesignAppFrameError::Page {
            kind: PageErrorKind::Error,
            message: "Boom".to_owned(),
            at: Some(DesignAppFrameErrorAt { path: "src/App.tsx".to_owned(), line: Some(4) }),
            more: 1,
        })
    );
}

/// ts: 4b: a new route's first ready on the same mount isn't a save signal
#[test]
fn new_routes_first_ready_on_same_mount_isnt_a_save_signal() {
    let f = app_frame("app-route-signal");
    let (mut h, _) = mount_live(f);
    let signals = Rc::new(RefCell::new(Vec::<(String, f64)>::new()));
    let sig_clone = Rc::clone(&signals);
    let _sub = h.state().shared.stores.feedback.borrow_mut().on_frame_signal(move |fid, at| {
        sig_clone.borrow_mut().push((fid.to_owned(), at));
    });
    let inst = h.state().iframe().expect("iframe").instance_id;
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.set_route("/about", None);
    });
    assert_eq!(h.state().iframe().expect("same mount").instance_id, inst);
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    });
    assert_eq!(signals.borrow().len(), 0, "a route change is not a save");
}

/// ts: 4b: an updated frame has a dot with the hidden text Updated before its title
#[test]
fn updated_frame_has_dot_with_hidden_text_updated_before_title() {
    let f = app_frame("app-dot");
    let (mut h, _) = mount_live(f.clone());
    assert!(h.by_key("app-frame-app-dot-updated-dot").is_none());
    h.update(|s, _| s.shared.stores.feedback.borrow_mut().mark_frame_updated(&f.id, 1000));
    assert!(h.by_key("app-frame-app-dot-updated-dot").is_some());
    assert_eq!(subtree_texts(&h, "app-frame-app-dot-updated-dot"), vec!["Updated"]);
}

/// ts: 4b: the dot clears after 1 s at least half in view with the window focused, and not while the canvas is inert or the window is blurred
#[test]
fn dot_clears_after_1s_half_in_view_focused_and_not_while_inert_or_blurred() {
    let f = app_frame("app-dot-clear");
    let (mut h, _) = mount_live(f.clone());
    h.update(|s, _| {
        s.content_rect = Some(ScreenRect { x: 0.0, y: 0.0, width: 400.0, height: 300.0 });
        s.window_focused = false;
        s.shared.stores.feedback.borrow_mut().mark_frame_updated(&f.id, 1000);
        for _ in 0..6 {
            s.advance_ms(400);
        }
    });
    assert!(h.state().shared.stores.feedback.borrow().frame_feedback(&f.id).updated, "blurred");

    h.update(|s, _| {
        s.window_focused = true;
        s.canvas_inert = true;
        for _ in 0..6 {
            s.advance_ms(400);
        }
    });
    assert!(h.state().shared.stores.feedback.borrow().frame_feedback(&f.id).updated, "inert");

    h.update(|s, _| {
        s.canvas_inert = false;
        s.advance_ms(200);
        s.advance_ms(1000);
    });
    assert!(!h.state().shared.stores.feedback.borrow().frame_feedback(&f.id).updated);
    assert!(h.by_key("app-frame-app-dot-clear-updated-dot").is_none());
}

// ── Phase 4b: error frames and Fix with Aiden ──

/// ts: 4b: a page error shows the card over the last picture with the message at once, +2 more a moment after two more errors (S327), and the first message kept
#[test]
fn page_error_shows_card_at_once_plus_2_more_after_repeat_flush_and_keeps_first_message() {
    let (mut h, _) = erroring_frame("app-err-more");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "First" })),
        );
    });
    assert!(h.by_role("group", "Error in this page").is_some());
    assert!(all_texts(&h).iter().any(|t| t == "First"));

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Second" })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Third" })),
        );
        s.advance_ms(300);
    });
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "First"));
    assert!(texts.iter().any(|t| t == "+2 more"));
    assert!(!texts.iter().any(|t| t == "Third"));
    assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,SNAP"));
}

/// ts: 4b: an hmr with no error after it clears the card 500 ms later; an error within those 500 ms replaces it and resets more
#[test]
fn hmr_clears_card_after_500ms_and_error_within_500ms_replaces_it_and_resets_more() {
    let (mut h, _) = erroring_frame("app-err-hmr");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Old" })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Old again" })),
        );
        s.advance_ms(300);
    });
    assert!(all_texts(&h).iter().any(|t| t == "+1 more"));

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(200);
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "New" })),
        );
    });
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "New"));
    assert!(!texts.iter().any(|t| t.ends_with("more")));

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(300);
    });
    assert!(h.by_role("group", "Error in this page").is_some(), "not yet");
    h.update(|s, _| s.advance_ms(350));
    assert!(h.by_role("group", "Error in this page").is_none());
}

/// ts: 4b: a load-failed -102 shows The page didn't load with its fixed sentence, Reload reloads, and the next ready clears it
#[test]
fn load_failed_102_shows_fixed_sentence_reload_reloads_and_next_ready_clears() {
    let (mut h, port) = erroring_frame("app-load-102");
    let fid = h.state().frame.id.clone();
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");

    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::LoadFailed {
            frame_id: fid,
            mount_token: tok,
            failure: AppFrameLoadFailure::Network { code: -102 },
        });
    });
    assert!(h.by_role("group", "The page didn't load").is_some());
    assert!(all_texts(&h).iter().any(|t| t == "The app's server refused the connection."));

    h.update(|s, _| s.observe_iframe_navigation("about:blank"));
    let reload = h.by_role("button", "Reload").expect("Reload");
    h.click_node(&reload);
    assert_eq!(h.state().iframe().expect("iframe").src, format!("{ORIGIN}/pricing"));
    assert!(h.by_role("group", "The page didn't load").is_some(), "Reload alone doesn't clear it");

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    });
    assert!(h.by_role("group", "The page didn't load").is_none());
}

/// ts: 4b: a load-failed that main sends the moment the iframe is in the page still shows its card
#[test]
fn load_failed_sent_as_iframe_mounts_still_shows_card() {
    let (mut h, port) = mount_live(app_frame("app-load-early"));
    let fid = h.state().frame.id.clone();
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::LoadFailed {
            frame_id: fid,
            mount_token: tok,
            failure: AppFrameLoadFailure::Network { code: -102 },
        });
    });
    assert!(h.by_role("group", "The page didn't load").is_some());
}

/// ts: 4b: while the card covers the page, none of the page shows through; Show page shows it again
#[test]
fn while_card_covers_page_iframe_is_hidden_and_show_page_shows_it_again() {
    let (mut h, _) = erroring_frame("app-hide-iframe");
    let inst = h.state().iframe().expect("iframe").instance_id;
    let guest = h.state().iframe_window_id().expect("guest");
    assert!(!h.state().iframe().expect("iframe").hidden_visibility);

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
    });
    let covered = h.state().iframe().expect("still mounted");
    assert!(covered.hidden_visibility, "the page stays mounted under the card, unseen");
    assert_eq!(covered.instance_id, inst, "still the same mount");

    let show = h.by_role("button", "Show page").expect("Show page");
    h.click_node(&show);
    assert!(!h.state().iframe().expect("visible again").hidden_visibility);
}

/// ts: 4b: an http 500 card isn't cleared by an hmr or a load, only a ready, and no picture is taken for that load
#[test]
fn http_500_card_not_cleared_by_hmr_or_load_only_ready_and_no_picture_taken() {
    let (mut h, port) = erroring_frame("app-http-500");
    let fid = h.state().frame.id.clone();
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::LoadFailed {
            frame_id: fid,
            mount_token: tok,
            failure: AppFrameLoadFailure::Http { status: 500 },
        });
    });
    assert!(all_texts(&h).iter().any(|t| t == "The app answered 500 for /pricing."));
    h.update(|s, _| {
        s.on_iframe_load();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(700);
    });
    assert!(h.by_role("group", "The page didn't load").is_some());
    assert_eq!(port.capture_calls.borrow().len(), 0);

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    });
    assert!(h.by_role("group", "The page didn't load").is_none());
}

/// ts: 4b: a frame retired from the live set while it shows an error card keeps its last good picture (N1)
#[test]
fn frame_retired_while_showing_error_card_keeps_last_good_picture() {
    let (mut h, port) = erroring_frame("app-retire-err");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
        s.on_iframe_load();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.advance_ms(100);
        s.set_live(false);
        s.advance_ms(600);
    });
    assert_eq!(port.capture_calls.borrow().len(), 0, "no picture of the card or broken page");
    assert_eq!(h.state().iframe(), None);
    assert_eq!(h.state().displayed_snapshot().as_deref(), Some("data:image/png;base64,SNAP"));
}

/// ts: 4b: a reload's load paired with the previous document's ready takes no picture (N1)
#[test]
fn reloads_load_paired_with_previous_documents_ready_takes_no_picture() {
    let (mut h, port) = erroring_frame("app-n1-pair");
    let fid = h.state().frame.id.clone();
    let tok = port.mount_requests.borrow()[0].mount_token.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.on_iframe_load();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 150);
    });
    assert_eq!(port.capture_calls.borrow().len(), 1);

    h.update(|s, _| {
        s.receive_main_event(DesignAppFrameEvent::NavigationRestore { frame_id: fid, mount_token: tok });
        s.advance_ms(700);
        s.on_iframe_load();
        s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 150);
    });
    assert_eq!(port.capture_calls.borrow().len(), 1, "old document's ready doesn't pair with new load");

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.advance_ms(2200);
    });
    assert_eq!(port.capture_calls.borrow().len(), 2);
}

/// ts: 4b: while the card shows an hmr takes no picture; after it clears, the next load does
#[test]
fn while_card_shows_hmr_takes_no_picture_after_clear_next_load_does() {
    let (mut h, port) = erroring_frame("app-hmr-after-clear");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
        s.on_iframe_load();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(900);
    });
    assert!(h.by_role("group", "Error in this page").is_none(), "ready and hmr cleared it");
    assert_eq!(port.capture_calls.borrow().len(), 0);

    h.update(|s, _| {
        s.on_iframe_load();
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 150);
    });
    assert_eq!(port.capture_calls.borrow().len(), 1);
}

/// ts: 4b: a remount of the frame keeps its error, and a route change clears it
#[test]
fn remount_of_frame_keeps_its_error_and_route_change_clears_it() {
    let (mut h, _) = erroring_frame("app-remount-err");
    let f = h.state().frame.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Kept" })),
        );
        s.unmount();
    });
    let shared = h.state().shared.clone();
    let port2 = Rc::new(TestAppPort::default());
    let mut s2 = AppFrameState::with_shared_and_port(
        f.clone(),
        true,
        true,
        Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)]))),
        shared,
        false,
        port2.clone(),
    );
    let tok = port2.mount_requests.borrow()[0].mount_token.clone();
    s2.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let mut h2 = mount_app(s2);
    assert!(all_texts(&h2).iter().any(|t| t == "Kept"));

    h2.update(|s, _| s.set_route("/about", None));
    assert!(h2.by_role("group", "Error in this page").is_none());
    assert_eq!(h2.state().shared.stores.feedback.borrow().frame_feedback(&f.id).error, None);
}

/// ts: 4b: Show page hides the card for that error; the Error label reopens it; a new error shows it again
#[test]
fn show_page_hides_card_error_label_reopens_and_new_error_shows_again() {
    let (mut h, _) = erroring_frame("app-show-page-cycle");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "One" })),
        );
    });
    let show = h.by_role("button", "Show page").expect("Show page");
    h.click_node(&show);
    assert!(h.by_role("group", "Error in this page").is_none());

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "One more" })),
        );
    });
    assert!(h.by_role("group", "Error in this page").is_none(), "further error of same run stays hidden");

    let label = h.by_role("button", "Error").expect("Error label");
    h.click_node(&label);
    assert!(all_texts(&h).iter().any(|t| t == "+1 more"));

    let show2 = h.by_role("button", "Show page").expect("Show page");
    h.click_node(&show2);
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(650);
    });
    assert!(h.by_role("button", "Error").is_none(), "cleared");

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Two" })),
        );
    });
    assert!(all_texts(&h).iter().any(|t| t == "Two"));
}

/// ts: 4b: the card shows file:line only after main resolved it, and otherwise Source not found in the app's files.
#[test]
fn card_shows_file_line_only_after_main_resolved_it_otherwise_source_not_found() {
    let (mut h, port) = erroring_frame("app-src-ok");
    let fid = h.state().frame.id.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "src/Probe.tsx", "line": 12 }
            })),
        );
    });
    assert!(!all_texts(&h).iter().any(|t| t == "src/Probe.tsx:12"));
    assert!(!all_texts(&h).iter().any(|t| t == "Source not found in the app's files."));
    {
        let reqs = port.element_source_requests.borrow();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].frame_id, fid);
        assert_eq!(reqs[0].path, "src/Probe.tsx");
        assert_eq!(reqs[0].line, Some(12));
    }

    h.update(|s, _| s.resolve_element_source(Some(("src/Probe.tsx", Some(12)))));
    assert!(all_texts(&h).iter().any(|t| t == "src/Probe.tsx:12"));

    let (mut h2, _) = erroring_frame("app-src-none");
    let g2 = h2.state().iframe_window_id().expect("guest");
    h2.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(g2),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "src/Gone.tsx", "line": 3 }
            })),
        );
        s.resolve_element_source(None);
    });
    assert!(all_texts(&h2).iter().any(|t| t == "Source not found in the app's files."));
    assert!(!all_texts(&h2).join(" ").contains("src/Gone.tsx"));
}

/// ts: 4b: an at of .env never reaches elementSource
#[test]
fn an_at_of_dotenv_never_reaches_element_source() {
    let (mut h, port) = erroring_frame("app-dotenv");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": ".env", "line": 1 }
            })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "../../x.tsx", "line": 1 }
            })),
        );
    });
    assert!(h.by_role("group", "Error in this page").is_some());
    assert_eq!(port.element_source_requests.borrow().len(), 0);
    assert!(!all_texts(&h).join(" ").contains(".env"));
}

/// ts: 4b: Fix with Aiden adds one error chip, announces it and sends ask once; again says Already in your message and sends nothing
#[test]
fn fix_with_aiden_adds_one_error_chip_announces_and_sends_ask_once() {
    let (mut h, port) = erroring_frame("app-fix-chip");
    let fid = h.state().frame.id.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "src/App.tsx", "line": 4 }
            })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Again" })),
        );
        s.advance_ms(300);
        s.resolve_element_source(Some(("src/App.tsx", Some(4))));
    });
    assert!(all_texts(&h).iter().any(|t| t == "src/App.tsx:4"));
    let fix = h.by_role("button", "Fix with Aiden").expect("Fix with Aiden");
    h.click_node(&fix);
    let chips = peek_chips(&h.state().shared.stores.chips, "chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Error(e) => {
            assert_eq!(e.origin, ChipErrorOrigin::Page);
            assert_eq!(e.app_root, ".");
            assert_eq!(e.frame_id.as_deref(), Some(fid.as_str()));
            assert_eq!(e.frame_title.as_deref(), Some("Pricing"));
            assert_eq!(e.route.as_deref(), Some("/pricing"));
            assert_eq!(e.viewport, Some(AppViewport { width: 1280, height: 800 }));
            assert_eq!(e.look, Some(DesignColorScheme::Light));
            assert_eq!(e.message, "Boom");
            assert_eq!(e.source.as_deref(), Some("src/App.tsx:4"));
            assert_eq!(e.more, Some(1));
        }
        other => panic!("expected Error chip, got {other:?}"),
    }
    assert_eq!(h.state().said.trim(), "Added the error to your message");
    assert_eq!(*port.point_used_calls.borrow(), vec!["ask".to_owned()]);

    let fix2 = h.by_role("button", "Fix with Aiden").expect("Fix with Aiden");
    h.click_node(&fix2);
    assert_eq!(h.state().said.trim(), "Already in your message");
    assert_eq!(peek_chips(&h.state().shared.stores.chips, "chat-1").len(), 1);
    assert_eq!(*port.point_used_calls.borrow(), vec!["ask".to_owned()]);
}

/// ts: 4b: Copy writes the one-line reference
#[test]
fn copy_writes_the_one_line_reference() {
    let (mut h, port) = erroring_frame("app-copy");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "src/App.tsx", "line": 4 }
            })),
        );
        s.resolve_element_source(Some(("src/App.tsx", Some(4))));
    });
    let copy = h.by_role("button", "Copy").expect("Copy");
    h.click_node(&copy);
    assert_eq!(*port.clipboard_writes.borrow(), vec!["Boom · src/App.tsx:4 · /pricing".to_owned()]);
    assert_eq!(h.state().said.trim(), "Copied the error");
}

/// ts: 4b: a crash shows the server card instead of a page error, with the last output and Retry
#[test]
fn crash_shows_server_card_instead_of_page_error_with_last_output_and_retry() {
    let lines = log_lines(3, 40);
    let (mut h, port) = erroring_frame("app-crash");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Page boom" })),
        );
    });
    assert!(h.by_role("group", "Error in this page").is_some());

    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    crashed.since = 501;
    crashed.revision = 11;
    let joined = format!("{}\n", lines.join("\n"));
    h.update(|s, _| {
        s.set_apps_snapshot(snapshot_of(vec![crashed]));
        s.load_crash_logs(|_| {
            Some(DesignAppLogs {
                run: Some("r1".to_owned()),
                text: joined.clone(),
                from: 0,
                next: 200,
                end: 200,
                truncated: false,
            })
        });
    });
    assert!(h.by_role("group", "The app's dev server stopped").is_some());
    assert!(h.by_role("group", "Error in this page").is_none());
    assert!(all_texts(&h).iter().any(|t| t == "The app's dev server stopped (exit code 1)."));
    assert_eq!(subtree_texts(&h, ERROR_CARD_LOGS_KEY), lines);
    assert_eq!(h.state().said.trim(), "Error in Pricing");

    let retry = h.by_role("button", "Retry").expect("Retry");
    h.click_node(&retry);
    assert_eq!(*port.retry_calls.borrow(), vec![("chat-1".to_owned(), ".".to_owned())]);
}

/// ts: 4b: logs of 40 KiB are read once; logs of 200 KiB are read twice, the second from the last 16 KiB (S188)
#[test]
fn logs_of_40kib_read_once_logs_of_200kib_read_twice_from_last_16kib() {
    let small = log_lines(900, 40).join("\n");
    let mut crashed1 = app_status(DesignAppPhase::Crashed);
    crashed1.exit_code = Some(Some(1));
    crashed1.since = 601;
    let (mut s1, port1) = make_app(app_frame("app-logs-40k"), true, true, Some(snapshot_of(vec![crashed1])));
    s1.load_crash_logs(|_| {
        Some(DesignAppLogs {
            run: Some("r1".to_owned()),
            text: small.clone(),
            from: 0,
            next: small.len(),
            end: small.len(),
            truncated: false,
        })
    });
    let h1 = mount_app(s1);
    let shown1 = subtree_texts(&h1, ERROR_CARD_LOGS_KEY);
    assert_eq!(shown1.len(), 20);
    assert_eq!(shown1.last().map(String::as_str), Some(format!("line 899 {}", "x".repeat(40)).as_str()));
    assert_eq!(*port1.log_read_calls.borrow(), vec![DesignAppLogsQuery { after: 0, run: None }]);

    let tail = log_lines(40, 500);
    let tail_joined = tail.join("\n");
    let tail_slice = &tail_joined[tail_joined.len() - 16_384..];
    let mut crashed2 = app_status(DesignAppPhase::Crashed);
    crashed2.exit_code = Some(Some(1));
    crashed2.since = 602;
    let (mut s2, port2) = make_app(app_frame("app-logs-200k"), true, true, Some(snapshot_of(vec![crashed2])));
    s2.load_crash_logs(|req| {
        if req.after == 0 {
            Some(DesignAppLogs {
                run: Some("r2".to_owned()),
                text: "head\n".repeat(1000),
                from: 0,
                next: 65_536,
                end: 204_800,
                truncated: false,
            })
        } else {
            Some(DesignAppLogs {
                run: Some("r2".to_owned()),
                text: tail_slice.to_owned(),
                from: 188_416,
                next: 204_800,
                end: 204_800,
                truncated: false,
            })
        }
    });
    let h2 = mount_app(s2);
    assert_eq!(
        *port2.log_read_calls.borrow(),
        vec![
            DesignAppLogsQuery { after: 0, run: None },
            DesignAppLogsQuery { after: 204_800 - 16_384, run: Some("r2".to_owned()) }
        ]
    );
    let shown2 = subtree_texts(&h2, ERROR_CARD_LOGS_KEY);
    assert_eq!(shown2.last(), tail.last());
    assert!(!shown2.iter().any(|l| l == "head"));
}

/// ts: 4b: the server card's Fix with Aiden carries the cleaned last lines, and Copy puts them below the line
#[test]
fn server_cards_fix_with_aiden_carries_cleaned_last_lines_and_copy_puts_them_below_line() {
    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    crashed.since = 701;
    let (mut s, port) = make_app(app_frame("app-srv-fix"), true, true, Some(snapshot_of(vec![crashed])));
    s.load_crash_logs(|_| {
        Some(DesignAppLogs {
            run: Some("r1".to_owned()),
            text: "VITE ready\n\n\u{001b}[31mError: EADDRINUSE\u{001b}[39m\n".to_owned(),
            from: 0,
            next: 60,
            end: 60,
            truncated: false,
        })
    });
    let mut h = mount_app(s);
    let fix = h.by_role("button", "Fix with Aiden").expect("Fix with Aiden");
    h.click_node(&fix);
    h.update(|s, _| {
        s.finish_fix_with_aiden_logs(vec!["VITE ready".to_owned(), "Error: EADDRINUSE".to_owned()]);
    });
    let chips = peek_chips(&h.state().shared.stores.chips, "chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Error(e) => {
            assert_eq!(e.logs, Some(vec!["VITE ready".to_owned(), "Error: EADDRINUSE".to_owned()]));
        }
        other => panic!("expected Error chip, got {other:?}"),
    }
    let copy = h.by_role("button", "Copy").expect("Copy");
    h.click_node(&copy);
    assert_eq!(
        *port.clipboard_writes.borrow(),
        vec!["The app's dev server stopped (exit code 1). · /pricing\nVITE ready\nError: EADDRINUSE".to_owned()]
    );
}

/// ts: 4b: Fix with Aiden pressed, then a chip clear during the log read, adds nothing (N3)
#[test]
fn fix_with_aiden_pressed_then_chip_clear_during_log_read_adds_nothing() {
    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.exit_code = Some(Some(1));
    crashed.since = 801;
    let (s, port) = make_app(app_frame("app-n3"), true, true, Some(snapshot_of(vec![crashed])));
    let mut h = mount_app(s);
    let fix = h.by_role("button", "Fix with Aiden").expect("Fix with Aiden");
    h.click_node(&fix);
    h.update(|s, _| {
        s.shared.stores.chips.clear("chat-1");
        s.finish_fix_with_aiden_logs(vec!["Error: boom".to_owned()]);
    });
    assert_eq!(peek_chips(&h.state().shared.stores.chips, "chat-1").len(), 0);
    assert!(port.point_used_calls.borrow().is_empty());
    assert_ne!(h.state().said.trim(), "Added the error to your message");
}

/// ts: 4b: an attached server's card says Aiden can't see its output, reads none, and its chip has no logs
#[test]
fn attached_servers_card_says_cant_see_output_reads_none_and_chip_has_no_logs() {
    let mut crashed = app_status(DesignAppPhase::Crashed);
    crashed.source = DesignAppSource::Attached;
    crashed.url = Some(ORIGIN.to_owned());
    crashed.since = 901;
    let (s, port) = make_app(app_frame("app-att-crash"), true, true, Some(snapshot_of(vec![crashed])));
    let mut h = mount_app(s);
    assert!(all_texts(&h).iter().any(|t| t == "Aiden can't see this server's output."));
    let fix = h.by_role("button", "Fix with Aiden").expect("Fix with Aiden");
    h.click_node(&fix);
    let chips = peek_chips(&h.state().shared.stores.chips, "chat-1");
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Error(e) => assert_eq!(e.logs, None),
        other => panic!("expected Error chip, got {other:?}"),
    }
    assert!(port.log_read_calls.borrow().is_empty());
}

/// ts: 4b: the card is a group labelled by its heading, its buttons are reachable with Tab, and a new page error announces once
#[test]
fn card_is_group_labelled_by_heading_buttons_reachable_with_tab_and_page_error_announces_once() {
    let (mut h, _) = erroring_frame("app-a11y-card");
    let guest = h.state().iframe_window_id().expect("guest");
    assert_eq!(h.state().said, "");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
    });
    let card = h.by_role("group", "Error in this page").expect("error card group");
    let prefix = format!("{}/", card.info.path);
    let buttons: Vec<_> = h.all_by_role("button").into_iter().filter(|b| b.info.path.starts_with(&prefix)).collect();
    assert!(!buttons.is_empty());
    assert_eq!(h.state().said, "Error in Pricing");
    let changes_before = h.state().announcement_changes;
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "More" })),
        );
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Even more" })),
        );
    });
    assert_eq!(h.state().announcement_changes, changes_before, "further error of same run says nothing");
}

/// ts: 4b: a new error after the card cleared, and one that replaces it inside the 500 ms, each announce again
#[test]
fn new_error_after_clear_and_replacing_error_inside_500ms_each_announce_again() {
    let (mut h, _) = erroring_frame("app-reannounce");
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "First" })),
        );
    });
    assert_eq!(h.state().said.trim(), "Error in Pricing");
    let c1 = h.state().announcement_changes;

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(650);
    });
    assert!(h.by_role("group", "Error in this page").is_none());

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Second" })),
        );
    });
    assert!(h.state().announcement_changes > c1, "the second error is heard");
    assert_eq!(h.state().said.trim(), "Error in Pricing");
    let c2 = h.state().announcement_changes;

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(200);
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Third" })),
        );
    });
    assert!(h.state().announcement_changes > c2, "a replacing error is heard too");
}

/// ts: 4b: an error while the frame is entered leaves it and makes the iframe inert; double-clicking the card doesn't enter; Show page makes it enterable again
#[test]
fn error_while_entered_leaves_frame_makes_iframe_inert_show_page_makes_enterable_again() {
    let (mut h, port) = mount_live(app_frame("app-err-leave"));
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| s.set_entered(true));
    assert!(!h.state().iframe().expect("entered").inert);

    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
    });
    assert!(!port.left_events.borrow().is_empty());
    assert!(h.state().iframe().expect("inert").inert);

    h.update(|s, _| s.double_click());
    assert_eq!(port.entered_events.borrow().len(), 0);

    let show = h.by_role("button", "Show page").expect("Show page");
    h.click_node(&show);
    h.update(|s, _| s.double_click());
    assert_eq!(port.entered_events.borrow().len(), 1);
}

// ── Phase 4b (S162, S181): errors told to main for canvas_read ──

/// ts: 4b: an error reports 250 ms after it changes, and null once after it clears; a burst of more is one more report, not one each
#[test]
fn error_reports_250ms_after_change_and_null_once_after_clear_burst_is_one_more_report() {
    let (mut h, port) = erroring_frame("app-report-1");
    let fid = h.state().frame.id.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:error",
                "kind": "error",
                "message": "Boom",
                "at": { "path": "src/App.tsx", "line": 4 }
            })),
        );
        s.advance_ms(100);
        for i in 0..5 {
            s.receive_bridge_message(
                ORIGIN,
                Some(guest),
                json_val(
                    serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": format!("More {i}") }),
                ),
            );
        }
    });
    assert!(port.error_reports.borrow().is_empty(), "not before 250 ms");

    h.update(|s, _| {
        s.advance_ms(150); // fires 1st report at 250 ms
        s.advance_ms(100); // flushes repeat error publish at 350 ms
        s.advance_ms(300); // fires 2nd report with more: 5
    });
    let at = Some(DesignAppFrameErrorAt { path: "src/App.tsx".to_owned(), line: Some(4) });
    assert_eq!(
        port.error_reports.borrow().last(),
        Some(&AppFrameErrorReport {
            frame_id: fid.clone(),
            route: "/pricing".to_owned(),
            error: Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Page,
                message: "Boom".to_owned(),
                at: at.clone(),
                more: Some(5),
            }),
        })
    );
    assert!(port.error_reports.borrow().len() <= 2);

    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(500);
        s.advance_ms(300);
    });
    assert_eq!(
        port.error_reports.borrow().last(),
        Some(&AppFrameErrorReport { frame_id: fid, route: "/pricing".to_owned(), error: None })
    );
    let count_after_clear = port.error_reports.borrow().len();
    h.update(|s, _| s.advance_ms(300));
    assert_eq!(port.error_reports.borrow().len(), count_after_clear, "nothing more once clear");
}

/// ts: 4b: a page that keeps erroring every 50 ms still reports within 500 ms, with the count so far, rather than once it stops (S327, S328)
#[test]
fn page_erroring_every_50ms_still_reports_within_500ms_with_count_so_far() {
    let (mut h, port) = erroring_frame("app-report-flood");
    let fid = h.state().frame.id.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
        for i in 0..10 {
            s.advance_ms(50);
            s.receive_bridge_message(
                ORIGIN,
                Some(guest),
                json_val(
                    serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": format!("Again {i}") }),
                ),
            );
        }
    });
    {
        let reports = port.error_reports.borrow();
        assert!(!reports.is_empty(), "told while the errors keep coming");
        assert_eq!(reports[0].frame_id, fid);
        assert_eq!(reports[0].error.as_ref().map(|e| e.message.as_str()), Some("Boom"));
    }

    h.update(|s, _| {
        s.advance_ms(300);
        s.advance_ms(300);
    });
    let reports = port.error_reports.borrow();
    let last = reports.last().expect("last report");
    assert_eq!(last.error.as_ref().and_then(|e| e.more), Some(10));
    assert!(reports.len() <= 4, "a report at most every 250 ms");
}

/// ts: 4b: an error the card still shows reports again on a new run of the app, since main forgot the old run's errors
#[test]
fn error_card_still_shows_reports_again_on_new_run_of_app() {
    let (mut h, port) = erroring_frame("app-report-new-run");
    let fid = h.state().frame.id.clone();
    let guest = h.state().iframe_window_id().expect("guest");
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
        s.advance_ms(350);
    });
    assert_eq!(port.error_reports.borrow().len(), 1);

    let mut starting = app_status(DesignAppPhase::Starting);
    starting.since = 2;
    starting.revision = 4;
    h.update(|s, _| {
        s.set_apps_snapshot(snapshot_of(vec![starting]));
        s.advance_ms(350);
    });
    assert_eq!(port.error_reports.borrow().len(), 1, "nothing is told while app isn't running");

    let mut running2 = app_status(DesignAppPhase::Running);
    running2.since = 2;
    running2.revision = 5;
    h.update(|s, _| {
        s.set_apps_snapshot(snapshot_of(vec![running2]));
        if let Some(req) = port.mount_requests.borrow().last().cloned() {
            s.resolve_mount(
                &req.mount_token,
                DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None },
            );
        }
        s.advance_ms(350);
    });
    assert!(h.by_role("group", "Error in this page").is_some(), "the card still shows the error");
    assert_eq!(
        port.error_reports.borrow().get(1),
        Some(&AppFrameErrorReport {
            frame_id: fid,
            route: "/pricing".to_owned(),
            error: Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Page,
                message: "Boom".to_owned(),
                at: None,
                more: None,
            }),
        })
    );
}

/// ts: 4b: a remount with no change sends nothing, so main's error stays; a frame that never erred sends no null
#[test]
fn remount_with_no_change_sends_nothing_and_clean_frame_sends_no_null() {
    let (mut h1, port) = erroring_frame("app-remount-report");
    let f = h1.state().frame.clone();
    let guest = h1.state().iframe_window_id().expect("guest");
    h1.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": "Boom" })),
        );
        s.advance_ms(350);
        s.unmount();
    });
    assert_eq!(port.error_reports.borrow().len(), 1);
    let shared = h1.state().shared.clone();
    let mut s2 = AppFrameState::with_shared_and_port(
        f,
        true,
        true,
        Some(Some(snapshot_of(vec![app_status(DesignAppPhase::Running)]))),
        shared,
        false,
        port.clone(),
    );
    let tok = port.mount_requests.borrow().last().expect("remount request").mount_token.clone();
    s2.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let mut h2 = mount_app(s2);
    h2.update(|s, _| s.advance_ms(350));
    assert_eq!(port.error_reports.borrow().len(), 1, "the remount repeats nothing");

    let (mut clean, clean_port) = erroring_frame("app-clean-report");
    clean.update(|s, _| s.advance_ms(350));
    assert!(clean_port.error_reports.borrow().is_empty());
}

// ── 5a: the token and scan replies, and the scheme event (S253, S264) ──

/// ts: 5a: a tokens and a scanned reply reach the probe's pending request; a reply from an older page load doesn't
#[test]
fn tokens_and_scanned_reply_reach_probes_pending_request_older_page_load_doesnt() {
    let (mut h, _) = mount_live(app_frame("app-tokens-scan"));
    let guest = h.state().iframe_window_id().expect("guest");
    let mut t1 = None;
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        t1 = s.request_app_command(AppBridgeCommand::TokensRead { request_id: "t1".to_owned() }, 1000);
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:tokens",
                "requestId": "t1",
                "rootFontSize": 16,
                "vars": [{ "name": "--spacing-md", "value": "16px" }],
                "truncated": false
            })),
        );
    });
    match h.state().shared.stores.probes.borrow().request_state(t1.expect("t1")) {
        RequestResolution::Resolved(Some(inner)) => match *inner {
            FrameReply::App(AppBridgeMessage::Tokens(tok)) => {
                assert_eq!(tok.request_id, "t1");
                assert_eq!(tok.root_font_size, 16.0);
                assert_eq!(tok.vars.len(), 1);
                assert_eq!(tok.vars[0].name, "--spacing-md");
                assert_eq!(tok.vars[0].value, "16px");
                assert!(!tok.truncated);
            }
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected resolution: {other:?}"),
    }

    let mut s1 = None;
    h.update(|s, _| {
        s1 = s.request_app_command(AppBridgeCommand::Scan { request_id: "s1".to_owned() }, 1000);
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:scanned",
                "requestId": "s1",
                "groups": [{
                    "property": "padding",
                    "value": "13px",
                    "count": 1,
                    "examples": [{ "selector": "div", "tag": "div", "text": "", "rect": { "x": 0, "y": 0, "w": 10, "h": 10 } }]
                }],
                "elements": 1,
                "truncated": false
            })),
        );
    });
    match h.state().shared.stores.probes.borrow().request_state(s1.expect("s1")) {
        RequestResolution::Resolved(Some(inner)) => match *inner {
            FrameReply::App(AppBridgeMessage::Scanned(sc)) => {
                assert_eq!(sc.groups[0].value, "13px");
            }
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected resolution: {other:?}"),
    }

    let mut s2 = None;
    h.update(|s, _| {
        s2 = s.request_app_command(AppBridgeCommand::Scan { request_id: "s2".to_owned() }, 1000);
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({
                "type": "aiden-app:scanned",
                "requestId": "s2",
                "groups": [],
                "elements": 0,
                "truncated": false
            })),
        );
    });
    assert_eq!(
        h.state().shared.stores.probes.borrow().request_state(s2.expect("s2")),
        RequestResolution::Resolved(None),
        "a reload's answers aren't the request's"
    );
}

/// ts: 5a: the Dark switch delivers a scheme event after posting set-scheme
#[test]
fn dark_switch_delivers_scheme_event_after_posting_set_scheme() {
    let f = app_frame("app-scheme-order");
    let (mut h, port) = mount_live(f.clone());
    let scheme_events = Rc::new(RefCell::new(Vec::<bool>::new()));
    let ev_clone = Rc::clone(&scheme_events);
    let _sub = h.state().shared.stores.probes.borrow_mut().on_frame_event(&f.id, move |ev| {
        if let FrameEvent::Scheme { dark } = ev {
            ev_clone.borrow_mut().push(*dark);
        }
    });
    h.update(|s, _| {
        s.on_iframe_load();
        s.set_color_scheme(Some(DesignColorScheme::Dark));
        s.set_color_scheme(Some(DesignColorScheme::Light));
    });
    assert_eq!(*scheme_events.borrow(), vec![true, false]);
    assert_eq!(port.posted_commands.borrow().len(), 2);
}
