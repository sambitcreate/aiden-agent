//! Targeted regression tests for Wave I3 Stage-B1 `nodes` review fixes (Findings 1–20).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use aiden_design_canvas::components::common::{DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::app_frame_errors::PageErrorKind;
use aiden_design_core::app_frame_events::DesignAppFrameMountResult;
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
};
use aiden_design_core::element_chips::{ChipErrorOrigin, DesignChip, DesignTokenChip};
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::nodes::app_node::{
    APP_FRAME_CAPTURE_SETTLE_MS, AppFrameHooks, AppFrameSharedStores, AppFrameState, AppMountRequest, AppNodePort,
    app_frame_view_for, refused_host, shown_path,
};
use aiden_feature_design_mode::nodes::component_node::{
    COMPONENT_WARM_SNAPSHOT_MS, ComponentNodeHooks, ComponentNodePort, ComponentNodeState, component_node_view_for,
};
use aiden_feature_design_mode::nodes::file_node::{FileFrameHooks, FileFrameState, FileNodePort, file_frame_view_for};
use aiden_feature_design_mode::nodes::shared::{
    AppFrameFocusGuard, CHIP_STORE_FULL_MESSAGE, ERROR_CARD_TOGGLE_KEY, FontMeasurer, FrameCaptureOutcome,
    FrameSnapshotKey, PendingFrameCapture, ScreenRect, SharedNodeStores, board_status_for,
};
use aiden_feature_design_mode::nodes::styles_node::{
    DesignSystemRead, StylesFrameHooks, StylesFrameState, StylesNodePort, styles_frame_view_for,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, col};

use crate::{
    all_texts, subtree_texts, test_app_frame_view, test_component_node_view, test_file_frame_view, test_node_kit,
    test_styles_frame_view,
};

const ORIGIN: &str = "http://127.0.0.1:5173";

fn json_val(v: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or_else(|err| panic!("valid json: {err}"))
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

fn running_apps() -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "ws-1".to_owned(),
        target: DesignAppsTarget::Single,
        apps: vec![DesignAppStatus {
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            source: DesignAppSource::Started,
            url: None,
            framework: None,
            framework_label: "Vite".to_owned(),
            manager: None,
            script: None,
            phase: DesignAppPhase::Running,
            since: 1,
            origin: Some(ORIGIN.to_owned()),
            port: Some(5173),
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            mock: None,
            revision: 1,
        }],
        candidates: vec![],
        chosen: vec![],
    }
}

fn component_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Component, "Primary", "page-1");
    f.w = 400.0;
    f.h = 316.0;
    f.app_root = Some(".".to_owned());
    f.component_file = Some("src/Button.canvas.tsx".to_owned());
    f.export_name = Some("Primary".to_owned());
    f.viewport = Some(AppViewport { width: 400, height: 280 });
    f.scale = Some(1.0);
    f.created_by = DesignAuthor::Person;
    f
}

fn running_board() -> DesignBoardSnapshot {
    DesignBoardSnapshot {
        workspace_id: "ws-1".to_owned(),
        boards: vec![DesignBoardStatus {
            workspace_id: "ws-1".to_owned(),
            app_root: ".".to_owned(),
            framework: None,
            framework_label: Some("Vite".to_owned()),
            phase: DesignAppPhase::Running,
            since: 42,
            origin: Some("http://127.0.0.1:5174".to_owned()),
            port: Some(5174),
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            runtime: DesignBoardRuntime::AppVite,
            revision: 1,
        }],
    }
}

#[derive(Default)]
struct CaptureAppPort {
    mounts: RefCell<Vec<AppMountRequest>>,
    captures: RefCell<Vec<PendingFrameCapture>>,
}

impl AppNodePort for CaptureAppPort {
    fn on_mount_request(&self, req: AppMountRequest) {
        self.mounts.borrow_mut().push(req);
    }
    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.captures.borrow_mut().push(pending);
    }
}

#[derive(Default)]
struct CaptureCompPort {
    mounts: RefCell<Vec<(String, String, String)>>,
    captures: RefCell<Vec<PendingFrameCapture>>,
    clipboard: RefCell<Vec<String>>,
}

impl ComponentNodePort for CaptureCompPort {
    fn on_mount_request(&self, chat_id: &str, frame_id: &str, token: &str) {
        self.mounts.borrow_mut().push((chat_id.to_owned(), frame_id.to_owned(), token.to_owned()));
    }
    fn begin_capture(&self, pending: PendingFrameCapture) {
        self.captures.borrow_mut().push(pending);
    }
    fn write_clipboard(&self, text: &str) {
        self.clipboard.borrow_mut().push(text.to_owned());
    }
}

#[derive(Default)]
struct NoopCaptureFilePort;
impl FileNodePort for NoopCaptureFilePort {}

/// Finding 1: AppFrame async capture port never writes fake "NEW" and drops stale captures after epoch bump.
#[test]
fn app_frame_async_capture_never_writes_fake_new_and_drops_stale_epoch() {
    let port = Rc::new(CaptureAppPort::default());
    let shared = AppFrameSharedStores::new();
    let mut s = AppFrameState::with_shared_and_port(
        app_frame("app-async-cap"),
        true,
        true,
        Some(Some(running_apps())),
        shared.clone(),
        false,
        port.clone(),
    );
    let tok = port.mounts.borrow()[0].mount_token.clone();
    s.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let guest = s.iframe_window_id().expect("guest");

    s.on_iframe_load();
    s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:ready" })));
    s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 10);

    // Capture was started asynchronously via port — nothing fabricated synchronously in cache.
    assert_eq!(port.captures.borrow().len(), 1);
    assert_eq!(shared.stores.snapshots.borrow().peek("app-async-cap", &FrameSnapshotKey::Number(0)), None);

    // Bump capture epoch before the async reply lands -> stale result is dropped.
    let stale_pending = port.captures.borrow()[0].clone();
    shared.stores.snapshots.borrow_mut().invalidate_in_flight();
    let dropped =
        s.finish_capture(stale_pending, FrameCaptureOutcome::DataUrl("data:image/png;base64,STALE".to_owned()));
    assert_eq!(dropped, None);
    assert_eq!(shared.stores.snapshots.borrow().peek("app-async-cap", &FrameSnapshotKey::Number(0)), None);

    // Trigger another HMR capture and finish while epoch is current -> stored!
    s.advance_ms(2500);
    s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
    s.advance_ms(APP_FRAME_CAPTURE_SETTLE_MS + 10);
    assert_eq!(port.captures.borrow().len(), 2);
    let fresh_pending = port.captures.borrow()[1].clone();
    let stored =
        s.finish_capture(fresh_pending, FrameCaptureOutcome::DataUrl("data:image/png;base64,FRESH".to_owned()));
    assert_eq!(stored.as_deref(), Some("data:image/png;base64,FRESH"));
    assert_eq!(
        shared.stores.snapshots.borrow().peek("app-async-cap", &FrameSnapshotKey::Number(0)).map(|p| p.data_url),
        Some("data:image/png;base64,FRESH".to_owned())
    );
}

/// Finding 2: No iframe `src` or snapshot data URL is ever placed in `.help()` tooltip text.
#[test]
fn nodes_never_put_urls_into_help_tooltips() {
    // 1x1 transparent PNG
    let valid_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    // File frame snapshot + live iframe
    let mut f = DesignFrame::new("file-no-help", DesignFrameKind::File, "Hero", "page-1");
    f.w = 640.0;
    f.h = 436.0;
    f.path = Some("design/hero.html".to_owned());
    let stores = SharedNodeStores::new();
    stores.snapshots.borrow_mut().set(
        &f.id,
        FrameSnapshotKey::Number(0),
        valid_png,
        None,
        aiden_feature_design_mode::nodes::shared::FrameSnapshotSource::Screen,
    );
    let hf_snap = Harness::mount(
        FileFrameState::with_stores_and_port(
            f.clone(),
            Some("a".repeat(52)),
            false,
            &stores,
            Rc::new(NoopCaptureFilePort),
        ),
        test_file_frame_view,
        (800.0, 600.0),
        false,
    );
    for el in hf_snap.elements() {
        let help = el.help.as_deref().unwrap_or("");
        assert!(!help.contains("data:") && !help.contains("aiden-design://"), "unexpected URL in help: {help}");
    }

    let hf_live = Harness::mount(
        FileFrameState::with_stores_and_port(f, Some("a".repeat(52)), true, &stores, Rc::new(NoopCaptureFilePort)),
        test_file_frame_view,
        (800.0, 600.0),
        false,
    );
    for el in hf_live.elements() {
        let help = el.help.as_deref().unwrap_or("");
        assert!(!help.contains("data:") && !help.contains("aiden-design://"), "unexpected URL in help: {help}");
    }

    // App frame live iframe
    let port = Rc::new(CaptureAppPort::default());
    let mut app = AppFrameState::with_shared_and_port(
        app_frame("app-no-help"),
        true,
        true,
        Some(Some(running_apps())),
        AppFrameSharedStores::new(),
        false,
        port.clone(),
    );
    let tok = port.mounts.borrow()[0].mount_token.clone();
    app.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let ha = Harness::mount(app, test_app_frame_view, (1000.0, 900.0), false);
    for el in ha.elements() {
        let help = el.help.as_deref().unwrap_or("");
        assert!(!help.contains("http://") && !help.contains("data:"), "unexpected URL in app help: {help}");
    }
}

/// Findings 4 & 5: Styles roving tab stop uses real tab_index (no `.help("tab-stop")`), Space activates, and unknown item returns false.
#[test]
fn styles_roving_focus_has_no_help_tab_stop_space_activates_and_unknown_returns_false() {
    let mut f = DesignFrame::new("styles-fix", DesignFrameKind::Styles, "Web", "page-1");
    f.app_root = Some("web".to_owned());
    let reply = json_val(serde_json::json!({
        "status": "ok",
        "appRoot": "web",
        "path": "web/DESIGN.md",
        "hash": "h1",
        "summary": { "errors": 0, "warnings": 0, "infos": 0 },
        "tokens": [
            { "path": "colors.primary", "kind": "color", "value": "#112233" },
            { "path": "colors.secondary", "kind": "color", "value": "#445566" }
        ],
        "components": [],
        "prose": {},
        "findings": []
    }));
    let mut s = StylesFrameState::new(f, DesignSystemRead::Ready(reply));
    s.entered = true;
    let mut h = Harness::mount(s, test_styles_frame_view, (1000.0, 1000.0), false);

    // No element puts "tab-stop" or "aria-disabled" into `.help()`.
    for el in h.elements() {
        let help = el.help.as_deref().unwrap_or("");
        assert_ne!(help, "tab-stop");
        assert_ne!(help, "aria-disabled");
    }

    // Space activates focused swatch!
    let swatch = h.by_role("button", "Change colors.primary, #112233").expect("swatch");
    let key = swatch.info.key.clone().expect("key");
    h.focus(&key);
    h.press("Space");
    let chips = h.state().chips.peek("chat-1").map(|p| p.chips).unwrap_or_default();
    assert_eq!(chips.len(), 1);

    // Unknown item returns false from handle_section_key.
    let mut unknown_handled = true;
    h.update(|state, tx| {
        let ev = rune::KeyEvent { key: rune::Key::Right, mods: rune::Mods::default() };
        unknown_handled = state.handle_section_key("Colors", "does-not-exist", &ev, tx);
    });
    assert!(!unknown_handled);
}

/// Finding 6: Component error card Fix adds real DesignErrorChip (and announces full when at limit); Copy writes error_reference.
#[test]
fn component_error_card_fix_adds_real_chip_respects_full_and_copy_writes_reference() {
    let port = Rc::new(CaptureCompPort::default());
    let stores = SharedNodeStores::new();
    let mut state = ComponentNodeState::with_stores_and_port(
        component_frame("comp-err-fix"),
        true,
        true,
        Some(running_board()),
        stores.clone(),
        port.clone(),
    );
    let tok = port.mounts.borrow()[0].2.clone();
    state.resolve_mount(
        &tok,
        DesignAppFrameMountResult::Ok {
            origin: "http://127.0.0.1:5174".to_owned(),
            card_path: Some("/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary".to_owned()),
        },
    );
    stores.feedback.borrow_mut().note_page_error("comp-err-fix", PageErrorKind::Error, "Render exploded", None, 10.0);
    let mut h = Harness::mount(state, test_component_node_view, (800.0, 600.0), false);

    let copy = h.by_role("button", "Copy").expect("Copy button");
    h.click_node(&copy);
    assert_eq!(port.clipboard.borrow().len(), 1);
    assert!(port.clipboard.borrow()[0].contains("Render exploded"));
    assert!(port.clipboard.borrow()[0].contains("/__aiden/card"));

    let fix = h.by_role("button", "Fix with Aiden").expect("Fix with Aiden button");
    h.click_node(&fix);
    let chips = stores.chips.peek("chat-1").map(|p| p.chips).unwrap_or_default();
    assert_eq!(chips.len(), 1);
    match &chips[0] {
        DesignChip::Error(e) => {
            assert_eq!(e.origin, ChipErrorOrigin::Page);
            assert_eq!(e.message, "Render exploded");
            assert_eq!(e.component_file.as_deref(), Some("src/Button.canvas.tsx"));
            assert_eq!(e.export_name.as_deref(), Some("Primary"));
        }
        other => panic!("expected Error chip, got {other:?}"),
    }

    // Fill chip store to 8 chips -> Fix with Aiden on a new error announces CHIP_STORE_FULL_MESSAGE.
    stores.chips.clear("chat-1");
    for i in 0..8 {
        stores.chips.add(
            "chat-1",
            "ws-1",
            DesignChip::Token(DesignTokenChip {
                id: format!("tok-{i}"),
                app_root: ".".to_owned(),
                token: format!("colors.c{i}"),
                value: "#112233".to_owned(),
                design_md_path: "DESIGN.md".to_owned(),
            }),
            None,
            None,
        );
    }
    let fix2 = h.by_role("button", "Fix with Aiden").expect("Fix button");
    h.click_node(&fix2);
    assert_eq!(h.state().said.trim(), CHIP_STORE_FULL_MESSAGE);
}

/// Finding 7: Component card schedules a warm 450 ms snapshot once per load and cancels if hidden before 450 ms.
#[test]
fn component_warm_450ms_snapshot_fires_once_per_load_and_cancels_when_hidden() {
    let port = Rc::new(CaptureCompPort::default());
    let stores = SharedNodeStores::new();
    let mut state = ComponentNodeState::with_stores_and_port(
        component_frame("comp-warm"),
        true,
        true,
        Some(running_board()),
        stores.clone(),
        port.clone(),
    );
    state.content_rect = Some(ScreenRect { x: 0.0, y: 0.0, width: 400.0, height: 280.0 });
    let tok = port.mounts.borrow()[0].2.clone();
    state.resolve_mount(
        &tok,
        DesignAppFrameMountResult::Ok {
            origin: "http://127.0.0.1:5174".to_owned(),
            card_path: Some("/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary".to_owned()),
        },
    );
    let guest = state.iframe_window_id().expect("guest");

    // Load + ready arms the 450 ms timer.
    state.on_iframe_load();
    state.receive_message(
        "http://127.0.0.1:5174",
        Some(guest),
        &json_val(serde_json::json!({ "type": "aiden-app:ready" })),
    );
    assert_eq!(state.next_timer_delay_ms(), Some(COMPONENT_WARM_SNAPSHOT_MS as u64));

    // Hide before 450 ms -> timer cancels and nothing captures.
    state.advance_ms(200);
    state.set_canvas_visible(false);
    assert_eq!(state.next_timer_delay_ms(), None);
    state.advance_ms(500);
    assert_eq!(port.captures.borrow().len(), 0);

    // Show again -> re-arms 450 ms and fires once.
    state.set_canvas_visible(true);
    assert_eq!(state.next_timer_delay_ms(), Some(COMPONENT_WARM_SNAPSHOT_MS as u64));
    state.advance_ms(COMPONENT_WARM_SNAPSHOT_MS - 1);
    assert_eq!(port.captures.borrow().len(), 0);
    state.advance_ms(1);
    assert_eq!(port.captures.borrow().len(), 1);

    // Further ticks do not capture again for the same iframe load.
    state.advance_ms(2000);
    assert_eq!(port.captures.borrow().len(), 1);
}

/// Finding 8: Error card expansion is tied to the error message so a new error opens collapsed.
#[test]
fn error_card_expansion_resets_when_new_error_arrives() {
    let port = Rc::new(CaptureAppPort::default());
    let mut state = AppFrameState::with_shared_and_port(
        app_frame("app-expand"),
        true,
        true,
        Some(Some(running_apps())),
        AppFrameSharedStores::new(),
        false,
        port.clone(),
    );
    let tok = port.mounts.borrow()[0].mount_token.clone();
    state.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let guest = state.iframe_window_id().expect("guest");
    let mut h = Harness::mount(state, test_app_frame_view, (1000.0, 900.0), false);

    let long_a = "A".repeat(300);
    h.update(|s, _| {
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": long_a })),
        );
    });
    assert_eq!(subtree_texts(&h, ERROR_CARD_TOGGLE_KEY), vec!["Show all"]);
    assert!(h.click(ERROR_CARD_TOGGLE_KEY));
    assert_eq!(subtree_texts(&h, ERROR_CARD_TOGGLE_KEY), vec!["Show less"]);

    // Clear and replace with a different long error -> must open collapsed ("Show all") again.
    let long_b = "B".repeat(300);
    h.update(|s, _| {
        s.receive_bridge_message(ORIGIN, Some(guest), json_val(serde_json::json!({ "type": "aiden-app:hmr" })));
        s.advance_ms(100);
        s.receive_bridge_message(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:error", "kind": "error", "message": long_b })),
        );
    });
    assert_eq!(subtree_texts(&h, ERROR_CARD_TOGGLE_KEY), vec!["Show all"]);
}

/// Finding 10: StylesFrameState uses cached `canvas_core::font_availability` so each family is measured once.
#[test]
fn styles_font_availability_caches_measurer_calls() {
    struct CountingMeasurer {
        calls: Rc<Cell<usize>>,
    }
    impl FontMeasurer for CountingMeasurer {
        fn measure(&mut self, font: &str, _text: &str) -> Result<f64, String> {
            self.calls.set(self.calls.get() + 1);
            Ok(if font.contains("\"Inter\"") { 101.0 } else { 100.0 })
        }
    }

    let calls = Rc::new(Cell::new(0));
    let mut f = DesignFrame::new("styles-cache", DesignFrameKind::Styles, "Web", "page-1");
    f.app_root = Some("web".to_owned());
    let reply = json_val(serde_json::json!({
        "status": "ok",
        "appRoot": "web",
        "path": "web/DESIGN.md",
        "hash": "h1",
        "summary": { "errors": 0, "warnings": 0, "infos": 0 },
        "tokens": [
            { "path": "typography.a", "kind": "typography", "value": "16px Inter", "parts": { "fontFamily": "Inter", "fontSize": "16px" } },
            { "path": "typography.b", "kind": "typography", "value": "14px Inter", "parts": { "fontFamily": "Inter", "fontSize": "14px" } }
        ],
        "components": [],
        "prose": {},
        "findings": []
    }));
    let mut s = StylesFrameState::new(f, DesignSystemRead::Ready(reply));
    s.set_font_measurer(CountingMeasurer { calls: Rc::clone(&calls) });
    let _ = s.type_sample_styles();
    let after_first = calls.get();
    assert!(after_first > 0);
    let _ = s.type_sample_styles();
    assert_eq!(calls.get(), after_first, "second render hits font availability cache");
}

/// Findings 15, 16, 17: UTF-16 `shown_path`, `refused_host` strips userinfo + lowercases, and `AppFrameFocusGuard::release` is idempotent.
#[test]
fn shown_path_utf16_refused_host_userinfo_and_idempotent_focus_guard() {
    // Finding 15: 31 emoji = 62 UTF-16 code units (> 60) even though only 31 chars.
    let emoji_path = "🚀".repeat(31);
    let shown = shown_path(&emoji_path);
    assert!(shown.ends_with('…'), "UTF-16 truncation must trigger for surrogate pairs: {shown}");

    // Finding 16: Strip user:pass@ and lowercase host (and normalize default port).
    assert_eq!(refused_host("https://alice:secret@Example.COM/login"), ("example.com".to_owned(), true));
    assert_eq!(refused_host("http://user@Sub.Example.ORG:8080/a"), ("sub.example.org:8080".to_owned(), true));
    assert_eq!(refused_host("https://Example.COM:443/"), ("example.com".to_owned(), true));
    assert_eq!(refused_host("mailto:alice@example.com"), ("mailto:".to_owned(), false));

    // Finding 17: Releasing holder A twice never drops holder B's lock.
    let mut guard = AppFrameFocusGuard::default();
    let h1 = guard.hold();
    let h2 = guard.hold();
    assert_eq!(guard.holder_count(), 2);
    guard.release(h1);
    guard.release(h1);
    assert_eq!(guard.holder_count(), 1, "double release of holder 1 must be a no-op");
    assert!(guard.is_active());
    guard.release(h2);
    assert_eq!(guard.holder_count(), 0);
    assert!(!guard.is_active());
}

/// Finding 3: `poll` / `schedule_timers` arms `tx.wake_after` cleanly across nodes.
#[test]
fn app_frame_poll_and_next_timer_delay_arm_timers() {
    let port = Rc::new(CaptureAppPort::default());
    let mut state = AppFrameState::with_shared_and_port(
        app_frame("app-timer"),
        true,
        true,
        Some(Some(running_apps())),
        AppFrameSharedStores::new(),
        false,
        port.clone(),
    );
    let tok = port.mounts.borrow()[0].mount_token.clone();
    state.resolve_mount(&tok, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let guest = state.iframe_window_id().expect("guest");
    let mut h = Harness::mount(state, test_app_frame_view, (1000.0, 900.0), false);

    h.update(|s, tx| {
        s.on_iframe_load_tx(tx);
        s.receive_bridge_message_tx(
            ORIGIN,
            Some(guest),
            json_val(serde_json::json!({ "type": "aiden-app:ready" })),
            tx,
        );
    });
    // Initial error-report timer is due at 250 ms, followed by capture settle at 400 ms.
    assert_eq!(h.state().next_timer_delay_ms(), Some(250));
    let report_due = h.state().now_ms + 250;
    h.update(|s, tx| s.poll(report_due, tx));
    assert_eq!(port.captures.borrow().len(), 0);
    assert_eq!(h.state().next_timer_delay_ms(), Some((APP_FRAME_CAPTURE_SETTLE_MS - 250) as u64));

    let capture_due = h.state().now_ms + (APP_FRAME_CAPTURE_SETTLE_MS - 250);
    h.update(|s, tx| s.poll(capture_due, tx));
    assert_eq!(port.captures.borrow().len(), 1);
    assert!(all_texts(&h).iter().any(|t| t == "Pricing"));
}

/// R-1 regression: mounting all four node views inside a distinct outer `WrapperHost` via `*_view_for::<WrapperHost>`
/// must handle every button press, error card action, and keyboard event with zero Rune state-type panics.
#[test]
fn multi_node_wrapper_host_interactions_succeed_without_state_type_panic() {
    #[derive(Default)]
    struct HostAppPort {
        mounts: RefCell<Vec<AppMountRequest>>,
        clipboard: RefCell<Vec<String>>,
    }
    impl AppNodePort for HostAppPort {
        fn on_mount_request(&self, req: AppMountRequest) {
            self.mounts.borrow_mut().push(req);
        }
        fn write_clipboard(&self, text: &str) {
            self.clipboard.borrow_mut().push(text.to_owned());
        }
    }

    #[derive(Default)]
    struct HostStylesPort {
        leaked_keys: RefCell<Vec<String>>,
        removed: RefCell<Vec<String>>,
    }
    impl StylesNodePort for HostStylesPort {
        fn on_leaked_key(&self, key: &str) {
            self.leaked_keys.borrow_mut().push(key.to_owned());
        }
        fn on_remove(&self, frame_id: &str) {
            self.removed.borrow_mut().push(frame_id.to_owned());
        }
    }

    #[derive(Default)]
    struct HostCompPort {
        mounts: RefCell<Vec<(String, String, String)>>,
        clipboard: RefCell<Vec<String>>,
        removed: RefCell<Vec<String>>,
    }
    impl ComponentNodePort for HostCompPort {
        fn on_mount_request(&self, chat_id: &str, frame_id: &str, token: &str) {
            self.mounts.borrow_mut().push((chat_id.to_owned(), frame_id.to_owned(), token.to_owned()));
        }
        fn write_clipboard(&self, text: &str) {
            self.clipboard.borrow_mut().push(text.to_owned());
        }
        fn on_remove(&self, frame_id: &str) {
            self.removed.borrow_mut().push(frame_id.to_owned());
        }
    }

    #[derive(Default)]
    struct HostFilePort {
        removed: RefCell<Vec<String>>,
    }
    impl FileNodePort for HostFilePort {
        fn on_remove(&self, frame_id: &str) {
            self.removed.borrow_mut().push(frame_id.to_owned());
        }
    }

    struct WrapperHost {
        app: HashMap<String, AppFrameState>,
        styles: HashMap<String, StylesFrameState>,
        component: HashMap<String, ComponentNodeState>,
        file: HashMap<String, FileFrameState>,
    }

    fn wrapper_view(host: &WrapperHost, cx: &mut Cx<WrapperHost>) -> El {
        let (p, t) = test_node_kit(cx);
        let app_hooks =
            AppFrameHooks::<WrapperHost> { state: |h, id| h.app.get(id), state_mut: |h, id| h.app.get_mut(id) };
        let styles_hooks = StylesFrameHooks::<WrapperHost> {
            state: |h, id| h.styles.get(id),
            state_mut: |h, id| h.styles.get_mut(id),
        };
        let comp_hooks = ComponentNodeHooks::<WrapperHost> {
            state: |h, id| h.component.get(id),
            state_mut: |h, id| h.component.get_mut(id),
        };
        let file_hooks =
            FileFrameHooks::<WrapperHost> { state: |h, id| h.file.get(id), state_mut: |h, id| h.file.get_mut(id) };

        col()
            .w_full()
            .h_full()
            .child(rune::el().w_full().h(460.0).child(app_frame_view_for(host, "f-app", app_hooks, &p, &t)))
            .child(rune::el().w_full().h(460.0).child(app_frame_view_for(host, "f-app-stuck", app_hooks, &p, &t)))
            .child(rune::el().w_full().h(520.0).child(styles_frame_view_for(
                host,
                "f-styles",
                styles_hooks,
                Default::default(),
                &p,
                &t,
            )))
            .child(rune::el().w_full().h(460.0).child(component_node_view_for(host, "f-comp", comp_hooks, &p, &t)))
            .child(rune::el().w_full().h(460.0).child(file_frame_view_for(host, "f-file", file_hooks, &p, &t)))
    }

    let stores = SharedNodeStores::new();

    // 1. App frame with a page error (exercises header buttons + error card Copy / Fix / Show page).
    let app_port = Rc::new(HostAppPort::default());
    let mut app_state = AppFrameState::with_shared_and_port(
        app_frame("f-app"),
        true,
        true,
        Some(Some(running_apps())),
        AppFrameSharedStores::from_stores(stores.clone()),
        false,
        app_port.clone(),
    );
    app_state.show_node_chrome = true;
    let tok_app = app_port.mounts.borrow()[0].mount_token.clone();
    app_state.resolve_mount(&tok_app, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    let app_guest = app_state.iframe_window_id().expect("app guest");
    app_state.receive_bridge_message(
        ORIGIN,
        Some(app_guest),
        json_val(serde_json::json!({
            "type": "aiden-app:error",
            "kind": "error",
            "message": "WrapperHost page crash"
        })),
    );

    // 1b. Second App frame in stuck state (exercises Reload button).
    let stuck_port = Rc::new(HostAppPort::default());
    let mut stuck_state = AppFrameState::with_shared_and_port(
        app_frame("f-app-stuck"),
        true,
        true,
        Some(Some(running_apps())),
        AppFrameSharedStores::from_stores(stores.clone()),
        false,
        stuck_port.clone(),
    );
    let tok_stuck = stuck_port.mounts.borrow()[0].mount_token.clone();
    stuck_state.resolve_mount(&tok_stuck, DesignAppFrameMountResult::Ok { origin: ORIGIN.to_owned(), card_path: None });
    stuck_state.receive_main_event(aiden_design_core::app_frame_events::DesignAppFrameEvent::NavigationRestore {
        frame_id: "f-app-stuck".to_owned(),
        mount_token: tok_stuck.clone(),
    });
    stuck_state.observe_iframe_navigation(format!("{ORIGIN}/untouched"));
    stuck_state.receive_main_event(aiden_design_core::app_frame_events::DesignAppFrameEvent::NavigationRestore {
        frame_id: "f-app-stuck".to_owned(),
        mount_token: tok_stuck,
    });
    assert!(stuck_state.is_stuck());

    // 2. Styles frame ("f-styles") with entered swatches & More menu.
    let styles_port = Rc::new(HostStylesPort::default());
    let mut sf = DesignFrame::new("f-styles", DesignFrameKind::Styles, "Web", "page-1");
    sf.app_root = Some("web".to_owned());
    let styles_reply = json_val(serde_json::json!({
        "status": "ok",
        "appRoot": "web",
        "path": "web/DESIGN.md",
        "hash": "h1",
        "summary": { "errors": 0, "warnings": 0, "infos": 0 },
        "tokens": [
            { "path": "colors.primary", "kind": "color", "value": "#112233" },
            { "path": "colors.secondary", "kind": "color", "value": "#445566" }
        ],
        "components": [],
        "prose": {},
        "findings": []
    }));
    let mut styles_state = StylesFrameState::with_chips_and_port(
        sf,
        DesignSystemRead::Ready(styles_reply),
        stores.chips.clone(),
        styles_port.clone(),
    );
    styles_state.entered = true;

    // 3. Component node ("f-comp") with interactive dark/more controls.
    let comp_port = Rc::new(HostCompPort::default());
    let mut comp_frame = component_frame("f-comp");
    comp_frame.w = 500.0;
    let mut comp_state = ComponentNodeState::with_stores_and_port(
        comp_frame,
        true,
        true,
        Some(running_board()),
        stores.clone(),
        comp_port.clone(),
    );
    let tok_comp = comp_port.mounts.borrow()[0].2.clone();
    comp_state.resolve_mount(
        &tok_comp,
        DesignAppFrameMountResult::Ok {
            origin: "http://127.0.0.1:5174".to_owned(),
            card_path: Some("/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary".to_owned()),
        },
    );

    // 4. File frame ("f-file") in missing state so "Remove frame" button is rendered.
    let file_port = Rc::new(HostFilePort::default());
    let mut ff = DesignFrame::new("f-file", DesignFrameKind::File, "Missing Page", "page-1");
    ff.w = 400.0;
    ff.h = 300.0;
    ff.path = Some("design/missing.html".to_owned());
    let mut file_state =
        FileFrameState::with_stores_and_port(ff, Some("a".repeat(52)), true, &stores, file_port.clone());
    file_state.on_iframe_load();
    file_state.advance_ms(2000);
    assert!(file_state.is_missing());

    let mut host =
        WrapperHost { app: HashMap::new(), styles: HashMap::new(), component: HashMap::new(), file: HashMap::new() };
    host.app.insert("f-app".to_owned(), app_state);
    host.app.insert("f-app-stuck".to_owned(), stuck_state);
    host.styles.insert("f-styles".to_owned(), styles_state);
    host.component.insert("f-comp".to_owned(), comp_state);
    host.file.insert("f-file".to_owned(), file_state);

    let mut h = Harness::mount(host, wrapper_view, (1200.0, 2400.0), false);

    // 1. Clicking Styles More succeeds with zero panic and toggles menu open.
    assert!(h.click("styles-frame-f-styles-more"));
    assert!(h.state().styles["f-styles"].more_menu_open);

    // 2. Focusing Styles More and pressing ArrowDown succeeds with zero panic.
    h.focus("styles-frame-f-styles-more");
    h.press("ArrowDown");
    assert!(styles_port.leaked_keys.borrow().iter().any(|k| k.contains("Down")));

    // 2b. Clicking an entered Styles swatch and pressing ArrowDown in section succeeds with zero panic.
    let swatch = h.by_role("button", "Change colors.primary, #112233").expect("styles swatch");
    let swatch_key = swatch.info.key.clone().expect("swatch key");
    assert!(h.click(&swatch_key));
    h.focus(&swatch_key);
    h.press("ArrowDown");

    // 3. Clicking App frame error card Copy + Device button + Stuck Reload succeeds with zero panic.
    assert!(h.click("app-frame-error-copy"));
    assert_eq!(app_port.clipboard.borrow().len(), 1);
    assert!(app_port.clipboard.borrow()[0].contains("WrapperHost page crash"));
    assert!(h.click("app-frame-f-app-device-btn"));
    assert!(h.state().app["f-app"].device_menu_open);
    assert!(h.click("app-frame-f-app-stuck-stuck-reload"));
    assert!(!h.state().app["f-app-stuck"].is_stuck());

    // 4. Clicking Component node Dark + More -> Remove succeeds with zero panic.
    assert!(h.click("component-node-f-comp-dark"));
    assert!(h.state().component["f-comp"].dark());
    assert!(h.click("component-node-f-comp-more"));
    assert!(h.state().component["f-comp"].more_menu_open);
    assert!(h.click("component-node-f-comp-more-remove"));
    assert_eq!(comp_port.removed.borrow().as_slice(), &["f-comp".to_owned()]);

    // 5. Clicking File node Missing Remove button succeeds with zero panic.
    assert!(h.click("file-frame-f-file-remove"));
    assert_eq!(file_port.removed.borrow().as_slice(), &["f-file".to_owned()]);

    // F-3 sanity check: `nodes::shared::board_status_for` uses `canvas_core::design_board_client::board_status_for`
    // (defaulting `None` to `"."`).
    let snap = running_board();
    assert_eq!(board_status_for(Some(&snap), None).map(|b| b.port), Some(Some(5174)));
}
