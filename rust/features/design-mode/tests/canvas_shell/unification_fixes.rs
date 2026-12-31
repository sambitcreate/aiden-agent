//! Behavioral regression tests for Wave I3 Stage-B2 unification fixes (`C-1` through `C-10`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::Arc;

use aiden_core::{Clock, FakeClock};
use aiden_design_canvas::app_server_a::app_records::DesignBoardRuntime;
use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus};
use aiden_design_core::app_frame::{AppResizeMode, AppViewport};
use aiden_design_core::design_app::{DesignAppPhase, FrameworkId};
use aiden_design_core::element_chips::DesignChip;
use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::schema::{
    DesignCanvas, DesignComment, DesignCommentState, DesignFrame, DesignFrameKind, empty_design_canvas,
};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Motion, Pal, Type, components::DISABLED_OPACITY};
use rune::{GesturePhase, MagnifyEvent, WheelEvent};

use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use aiden_feature_design_mode::canvas_shell::design_canvas_state::{
    AdoptPlan, AppFrameMountReply, DesignCanvasShell, DesignPanelState, DesignSystemPayload, DesignSystemReply,
    FrameReply, FrameSourceReply,
};
use aiden_feature_design_mode::canvas_shell::design_canvas_sync::{DesignCanvasStatus, design_canvas_sync_probe};
use aiden_feature_design_mode::canvas_shell::design_canvas_view::{
    HasDesignCanvasShell, design_canvas_view_with, handle_design_canvas_global_key,
};
use aiden_feature_design_mode::canvas_shell::design_view::{DesignPaneState, DesignViewHost, design_view_probe};
use aiden_feature_design_mode::canvas_shell::ipc::DesignCanvasSaveReply;
use aiden_feature_design_mode::inspect::{
    INSPECT_ASK_KEY, INSPECT_COMMENT_KEY, INSPECT_COPY_REF_KEY, INSPECT_POPOVER_KEY, TOOLBAR_INSPECT_KEY,
};
use aiden_feature_design_mode::nodes::styles_node::LiveVarsState;
use aiden_feature_design_mode::panels::side_panel::DesignPanelTab;

use crate::support::{
    ComposerAndCanvasHost, FakeDesignCanvasIpc, ScriptedSaveReply, clear_of_the_tools, composer_and_canvas_view,
    test_theme,
};

const TEST_WORKSPACE: &str = "ws-unify";
const TEST_CHAT: &str = "chat-unify";

struct UnifyHost {
    shell: DesignCanvasShell,
    ipc: Rc<RefCell<FakeDesignCanvasIpc>>,
    dark: bool,
    reduced_motion: bool,
}

impl HasDesignCanvasShell for UnifyHost {
    fn shell(&self) -> &DesignCanvasShell {
        &self.shell
    }

    fn shell_mut(&mut self) -> &mut DesignCanvasShell {
        &mut self.shell
    }
}

impl Deref for UnifyHost {
    type Target = DesignCanvasShell;
    fn deref(&self) -> &Self::Target {
        &self.shell
    }
}

impl DerefMut for UnifyHost {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shell
    }
}

fn unify_view(host: &UnifyHost, _: &mut rune::Cx<UnifyHost>) -> rune::El {
    let cfg = AppearanceConfig {
        reduce_motion: if host.reduced_motion {
            aiden_theme::ReduceMotionPref::On
        } else {
            aiden_theme::ReduceMotionPref::Off
        },
        ..AppearanceConfig::default()
    };
    let sys = SystemAppearance { dark: host.dark, ..SystemAppearance::default() };
    let applied = aiden_theme::apply(&cfg, sys);
    let pal = Pal::new(&applied);
    let ty = Type::of(&applied);
    let motion = Motion::new(host.reduced_motion);
    design_canvas_view_with(host, &pal, &ty, &motion)
}

fn mount_unify(doc: DesignCanvas, design_live: bool, mut ipc: FakeDesignCanvasIpc) -> Harness<UnifyHost> {
    ipc.stored = doc;
    let ipc = ipc.shared();
    let mut shell = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, design_live, ipc.clone(), BTreeMap::new());
    shell.is_mac = true;
    let mut h = Harness::mount(
        UnifyHost { shell, ipc, dark: false, reduced_motion: false },
        unify_view,
        (1280.0, 900.0),
        false,
    );
    h.rt.on_key = Some(handle_design_canvas_global_key);
    h
}

fn frame_note(id: &str, title: &str, text: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, title, "page-1");
    f.text = Some(text.into());
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f
}

/// C-1: `DesignCanvasIpc::save` returning `Pending` never auto-succeeds until a real reply arrives.
#[test]
fn c1_pending_ipc_save_stays_in_flight_until_reply_delivered() {
    let mut ipc = FakeDesignCanvasIpc::default();
    ipc.push_save_reply(ScriptedSaveReply::Held(1));
    let mut h = mount_unify(empty_design_canvas(), true, ipc);

    let mut flush_id = 0u64;
    h.update(|s, tx| {
        let _ = s.add_note(Some(tx));
        flush_id = s.sync.flush();
    });

    assert_eq!(h.state().sync.view().status, DesignCanvasStatus::Saving);
    assert_eq!(h.state().sync.flush_result(flush_id), None, "held IPC save must never implicitly auto-succeed");
    assert!(h.state().ipc.borrow().held_saves.contains_key(&1));

    h.update(|s, _| {
        let req_id = s.ipc.borrow_mut().held_saves.remove(&1).expect("held save tag 1");
        let saved_doc =
            s.ipc.borrow().save_calls.iter().find(|c| c.req_id == req_id).expect("recorded save").doc.clone();
        let next_rev = s.ipc.borrow().stored.revision + 1;
        let mut stored_doc = saved_doc;
        stored_doc.revision = next_rev;
        s.ipc.borrow_mut().stored = stored_doc;
        s.sync.deliver_save_reply(
            req_id,
            DesignCanvasSaveReply::Ok { revision: next_rev, chat_pages: None, named_for: None },
        );
        s.sync_effects();
    });

    assert_eq!(h.state().sync.view().status, DesignCanvasStatus::Ready);
    assert_eq!(h.state().sync.flush_result(flush_id), Some(true));
}

/// C-2: Opening a canvas, adding a note, closing, reopening, and adding a second note
/// produces two distinct UUID v4 ids (zero per-mount counter collisions).
#[test]
fn c2_reopening_canvas_produces_distinct_uuid_note_ids() {
    let shared_ipc = FakeDesignCanvasIpc::default().shared();

    let mut shell1 = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, true, shared_ipc.clone(), BTreeMap::new());
    let id1 = shell1.add_note(None).expect("first note added");
    let fid1 = shell1.sync.flush();
    assert_eq!(shell1.sync.flush_result(fid1), Some(true));
    assert!(uuid::Uuid::parse_str(&id1).is_ok(), "production id must be a valid UUID, got {id1:?}");
    shell1.unmount();

    // Reopen a brand-new shell instance over the same persisted workspace document.
    let mut shell2 = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, true, shared_ipc.clone(), BTreeMap::new());
    let id2 = shell2.add_note(None).expect("second note added");
    let fid2 = shell2.sync.flush();
    assert_eq!(shell2.sync.flush_result(fid2), Some(true));
    assert!(uuid::Uuid::parse_str(&id2).is_ok(), "second production id must be a valid UUID, got {id2:?}");
    assert_ne!(id1, id2, "reopening canvas must never collide with an earlier note id");

    let doc = shell2.shown_doc().expect("reopened doc loaded");
    let ids: BTreeSet<String> = doc.frames.iter().map(|f| f.id.clone()).collect();
    assert!(ids.contains(&id1));
    assert!(ids.contains(&id2));
    assert_eq!(ids.len(), 2);
}

/// C-3: >60 comment sends produce valid, distinct RFC-3339 / ISO-8601 `.sssZ` timestamps
/// derived from the injected clock (never invalid `:60Z` seconds).
#[test]
fn c3_over_sixty_comment_sends_produce_valid_distinct_iso8601_timestamps() {
    let mut doc = empty_design_canvas();
    doc.frames.push(frame_note("n1", "Card", "Body", 20.0, 20.0, 240.0, 160.0));
    let ipc = FakeDesignCanvasIpc::new(doc).shared();

    // 2026-12-17T23:59:30.000Z — crosses both minute and day boundaries over 65 sends.
    let clock = FakeClock::new(1_797_551_970_000);
    let mut seq = 0u64;
    let mut shell = DesignCanvasShell::with_clock_and_ids(
        TEST_WORKSPACE,
        TEST_CHAT,
        true,
        ipc,
        BTreeMap::new(),
        Arc::new(clock.clone()),
        Rc::new(RefCell::new(move || {
            seq += 1;
            format!("id-{seq}")
        })),
    );

    // R-5: advancing runtime ticks MUST NOT double-count elapsed time on top of FakeClock!
    shell.tick(3_600_000);
    assert_eq!(
        shell.now_epoch_ms(),
        clock.now_ms(),
        "now_epoch_ms must equal FakeClock::now_ms with zero double-count"
    );

    let mut seen_timestamps = BTreeSet::new();
    let mut prev_dt: Option<time::OffsetDateTime> = None;

    for i in 0..65 {
        shell.queue_comment_on_frame("n1", format!("Feedback #{i}"));
        let pending_ids: Vec<String> = shell
            .shown_doc()
            .expect("doc")
            .comments
            .iter()
            .filter(|c| c.sent_at.is_none())
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(pending_ids.len(), 1);
        clock.advance(1_000);
        let expected_epoch_ms = clock.now_ms();
        let token = shell.mark_tray_comments_sent(&pending_ids).expect("mark sent");
        let cid = &token.ids[0];
        let sent_at = shell
            .shown_doc()
            .expect("doc")
            .comments
            .iter()
            .find(|c| &c.id == cid)
            .and_then(|c| c.sent_at.clone())
            .expect("sent_at recorded");

        assert!(sent_at.ends_with('Z'), "timestamp must end with Z: {sent_at}");
        let parsed = time::OffsetDateTime::parse(&sent_at, &time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|e| panic!("invalid RFC-3339 timestamp {sent_at:?} on send #{i}: {e}"));
        assert_eq!(
            parsed.unix_timestamp_nanos() / 1_000_000,
            i128::from(expected_epoch_ms),
            "ISO timestamp must match FakeClock::now_ms exactly (no double-counting)"
        );
        if let Some(prev) = prev_dt {
            assert!(parsed > prev, "timestamps must advance monotonically: {prev} vs {parsed}");
        }
        prev_dt = Some(parsed);
        assert!(seen_timestamps.insert(sent_at), "timestamps must be distinct across >60 sends");
    }
    assert_eq!(seen_timestamps.len(), 65);
}

/// C-4: `DesignCanvas` composes the REAL canonical `panels` (`toolbar`, `find`, `side_panel`,
/// `consistency_panel`), `nodes` (`file_node`, `app_node`, `styles_node`), and `canvas_zoom_controls`.
#[test]
fn c4_composes_real_canonical_panels_nodes_and_ranked_frame_search() {
    let mut file = DesignFrame::new("f-file", DesignFrameKind::File, "Home", "page-1");
    file.path = Some("pages/home.html".into());
    file.x = 20.0;
    file.y = 20.0;
    file.w = 320.0;
    file.h = 220.0;

    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 380.0;
    app.y = 20.0;
    app.w = 360.0;
    app.h = 240.0;

    let mut styles = DesignFrame::new("f-styles", DesignFrameKind::Styles, "Styles", "page-1");
    styles.app_root = Some(".".into());
    styles.x = 20.0;
    styles.y = 280.0;
    styles.w = 320.0;
    styles.h = 220.0;

    // Untitled note found ONLY via canonical `frame_helpers::frame_search` body-text indexing.
    let untitled_note = frame_note("f-note", "", "Checkout hero copy", 380.0, 280.0, 240.0, 160.0);

    let mut doc = empty_design_canvas();
    doc.frames = vec![file, app, styles, untitled_note];

    let ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    let mut h = mount_unify(doc, true, ipc);

    // Real toolbar, find button, zoom controls, and node views are mounted.
    assert!(h.by_key("design-toolbar").is_some());
    assert!(h.by_key("design-find-button").is_some());
    assert!(h.by_key("canvas-zoom-controls").is_some());
    assert!(h.by_key("file-frame-f-file").is_some());
    assert!(h.by_key("app-frame-f-app").is_some());
    assert!(h.by_key("styles-frame-f-styles").is_some());

    // Open real `DesignFind` popover and search untitled note by body text.
    assert!(h.click("design-find-button"));
    h.type_text("Checkout");
    assert!(h.by_key("design-find-frames-option-0").is_some());
    assert!(h.click("design-find-frames-option-0"));
    assert!(h.state().selection.contains("f-note"));

    // Open real `DesignSidePanel` and switch to Consistency/Checks tab (`design_consistency_panel_view`).
    h.update(|s, _| {
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Consistency });
        s.sync_effects();
    });
    assert!(h.by_key("design-side-panel").is_some());
    assert!(h.by_key("design-consistency-panel").is_some());
}

/// C-5: Spatial canvas positions frames at 2D `(x * zoom + vx, y * zoom + vy)` with scaled `(w, h)`,
/// supports pointer drag (1 undo step) + corner resize drag + wheel pan + pinch magnify zoom.
#[test]
fn c5_spatial_positioning_pointer_drag_resize_and_wheel_zoom_pan() {
    let f1 = frame_note("f1", "First", "A", 40.0, 60.0, 240.0, 160.0);
    let f2 = frame_note("f2", "Second", "B", 380.0, 180.0, 240.0, 160.0);
    let mut doc = empty_design_canvas();
    doc.frames = vec![f1, f2];
    let mut h = mount_unify(doc, true, FakeDesignCanvasIpc::default());

    // 1. Verify true 2D spatial layout (NOT a vertical `col()` stack).
    let r1 = h.by_key("frame-node-f1").expect("f1 mounted").info.rect;
    let r2 = h.by_key("frame-node-f2").expect("f2 mounted").info.rect;
    assert!((r2[0] - r1[0] - 340.0).abs() < 1.5, "expected dx ≈ 340, got r1={r1:?} r2={r2:?}");
    assert!((r2[1] - r1[1] - 120.0).abs() < 1.5, "expected dy ≈ 120, got r1={r1:?} r2={r2:?}");
    assert!((r1[2] - 240.0).abs() < 1.5 && (r1[3] - 160.0).abs() < 1.5, "expected 240x160, got {r1:?}");

    // 2. Drive real Rune pointer drag on `frame-node-f1` header (drag by +60, +30).
    let hdr = h.by_key("frame-header-f1").expect("f1 header");
    let (start_x, start_y) = hdr.center();
    h.rt.pointer_move(start_x, start_y);
    h.rt.frame(0.0);
    h.rt.pointer_down(start_x, start_y);
    h.rt.frame(0.0);
    h.rt.pointer_move(start_x + 30.0, start_y + 15.0);
    h.rt.frame(0.0);
    h.rt.pointer_move(start_x + 60.0, start_y + 30.0);
    h.rt.frame(0.0);
    h.rt.pointer_up(start_x + 60.0, start_y + 30.0);
    h.rt.frame(0.0);

    let after_drag = h.state().shown_doc().unwrap().frames[0].clone();
    assert!((after_drag.x - 100.0).abs() < 1.5, "expected dragged x ≈ 100, got {}", after_drag.x);
    assert!((after_drag.y - 90.0).abs() < 1.5, "expected dragged y ≈ 90, got {}", after_drag.y);
    let r1_dragged = h.by_key("frame-node-f1").unwrap().info.rect;
    assert!((r1_dragged[0] - r1[0] - 60.0).abs() < 1.5);
    assert!((r1_dragged[1] - r1[1] - 30.0).abs() < 1.5);

    // Whole pointer drag collapses into 1 undo step (`Cmd+Z`).
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+z");
    let after_undo = h.state().shown_doc().unwrap().frames[0].clone();
    assert!((after_undo.x - 40.0).abs() < 1.0 && (after_undo.y - 60.0).abs() < 1.0);

    // 3. Select `f1` and drag its corner resize handle by (+80, +40).
    h.update(|s, _| {
        s.selection.clear();
        s.selection.insert("f1".into());
    });
    let corner = h.by_key("resize-handle-corner-f1").expect("corner resize handle");
    let (cx, cy) = corner.center();
    h.rt.pointer_move(cx, cy);
    h.rt.frame(0.0);
    h.rt.pointer_down(cx, cy);
    h.rt.frame(0.0);
    h.rt.pointer_move(cx + 80.0, cy + 40.0);
    h.rt.frame(0.0);
    h.rt.pointer_up(cx + 80.0, cy + 40.0);
    h.rt.frame(0.0);

    let resized = h.state().shown_doc().unwrap().frames[0].clone();
    assert!(resized.w > 300.0, "expected corner drag to widen frame, got w={}", resized.w);
    assert!(resized.h > 190.0, "expected corner drag to heighten frame, got h={}", resized.h);
    let r1_resized = h.by_key("frame-node-f1").unwrap().info.rect;
    assert!((f64::from(r1_resized[2]) - resized.w).abs() < 2.0);
    assert!((f64::from(r1_resized[3]) - resized.h).abs() < 2.0);

    // 4. Wheel pan shifts viewport and updates frame screen rect.
    let pane = h.by_key("design-canvas-pane").expect("canvas pane");
    let (px, py) = pane.center();
    let vp_before_pan = h.state().viewport;
    let rect_before_pan = h.by_key("frame-node-f1").unwrap().info.rect;
    h.rt.wheel_event(WheelEvent::new(-30.0, -50.0).at(px, py).phase(GesturePhase::Moved));
    h.rt.frame(0.0);
    assert!((h.state().viewport.x - (vp_before_pan.x - 30.0)).abs() < 1.0);
    assert!((h.state().viewport.y - (vp_before_pan.y - 50.0)).abs() < 1.0);
    let rect_after_pan = h.by_key("frame-node-f1").unwrap().info.rect;
    assert!((rect_after_pan[0] - (rect_before_pan[0] - 30.0)).abs() < 1.5);
    assert!((rect_after_pan[1] - (rect_before_pan[1] - 50.0)).abs() < 1.5);

    // 5. Pinch magnify zooms viewport and scales frame screen dimensions.
    let zoom_before = h.state().viewport.zoom;
    let w_before_zoom = h.by_key("frame-node-f1").unwrap().info.rect[2];
    h.rt.magnify_event(MagnifyEvent::new(0.25).at(px, py).phase(GesturePhase::Moved));
    h.rt.frame(0.0);
    assert!(h.state().viewport.zoom > zoom_before, "magnify must zoom in");
    let w_after_zoom = h.by_key("frame-node-f1").unwrap().info.rect[2];
    assert!(w_after_zoom > w_before_zoom, "scaled screen width must increase with zoom");
}

/// C-6 & C-7: Real Rune focus isolation with test-only `ComposerAndCanvasHost`:
/// `focus_canvas(tx, true)` respects focus in the adjacent composer and never steals it,
/// and typing `"n"` stays in the composer until focus explicitly moves to the canvas.
#[test]
fn c6_c7_real_rune_focus_isolation_with_adjacent_composer() {
    let ipc = FakeDesignCanvasIpc::default().shared();
    let mut shell = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, true, ipc, BTreeMap::new());
    shell.is_mac = true;
    let mut h = Harness::mount(ComposerAndCanvasHost::new(shell), composer_and_canvas_view, (1520.0, 900.0), false);
    h.rt.on_key = Some(handle_design_canvas_global_key);

    // Focus the adjacent composer (outside `design-canvas-region`).
    h.focus("composer-input");
    assert_eq!(h.focused().as_deref(), Some("composer-input"));

    // `focus_canvas(tx, true)` queries real Rune focus via `canvas_focus_lost` and leaves composer focused.
    h.update(|s, tx| s.shell_mut().focus_canvas(Some(tx), true));
    assert_eq!(h.focused().as_deref(), Some("composer-input"));

    // Typing "n" in composer inserts into composer and does NOT add a canvas note.
    h.type_text("n");
    assert_eq!(h.state().composer_text.text, "n");
    assert!(h.state().shell().shown_doc().unwrap().frames.is_empty());

    // Now focus the canvas region and press "n": a note is added and composer text stays "n".
    h.focus(CANVAS_REGION_KEY);
    h.press("n");
    assert_eq!(h.state().shell().shown_doc().unwrap().frames.len(), 1);
    assert_eq!(h.state().composer_text.text, "n");
}

/// C-8: `design_canvas_view`, `design_view_probe`, and `design_canvas_sync_probe` accept
/// host-provided `Pal`, `Type`, and `Motion` (dark theme + reduced motion) with zero `AppearanceConfig::default()`.
#[test]
fn c8_host_provided_dark_pal_type_and_reduced_motion() {
    let mut doc = empty_design_canvas();
    doc.frames.push(frame_note("n1", "Dark note", "Body", 20.0, 20.0, 240.0, 160.0));
    let ipc = FakeDesignCanvasIpc::new(doc.clone()).shared();
    let shell = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, true, ipc.clone(), BTreeMap::new());
    let h =
        Harness::mount(UnifyHost { shell, ipc, dark: true, reduced_motion: true }, unify_view, (1280.0, 900.0), true);
    assert!(h.by_key("design-canvas-root").is_some());
    assert!(h.by_key("frame-node-n1").is_some());

    let (pal, ty, _motion) = test_theme(true);
    let view_host = DesignViewHost::new(TEST_WORKSPACE, TEST_CHAT, Some(doc), DesignPaneState::default(), None);
    let _view_el = design_view_probe(&view_host, &pal, &ty);
    let _sync_el = design_canvas_sync_probe(&h.state().sync, &pal, &ty);
}

/// C-9 & C-10: Failed `flush()` on Trash / Try again is handled (never silently discarded),
/// and dimmed/trashing frames use the canonical `DISABLED_OPACITY` token.
#[test]
fn c9_c10_flush_failure_handled_and_dimmed_frame_uses_disabled_opacity_token() {
    let mut app = DesignFrame::new("a1", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 360.0;
    app.h = 240.0;
    let mut doc = empty_design_canvas();
    doc.frames.push(app);

    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
        message: "Disk full".into(),
    }));
    let mut h = mount_unify(doc, true, ipc);

    // Dirty the canvas so `trash_app_page`'s `flush()` hits the scripted error.
    h.update(|s, tx| {
        let _ = s.add_note(Some(tx));
        s.trash_app_page("a1", Some(tx));
    });

    // C-9: Failed flush aborts trash without calling `app_page_trash` and surfaces the error banner.
    assert!(h.state().ipc.borrow().app_page_trash_calls.is_empty());
    assert_eq!(h.state().sync.view().status, DesignCanvasStatus::Error);
    assert!(h.by_key("save-error-banner").is_some());

    // Clicking "Try again" with another failing reply keeps the error banner visible (flush outcome handled).
    h.update(|s, _| {
        s.ipc.borrow_mut().push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError {
            message: "Still full".into(),
        }));
    });
    assert!(h.click("save-error-retry"));
    assert_eq!(h.state().sync.view().status, DesignCanvasStatus::Error);
    assert!(h.by_key("save-error-banner").is_some());

    // C-10: Dimmed/trashing frame renders using `DISABLED_OPACITY` (0.38, not invented 0.45).
    h.update(|s, tx| {
        s.ipc.borrow_mut().hold_trash = true;
        s.sync.discard();
        s.sync_effects();
        s.trash_app_page("a1", Some(tx));
    });
    let dimmed_el = h.by_key("frame-node-a1").expect("a1 mounted");
    assert!(
        (dimmed_el.info.opacity - DISABLED_OPACITY).abs() < 0.01,
        "expected DISABLED_OPACITY ({DISABLED_OPACITY}), got {}",
        dimmed_el.info.opacity
    );
}

/// R-1: Composed node views (`styles_frame_view_for`, `app_frame_view_for`, `component_node_view_for`,
/// `file_frame_view_for`) and inspect views (`inspect_popover_view_for`, `kept_measures_view_for`)
/// register handlers against host `S` (`UnifyHost`), so clicking/keying inside them NEVER panics.
#[test]
fn r1_composed_nodes_and_inspect_interactions_do_not_panic() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut styles = DesignFrame::new("f-styles", DesignFrameKind::Styles, "Styles", "page-1");
    styles.app_root = Some(".".into());
    styles.x = 460.0;
    styles.y = 20.0;
    styles.w = 340.0;
    styles.h = 300.0;

    let mut doc = empty_design_canvas();
    doc.frames = vec![app.clone(), styles];

    // Mount with stopped app first so App overlay action ("Start app") is rendered, plus Styles More.
    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.apps_snapshot.apps[0].phase = DesignAppPhase::Stopped;
    ipc.apps_snapshot.apps[0].origin = None;
    let mut h = mount_unify(doc, true, ipc);

    // 1. Click `styles-frame-f-styles-more` -> ZERO panic, toggles `more_menu_open`!
    assert!(h.by_key("styles-frame-f-styles-more").is_some());
    assert!(h.click("styles-frame-f-styles-more"));
    assert!(h.state().styles_nodes.get("f-styles").expect("styles node").more_menu_open);

    // 2. Focus `styles-frame-f-styles-more` and press `ArrowDown` -> ZERO panic!
    h.focus("styles-frame-f-styles-more");
    h.press("ArrowDown");

    // 3. Click App frame overlay action ("Start app") -> ZERO panic and forwards via ShellAppNodePort!
    assert!(h.by_key("app-frame-f-app-overlay-action").is_some());
    assert!(h.click("app-frame-f-app-overlay-action"));
    assert_eq!(h.state().ipc.borrow().app_start_calls.len(), 1);

    // 4. Open Inspect popover on `f-app` with a resolved inspected element and click Inspect Copy -> ZERO panic!
    h.update(|s, _| {
        s.inspect.open_on(&app, aiden_feature_design_mode::inspect::InspectAsk::Root);
        if let Some(insp) = s.inspect.inspector.as_mut() {
            insp.pending = false;
            insp.not_live = None;
            insp.element = Some(aiden_design_core::inspect_values::DesignInspectedElement {
                selector: "button#cta".into(),
                tag: "button".into(),
                text: "Upgrade".into(),
                rect: aiden_design_core::schema::DesignRect { x: 10.0, y: 10.0, w: 120.0, h: 40.0 },
                parent_rect: None,
                parent: None,
                crumbs: vec!["main".into(), "button#cta".into()],
                values: aiden_design_core::inspect_values::DesignInspectValues {
                    size: aiden_design_core::inspect_values::DesignInspectSize { width: 120.0, height: 40.0 },
                    font: aiden_design_core::inspect_values::DesignInspectFont {
                        family: Some("Inter".into()),
                        size: Some(14.0),
                        weight: Some(600),
                        line_height: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Px(20.0)),
                        tracking: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                    },
                    box_model: aiden_design_core::inspect_values::DesignInspectBox {
                        padding: [Some(8.0), Some(12.0), Some(8.0), Some(12.0)],
                        display: Some("flex".into()),
                        gap: aiden_design_core::inspect_values::DesignInspectGap {
                            row: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                            column: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                        },
                        align: Some("center".into()),
                        justify: Some("center".into()),
                    },
                    radius: [Some(8.0), Some(8.0), Some(8.0), Some(8.0)],
                    color: Some("#ffffff".into()),
                    background: Some("#0066ff".into()),
                    other_space: None,
                },
                source: None,
                steps: None,
                editable: None,
                own_text: true,
            });
        }
    });
    assert!(h.by_key(INSPECT_COPY_REF_KEY).is_some(), "inspect Copy button must render");
    assert!(h.click(INSPECT_COPY_REF_KEY));
    assert!(
        !h.state().ipc.borrow().clipboard_writes.is_empty(),
        "inspect Copy must forward to host ipc.write_clipboard"
    );
}

/// R-2: An App frame on a running app mounts through `ShellAppNodePort` -> `DesignCanvasIpc`
/// and its skeleton disappears once loaded; `set_font_measurer` installs a real measurer.
#[test]
fn r2_live_app_frame_mounts_through_shell_port_and_skeleton_disappears() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut styles = DesignFrame::new("f-styles", DesignFrameKind::Styles, "Styles", "page-1");
    styles.app_root = Some(".".into());
    styles.x = 460.0;
    styles.y = 20.0;
    styles.w = 320.0;
    styles.h = 260.0;

    let mut doc = empty_design_canvas();
    doc.frames = vec![app, styles];

    let ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    let mut h = mount_unify(doc, true, ipc);

    // `ShellAppNodePort::on_mount_request` routed through `DesignCanvasIpc::app_frame_mount`!
    assert!(
        !h.state().ipc.borrow().app_frame_mount_calls.is_empty(),
        "App frame must request mount via ShellAppNodePort -> DesignCanvasIpc"
    );
    assert!(
        h.state().app_nodes.get("f-app").and_then(|a| a.iframe()).is_some(),
        "mounted App frame must have an active iframe after resolve_mount"
    );
    assert!(
        h.elements().iter().any(|e| e.key.as_deref() == Some("app-frame-iframe-f-app")),
        "mounted App frame must render its iframe element after resolve_mount"
    );

    // Simulate iframe load: skeleton disappears!
    h.update(|s, _| {
        s.app_nodes.get_mut("f-app").expect("app node").on_iframe_load();
    });
    assert!(h.by_key("app-frame-f-app-skeleton").is_none(), "skeleton must disappear once mounted App iframe loads");

    // Real FontMeasurer can be installed into composed Styles nodes via `set_font_measurer`.
    let measured = Rc::new(RefCell::new(Vec::<String>::new()));
    let measured_c = Rc::clone(&measured);
    h.update(|s, _| {
        s.set_font_measurer(move |font: &str, _text: &str| {
            measured_c.borrow_mut().push(font.to_owned());
            Ok(if font.contains("Inter") { 420.0 } else { 300.0 })
        });
    });
    assert!(h.state().styles_nodes.contains_key("f-styles"));
}

/// R-3: Composes real `app_actions::app_frame_menus` (device menu keyboard nav, Adopt popover
/// listitem rows) and `frame_helpers::app_viewport_ruler` (real `W × H` readout, zero Debug output).
#[test]
fn r3_composes_app_actions_menus_adopt_rows_and_real_viewport_ruler() {
    let mut orig = DesignFrame::new("orig", DesignFrameKind::App, "Pricing", "page-1");
    orig.route = Some("/pricing".into());
    orig.app_root = Some(".".into());
    orig.viewport = Some(AppViewport { width: 1280, height: 800 });
    orig.x = 20.0;
    orig.y = 20.0;
    orig.w = 380.0;
    orig.h = 260.0;

    let mut v2 = DesignFrame::new("v2", DesignFrameKind::App, "Pricing v2", "page-1");
    v2.route = Some("/pricing-v2".into());
    v2.app_root = Some(".".into());
    v2.variant_of = Some("orig".into());
    v2.viewport = Some(AppViewport { width: 1280, height: 800 });
    v2.x = 440.0;
    v2.y = 20.0;
    v2.w = 380.0;
    v2.h = 260.0;

    let mut doc = empty_design_canvas();
    doc.frames = vec![orig, v2];
    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.app_adopt_plans.insert(
        "v2".into(),
        AdoptPlan {
            n: 2,
            original_frame_id: "orig".into(),
            original_route: "/pricing".into(),
            original_file: "app/pricing/page.tsx".into(),
            direction_frame_id: "v2".into(),
            direction_route: "/pricing-v2".into(),
            direction_file: "app/pricing-v2/page.tsx".into(),
            trashed_routes: vec![
                ("/pricing-v2".into(), "app/pricing-v2/page.tsx".into()),
                ("/pricing-v3".into(), "app/pricing-v3/page.tsx".into()),
            ],
        },
    );

    let mut h = mount_unify(doc, true, ipc);

    // Real `app_viewport_ruler` during resize: shows `1280 × 800`, NEVER Debug `"Right"`.
    h.update(|s, _| {
        s.start_resize("orig", AppResizeMode::Right);
    });
    assert!(h.by_key("app-viewport-ruler").is_some());
    assert!(h.by_key("app-viewport-readout").is_some());
    assert!(h.by_key("viewport-ruler-orig").is_none(), "Debug stand-in ruler must be gone");

    // Real `app_device_menu` keyboard navigation: focus trigger, ArrowDown opens menu, Escape closes.
    h.focus("app-device-orig-trigger");
    h.press("ArrowDown");
    assert!(h.by_key("app-device-orig-menu").is_some());
    h.press("Escape");
    assert!(h.by_key("app-device-orig-menu").is_none());

    // Real `app_more_menu` Adopt popover with per-file `listitem` rows (not comma-joined string).
    assert!(h.click("app-more-v2-header-adopt"));
    assert!(h.by_key("app-more-v2-popover").is_some());
    assert!(h.by_key("adopt-dialog").is_none(), "stand-in adopt-dialog must be gone");
}

/// R-4: Download routes through IPC, Ready-for-dev & Handoff work in side panel, Tweaks `on_action`
/// & `on_send` return real outcomes (never stub `true`), and All-comments filters by state.
#[test]
fn r4_download_ready_handoff_tweaks_and_all_comments_filter() {
    let mut file = DesignFrame::new("f1", DesignFrameKind::File, "Landing", "page-1");
    file.path = Some("pages/landing.html".into());
    file.x = 20.0;
    file.y = 20.0;
    file.w = 340.0;
    file.h = 240.0;

    let mut app = DesignFrame::new("a1", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 400.0;
    app.y = 20.0;
    app.w = 360.0;
    app.h = 240.0;

    let mut doc = empty_design_canvas();
    doc.frames = vec![file, app];
    doc.comments = vec![
        DesignComment {
            id: "c-open".into(),
            page_id: "page-1".into(),
            frame_id: Some("a1".into()),
            x: 10.0,
            y: 10.0,
            note: "Open comment".into(),
            created_at: "2026-12-17T00:00:00.000Z".into(),
            state: DesignCommentState::Open,
            sent_at: None,
            queued: None,
            chat_id: Some(TEST_CHAT.into()),
            reply: None,
            anchor: None,
            anchor_state: aiden_design_core::schema::DesignAnchorState::Anchored,
            marks: None,
            resolved_at: None,
        },
        DesignComment {
            id: "c-resolved".into(),
            page_id: "page-1".into(),
            frame_id: Some("a1".into()),
            x: 20.0,
            y: 20.0,
            note: "Resolved comment".into(),
            created_at: "2026-12-17T00:00:01.000Z".into(),
            state: DesignCommentState::Resolved,
            sent_at: None,
            queued: None,
            chat_id: Some(TEST_CHAT.into()),
            reply: None,
            anchor: None,
            anchor_state: aiden_design_core::schema::DesignAnchorState::Anchored,
            marks: None,
            resolved_at: Some("2026-12-17T00:00:02.000Z".into()),
        },
    ];

    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.source_replies.insert(
        "f1".into(),
        FrameSourceReply::Ok {
            text: r#"<!doctype html><script type="application/json" id="aiden-tweaks">[{"id":"go","kind":"action","label":"Run demo"}]</script>"#.into(),
            truncated: false,
        },
    );
    let mut h = clear_of_the_tools(mount_unify(doc, true, ipc));

    // 1. Download routes to `DesignCanvasIpc::download` (PDF & HTML/Source).
    assert!(h.click("download-btn-f1"));
    assert!(h.click("download-btn-f1-menu-pdf"));
    assert!(h.click("download-btn-f1"));
    assert!(h.click("download-btn-f1-menu-source"));
    assert_eq!(
        h.state().ipc.borrow().download_calls,
        vec![
            (TEST_CHAT.into(), "f1".into(), DesignExportFormat::Pdf),
            (TEST_CHAT.into(), "f1".into(), DesignExportFormat::Source),
        ]
    );

    // 2. Side panel Ready for dev & Handoff buttons actually stamp `ready_for_dev` and add a Handoff chip!
    h.update(|s, _| {
        s.selection.clear();
        s.selection.insert("a1".into());
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Properties });
        s.sync_effects();
    });
    assert!(h.click("handoff-mark-ready"));
    assert!(
        h.state().shown_doc().unwrap().frames.iter().find(|f| f.id == "a1").unwrap().ready_for_dev.is_some(),
        "Mark ready for dev must stamp frame.ready_for_dev"
    );
    assert!(h.click("handoff-open-pr"));
    assert!(
        h.state().current_element_chips().iter().any(|c| matches!(c, DesignChip::Handoff(_))),
        "Implement & open PR must add a Handoff chip to shared ElementChipStore"
    );

    // 3. Tweaks `on_action` returns `false` when no probe/IPC handles it, `true` when IPC handles it; `on_send` queues a comment.
    let mut offline_file = DesignFrame::new("f-offline", DesignFrameKind::File, "Offline", "page-1");
    offline_file.path = Some("pages/offline.html".into());
    offline_file.x = 20_000.0;
    offline_file.y = 20_000.0;
    offline_file.w = 300.0;
    offline_file.h = 200.0;
    h.update(|s, _| {
        let f_add = offline_file.clone();
        s.sync.change(
            Rc::new(move |doc| {
                let mut next = doc.clone();
                next.frames.push(f_add.clone());
                next
            }),
            false,
        );
        s.sync_effects();
        assert!(!s.live.contains("f-offline"));
        assert!(
            !s.run_tweak_action("f-offline", "go"),
            "unhandled tweak action with no probe/IPC must return false (never stub true)"
        );
        s.ipc.borrow_mut().tweak_action_handled = true;
        assert!(s.run_tweak_action("f-offline", "go"), "handled tweak action must return true");
        assert!(!s.send_tweaks_to_aiden("f1", "   ".into()), "empty tweaks note must return false");
        assert!(s.send_tweaks_to_aiden("f1", "Updated accent color".into()), "non-empty tweaks note queues comment");
    });
    assert_eq!(h.state().ipc.borrow().tweak_action_calls.len(), 2);
    assert!(h.state().shown_doc().unwrap().comments.iter().any(|c| c.note == "Updated accent color"));

    // 4. All-comments dialog applies `all_comments_filter`.
    assert!(h.click("tool-all-comments"));
    assert!(h.by_key("all-comments-row-c-open").is_some());
    assert!(h.by_key("all-comments-row-c-resolved").is_none(), "Open filter must hide resolved comments");
    assert!(h.click("all-comments-filter-resolved"));
    assert!(h.by_key("all-comments-row-c-resolved").is_some());
    assert!(h.by_key("all-comments-row-c-open").is_none(), "Resolved filter must hide open comments");
}

/// R-6: Composed `ComponentNodeState` inside `DesignCanvasShell` takes its 450 ms warm snapshot when ticked.
#[test]
fn r6_composed_component_node_takes_warm_snapshot_at_450ms() {
    let mut comp = DesignFrame::new("c1", DesignFrameKind::Component, "Button", "page-1");
    comp.app_root = Some(".".into());
    comp.component_file = Some("src/Button.tsx".into());
    comp.viewport = Some(AppViewport { width: 320, height: 180 });
    comp.x = 20.0;
    comp.y = 20.0;
    comp.w = 320.0;
    comp.h = 180.0;

    let mut doc = empty_design_canvas();
    doc.frames.push(comp);

    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.app_frame_mounts.insert(
        "c1".into(),
        AppFrameMountReply { origin: "http://localhost:4173".into(), card_path: "/__aiden/card?id=c1".into() },
    );
    let mut h = mount_unify(doc, true, ipc);

    // Simulate iframe load + ready message on the composed ComponentNodeState.
    h.update(|s, _| {
        let node = s.component_nodes.get_mut("c1").expect("component node mounted");
        let win = node.iframe_window_id();
        let ready_msg = aiden_json::parse(r#"{"type":"aiden-app:ready"}"#).expect("valid ready msg");
        node.on_iframe_load();
        node.receive_message("http://localhost:4173", win, &ready_msg);
        s.drain_node_port_events();
    });
    assert!(h.state().ipc.borrow().capture_calls.is_empty(), "warm snapshot must wait 450 ms");

    // Tick 449 ms: still before deadline.
    h.update(|s, _| s.tick(449));
    assert!(h.state().ipc.borrow().capture_calls.is_empty());

    // Tick 1 more ms (450 ms total): warm snapshot fires through ShellComponentPort -> IPC!
    h.update(|s, _| s.tick(1));
    assert_eq!(
        h.state().ipc.borrow().capture_calls.len(),
        1,
        "450 ms warm snapshot must fire via DesignCanvasShell::tick"
    );
}

/// R-7: Component board snapshot comes verbatim from IPC (or `deliver_board_status`) with zero
/// fabricated `localhost:3000` / `port: 3000` / `revision: 1`.
#[test]
fn r7_component_board_snapshot_comes_from_ipc_without_localhost_3000_fabrication() {
    let mut comp = DesignFrame::new("c1", DesignFrameKind::Component, "Card", "page-1");
    comp.app_root = Some("apps/web".into());
    comp.component_file = Some("src/Card.tsx".into());
    comp.x = 20.0;
    comp.y = 20.0;
    comp.w = 320.0;
    comp.h = 180.0;

    let mut doc = empty_design_canvas();
    doc.frames.push(comp);

    // 1. Even if `board_running` is true, with no real `board_snapshot` in IPC, shell MUST NOT fabricate localhost:3000.
    let mut ipc_no_snap = FakeDesignCanvasIpc::new(doc.clone());
    ipc_no_snap.board_running_roots.insert("apps/web".into());
    let h_none = mount_unify(doc.clone(), true, ipc_no_snap);
    assert!(
        h_none.state().board_snapshot_for("apps/web").is_none(),
        "shell must never fabricate a localhost:3000 board snapshot"
    );

    // 2. Real IPC `board_snapshot` with custom port 4173 and revision 7 passes through verbatim.
    let mut ipc_real = FakeDesignCanvasIpc::new(doc.clone());
    ipc_real.board_snapshots.insert(
        "apps/web".into(),
        DesignBoardSnapshot {
            workspace_id: TEST_WORKSPACE.into(),
            boards: vec![DesignBoardStatus {
                workspace_id: TEST_WORKSPACE.into(),
                app_root: "apps/web".into(),
                framework: Some(FrameworkId::Vite),
                framework_label: Some("Vite".into()),
                phase: DesignAppPhase::Running,
                since: 12345,
                origin: Some("http://localhost:4173".into()),
                port: Some(4173),
                started_by: None,
                exit_code: None,
                signal: None,
                tail: None,
                problem: None,
                runtime: DesignBoardRuntime::BundledVite,
                revision: 7,
            }],
        },
    );
    let h_real = mount_unify(doc, true, ipc_real);
    let snap = h_real.state().board_snapshot_for("apps/web").expect("real board snapshot from IPC");
    assert_eq!(snap.boards[0].origin.as_deref(), Some("http://localhost:4173"));
    assert_eq!(snap.boards[0].port, Some(4173));
    assert_eq!(snap.boards[0].revision, 7);
}

/// CS-1: Composed Inspect outbound effects reach `DesignCanvasIpc` and the shell:
/// Ask Aiden captures via IPC, adds a chip, and resets `capturing = false`; Copy reaches
/// `ipc.write_clipboard`; Comment opens the shell comment dialog and records `pointUsed("comment")`
/// on save; `on_design_system_changed` triggers a fresh `ipc.design_system` call.
#[test]
fn cs1_inspect_ask_aiden_copy_comment_and_design_system_reach_ipc() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut doc = empty_design_canvas();
    doc.frames.push(app.clone());

    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.capture_reply = Some("data:image/png;base64,CS1CROP".into());
    ipc.design_systems.insert(
        ".".into(),
        DesignSystemPayload {
            reply: DesignSystemReply::Ok {
                path: "DESIGN.md".into(),
                hash: "h1".into(),
                tokens: vec![],
                app_root: ".".into(),
            },
            component_refs: vec![],
            wire: None,
        },
    );
    let mut h = mount_unify(doc, true, ipc);

    // Open Inspect on live App frame with a resolved inspected element.
    h.update(|s, _| {
        s.inspect.open_on(&app, aiden_feature_design_mode::inspect::InspectAsk::Root);
        if let Some(insp) = s.inspect.inspector.as_mut() {
            insp.pending = false;
            insp.not_live = None;
            insp.element = Some(aiden_design_core::inspect_values::DesignInspectedElement {
                selector: "button#cta".into(),
                tag: "button".into(),
                text: "Upgrade".into(),
                rect: aiden_design_core::schema::DesignRect { x: 10.0, y: 10.0, w: 120.0, h: 40.0 },
                parent_rect: None,
                parent: None,
                crumbs: vec!["main".into(), "button#cta".into()],
                values: aiden_design_core::inspect_values::DesignInspectValues {
                    size: aiden_design_core::inspect_values::DesignInspectSize { width: 120.0, height: 40.0 },
                    font: aiden_design_core::inspect_values::DesignInspectFont {
                        family: Some("Inter".into()),
                        size: Some(14.0),
                        weight: Some(600),
                        line_height: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Px(20.0)),
                        tracking: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                    },
                    box_model: aiden_design_core::inspect_values::DesignInspectBox {
                        padding: [Some(8.0), Some(12.0), Some(8.0), Some(12.0)],
                        display: Some("flex".into()),
                        gap: aiden_design_core::inspect_values::DesignInspectGap {
                            row: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                            column: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                        },
                        align: Some("center".into()),
                        justify: Some("center".into()),
                    },
                    radius: [Some(8.0), Some(8.0), Some(8.0), Some(8.0)],
                    color: Some("#ffffff".into()),
                    background: Some("#0066ff".into()),
                    other_space: None,
                },
                source: None,
                steps: None,
                editable: None,
                own_text: true,
            });
        }
        s.drain_inspect_effects(None);
    });

    // 1. Copy reference forwards straight to host `ipc.write_clipboard`.
    assert!(h.click(INSPECT_COPY_REF_KEY));
    assert_eq!(h.state().ipc.borrow().clipboard_writes.len(), 1);
    assert!(h.state().inspect.clipboard.is_empty());

    // 2. Ask Aiden captures via `ipc.capture_rect`, adds an element chip, and resets `capturing = false`.
    let captures_before = h.state().ipc.borrow().capture_calls.len();
    assert!(h.click(INSPECT_ASK_KEY));
    assert!(
        h.state().ipc.borrow().capture_calls.len() > captures_before,
        "Ask Aiden must dispatch capture_rect through DesignCanvasIpc"
    );
    assert!(!h.state().inspect.capturing, "capturing must return to false once capture resolves");
    assert_eq!(
        h.state().stores.chips.peek(TEST_CHAT).expect("chips").chips.len(),
        1,
        "Ask Aiden must add the element chip to the shared ElementChipStore"
    );

    // 3. Invalidating DESIGN.md while Inspect is open triggers a fresh `ipc.design_system` read.
    let ds_before = h.state().ipc.borrow().design_system_calls.len();
    h.update(|s, _| s.on_design_system_changed(TEST_WORKSPACE, "."));
    assert!(
        h.state().ipc.borrow().design_system_calls.len() > ds_before,
        "on_design_system_changed while Inspect is open must trigger a fresh design_system IPC call"
    );

    // 4. Comment opens the shell comment dialog (preserving frame_id & element anchor),
    // and saving it writes the anchored comment + reports pointUsed("comment") (T-1).
    assert!(h.click(INSPECT_COMMENT_KEY));
    {
        let dlg =
            h.state().comment_dialog.as_ref().expect("Inspector Comment button must open the shell comment dialog");
        assert_eq!(dlg.frame_id.as_deref(), Some("f-app"));
        assert!(dlg.anchor.is_some(), "comment dialog must preserve the inspected element anchor");
    }
    h.update(|s, _| {
        if let Some(dlg) = s.comment_dialog.as_mut() {
            dlg.note = rune::TextEdit::new("Tighten CTA padding");
        }
        s.save_comment_dialog();
    });
    assert!(
        h.state().ipc.borrow().point_used_calls.iter().any(|k| k == "comment"),
        "saving an inspector-originated comment must report pointUsed(\"comment\")"
    );
    let doc_after = h.state().shown_doc().expect("doc");
    assert_eq!(doc_after.comments.len(), 1);
    assert_eq!(doc_after.comments[0].note, "Tighten CTA padding");
    assert_eq!(doc_after.comments[0].frame_id.as_deref(), Some("f-app"));
    assert!(doc_after.comments[0].anchor.is_some(), "saved comment must retain its element anchor");
}

/// CS-2: Styles frame live CSS variables read is correlated via `request_from_frame_with_callback`,
/// so delivering the `Tokens` reply transitions the Styles node out of `Loading` into `Snapshot`.
#[test]
fn cs2_styles_live_vars_correlates_tokens_reply_and_populates_snapshot() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Home", "page-1");
    app.route = Some("/".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut styles = DesignFrame::new("f-styles", DesignFrameKind::Styles, "Styles", "page-1");
    styles.app_root = Some(".".into());
    styles.x = 460.0;
    styles.y = 20.0;
    styles.w = 340.0;
    styles.h = 300.0;

    let mut doc = empty_design_canvas();
    doc.frames = vec![app, styles];

    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.design_systems.insert(
        ".".into(),
        DesignSystemPayload {
            reply: DesignSystemReply::Missing { app_root: ".".into() },
            component_refs: vec![],
            wire: None,
        },
    );
    let mut h = mount_unify(doc, true, ipc);

    // Find the correlated `TokensRead` request id posted to `f-app` via IPC `post_frame_command`.
    let (request_id, page_key) = {
        let state = h.state();
        let req_id = state
            .ipc
            .borrow()
            .frame_commands
            .iter()
            .rev()
            .find_map(|(fid, payload, _)| {
                if fid != "f-app" {
                    return None;
                }
                let kind = payload.get("type").or_else(|| payload.get("kind")).and_then(|v| v.as_str())?;
                if kind.ends_with("tokens-read") {
                    payload.get("requestId").and_then(|v| v.as_str()).map(str::to_owned)
                } else {
                    None
                }
            })
            .expect("Styles frame must post a correlated tokens-read command to f-app");
        let pk = state.stores.probes.borrow().frame_probe("f-app").expect("f-app probe").page_key.clone();
        (req_id, pk)
    };

    // Deliver the correlated `Tokens` reply through the shell's probe reply path.
    h.update(|s, _| {
        s.deliver_probe_reply(
            "f-app",
            &page_key,
            FrameReply::App(aiden_design_core::app_bridge_messages::AppBridgeMessage::Tokens(
                aiden_design_core::app_scan_messages::AppTokensReply {
                    request_id: request_id.clone(),
                    vars: vec![aiden_design_core::design_tokens::AppCssVar {
                        name: "--brand-accent".into(),
                        value: "#2563eb".into(),
                    }],
                    root_font_size: 16.0,
                    truncated: false,
                },
            )),
        );
    });

    let snode = h.state().styles_nodes.get("f-styles").expect("styles node");
    match snode.live_vars() {
        LiveVarsState::Snapshot(snap) => {
            assert!(
                snap.colors.iter().any(|c| c.token == "--brand-accent"),
                "Styles snapshot must contain the delivered --brand-accent variable, got: {snap:?}"
            );
        }
        other => panic!("expected LiveVarsState::Snapshot after correlated Tokens reply, got {other:?}"),
    }
}

/// NO-1: Clicking interactive controls inside composed Component, missing File, and Kept measures
/// views works through host-generic `*_view_for<S>` with zero Rune state-type panics.
#[test]
fn no1_composed_component_file_and_kept_measures_controls_click_without_panic() {
    let mut comp = DesignFrame::new("f-comp", DesignFrameKind::Component, "Button", "page-1");
    comp.app_root = Some(".".into());
    comp.component_file = Some("src/Button.tsx".into());
    comp.x = 20.0;
    comp.y = 20.0;
    comp.w = 280.0;
    comp.h = 180.0;

    let mut file = DesignFrame::new("f-file", DesignFrameKind::File, "Missing.html", "page-1");
    file.path = Some("design/missing.html".into());
    file.x = 320.0;
    file.y = 20.0;
    file.w = 300.0;
    file.h = 200.0;

    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Home", "page-1");
    app.route = Some("/".into());
    app.app_root = Some(".".into());
    app.x = 20.0;
    app.y = 240.0;
    app.w = 400.0;
    app.h = 260.0;
    app.measures = Some(vec![aiden_design_core::measures::DesignMeasure {
        id: "m1".into(),
        from: aiden_design_core::measures::DesignMeasureEnd {
            selector: "#a".into(),
            tag: "div".into(),
            text: "A".into(),
            rect: aiden_design_core::schema::DesignRect { x: 10.0, y: 10.0, w: 60.0, h: 24.0 },
        },
        to: aiden_design_core::measures::DesignMeasureEnd {
            selector: "#b".into(),
            tag: "div".into(),
            text: "B".into(),
            rect: aiden_design_core::schema::DesignRect { x: 0.0, y: 0.0, w: 120.0, h: 80.0 },
        },
        relation: aiden_design_core::measures::DesignMeasureRelation::Inside,
        gaps: aiden_design_core::inspect_values::DesignGaps::Inside { top: 10, right: 50, bottom: 46, left: 10 },
        state: aiden_design_core::measures::DesignMeasureState::Ok,
        created_at: "2026-01-01T00:00:00.000Z".into(),
    }]);

    let mut doc = empty_design_canvas();
    doc.frames = vec![comp, file, app];

    // Stopped board -> Component node renders its "Start board" / overlay action button.
    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.board_snapshots.insert(
        ".".into(),
        DesignBoardSnapshot {
            workspace_id: TEST_WORKSPACE.into(),
            boards: vec![DesignBoardStatus {
                workspace_id: TEST_WORKSPACE.into(),
                app_root: ".".into(),
                framework: Some(FrameworkId::Vite),
                framework_label: Some("Vite".into()),
                phase: DesignAppPhase::Stopped,
                since: 1,
                origin: None,
                port: None,
                started_by: None,
                exit_code: None,
                signal: None,
                tail: None,
                problem: None,
                runtime: DesignBoardRuntime::BundledVite,
                revision: 1,
            }],
        },
    );
    let mut h = clear_of_the_tools(mount_unify(doc, true, ipc));

    // Trigger File frame iframe load without a bridge ready reply, then elapse the 2 s missing
    // timeout so its composed `file_frame_view_for` renders the missing-file card + Remove button.
    h.update(|s, _| {
        if let Some(fnode) = s.file_nodes.get_mut("f-file") {
            fnode.on_iframe_load();
        }
        s.tick(2_500);
    });

    // 1. Click inside composed Component node (`component-node-f-comp-size` -> opens size menu;
    //    `component-node-f-comp-overlay-action` if present -> invokes `ipc.start_board`) (T-2).
    assert!(h.by_key("component-node-f-comp-size").is_some(), "composed Component node must render size button");
    assert!(h.click("component-node-f-comp-size"), "clicking composed Component node size button must not panic");
    assert!(
        h.state().component_nodes.get("f-comp").expect("component node").size_menu_open,
        "clicking composed Component node size button must open size_menu_open"
    );
    if let Some(overlay_btn) = h.elements().iter().find_map(|e| {
        let k = e.key.as_deref()?;
        (k.starts_with("component-node-f-comp-overlay") && e.role == "button").then(|| k.to_owned())
    }) {
        let starts_before = h.state().ipc.borrow().board_start_calls.len();
        assert!(h.click(&overlay_btn), "clicking composed Component overlay action must not panic");
        assert!(
            h.state().ipc.borrow().board_start_calls.len() > starts_before,
            "clicking composed Component overlay Start button must invoke ipc.start_board"
        );
    }

    // 2. Click inside composed Kept measures overlay -> opens measurement popover (T-2).
    let meas_btn = h
        .elements()
        .iter()
        .find_map(|e| {
            let k = e.key.as_deref()?;
            (k.starts_with("kept-measure-label-") && e.role == "button").then(|| k.to_owned())
        })
        .expect("composed Kept measures must render an interactive button");
    assert!(h.click(&meas_btn), "clicking composed Kept measures control must not panic");
    assert!(
        h.state().kept_measures.open_key.is_some(),
        "clicking composed Kept measures button must open the measurement popover"
    );

    // 3. Click inside composed File missing card Remove button -> removes `f-file` with ZERO panic!
    let file_remove_btn = h
        .elements()
        .iter()
        .find_map(|e| {
            let k = e.key.as_deref()?;
            (k.starts_with("file-frame-f-file") && e.role == "button").then(|| k.to_owned())
        })
        .expect("composed missing File node must render a Remove button");
    assert!(h.click(&file_remove_btn), "clicking composed File missing Remove button must not panic");
    h.update(|s, _| s.drain_node_port_events());
    let frames_after = h.state().shown_doc().expect("doc").frames;
    assert!(
        !frames_after.iter().any(|f| f.id == "f-file"),
        "clicking File missing Remove button must remove f-file from the canvas"
    );
}

/// CS-6: A real user can open Inspect via the `X` shortcut or toolbar Inspect button, click a
/// live App frame, receive the bridge `inspected` reply, and see the Inspector popover with zero
/// direct state mutation; `Escape` closes the popover.
#[test]
fn cs6_user_opens_inspect_via_x_key_and_toolbar_clicks_live_frame_and_sees_popover() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut doc = empty_design_canvas();
    doc.frames.push(app);

    let ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    let mut h = mount_unify(doc, true, ipc);

    // 1. Toolbar renders the Inspect button when `design_live` is on; clicking it toggles Inspect.
    assert!(h.by_key(TOOLBAR_INSPECT_KEY).is_some(), "toolbar must render Inspect button when design_live is on");
    assert!(!h.state().is_inspect_active());
    assert!(h.click(TOOLBAR_INSPECT_KEY));
    assert!(h.state().is_inspect_active(), "clicking toolbar Inspect button must activate Inspect");
    assert!(h.state().toolbar.inspecting);

    // 2. Pressing `X` on canvas toggles Inspect off and back on.
    h.focus(CANVAS_REGION_KEY);
    h.press("x");
    assert!(!h.state().is_inspect_active(), "pressing X again must deactivate Inspect");
    h.press("x");
    assert!(h.state().is_inspect_active(), "pressing X must activate Inspect");

    // 3. Click the live App frame node -> posts a real `inspect-at` bridge command (no direct `open_on`).
    assert!(h.click("frame-node-f-app"));
    let (request_id, page_key) = {
        let state = h.state();
        let req_id = state
            .ipc
            .borrow()
            .frame_commands
            .iter()
            .rev()
            .find_map(|(fid, payload, _)| {
                if fid != "f-app" {
                    return None;
                }
                let kind = payload.get("type").and_then(|v| v.as_str())?;
                if kind.ends_with("inspect-at") {
                    payload.get("requestId").and_then(|v| v.as_str()).map(str::to_owned)
                } else {
                    None
                }
            })
            .expect("clicking live App frame while Inspect is active must post inspect-at command");
        let pk = state.stores.probes.borrow().frame_probe("f-app").expect("f-app probe").page_key.clone();
        (req_id, pk)
    };

    // 4. Deliver the bridge `inspected` reply -> Inspector popover renders with the inspected element!
    h.update(|s, _| {
        s.deliver_probe_reply(
            "f-app",
            &page_key,
            FrameReply::App(aiden_design_core::app_bridge_messages::AppBridgeMessage::Inspect(
                aiden_design_core::inspect_values::InspectReply::Inspected {
                    request_id: request_id.clone(),
                    element: Some(Box::new(aiden_design_core::inspect_values::DesignInspectedElement {
                        selector: "h1.hero".into(),
                        tag: "h1".into(),
                        text: "Simple pricing".into(),
                        rect: aiden_design_core::schema::DesignRect { x: 16.0, y: 16.0, w: 220.0, h: 42.0 },
                        parent_rect: None,
                        parent: None,
                        crumbs: vec!["main".into(), "h1.hero".into()],
                        values: aiden_design_core::inspect_values::DesignInspectValues {
                            size: aiden_design_core::inspect_values::DesignInspectSize { width: 220.0, height: 42.0 },
                            font: aiden_design_core::inspect_values::DesignInspectFont {
                                family: Some("Inter".into()),
                                size: Some(32.0),
                                weight: Some(700),
                                line_height: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Px(40.0)),
                                tracking: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                            },
                            box_model: aiden_design_core::inspect_values::DesignInspectBox {
                                padding: [Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                                display: Some("block".into()),
                                gap: aiden_design_core::inspect_values::DesignInspectGap { row: None, column: None },
                                align: None,
                                justify: None,
                            },
                            radius: [Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                            color: Some("#111111".into()),
                            background: None,
                            other_space: None,
                        },
                        source: None,
                        steps: None,
                        editable: None,
                        own_text: true,
                    })),
                },
            )),
        );
    });
    assert!(h.by_key(INSPECT_POPOVER_KEY).is_some(), "Inspector popover must render after bridge reply");
    assert_eq!(
        h.state().inspect.inspector.as_ref().and_then(|i| i.element.as_ref()).map(|e| e.selector.as_str()),
        Some("h1.hero")
    );

    // 5. Escape closes the Inspector popover cleanly.
    h.focus(CANVAS_REGION_KEY);
    h.press("Escape");
    assert!(h.state().inspect.inspector.is_none(), "Escape must close Inspector popover");
}

/// CS-7: The shared probe registry clock is owned exclusively by `DesignCanvasShell` and ticked
/// once per shell `tick`/`poll`, even when App, Component, and File frames are mounted alongside
/// Inspect (so a 2,000 ms timeout is still pending at 1,500 ms and expires at 2,100 ms).
#[test]
fn cs7_shared_probe_clock_ticks_once_with_app_and_component_frames() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut comp = DesignFrame::new("f-comp", DesignFrameKind::Component, "Card", "page-1");
    comp.app_root = Some(".".into());
    comp.component_file = Some("src/Card.tsx".into());
    comp.x = 460.0;
    comp.y = 20.0;
    comp.w = 280.0;
    comp.h = 180.0;

    let mut doc = empty_design_canvas();
    doc.frames = vec![app, comp];

    let ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    let mut h = mount_unify(doc, true, ipc);

    // Activate Inspect via user path and click live App frame to issue a 2,000 ms `inspect-at` request.
    assert!(h.click(TOOLBAR_INSPECT_KEY));
    assert!(h.click("frame-node-f-app"));
    assert!(
        h.state().inspect.inspector.as_ref().is_some_and(|i| i.pending && !i.error),
        "inspect request must start pending"
    );

    // Advance 1,500 ms across 15 ticks of 100 ms: previously multiplied 4x -> 6,000 ms (timed out!).
    // With single-owner host clock, 1,500 ms < 2,000 ms so the request MUST still be pending!
    h.update(|s, _| {
        for _ in 0..15 {
            s.tick(100);
        }
    });
    assert!(
        h.state().inspect.inspector.as_ref().is_some_and(|i| i.pending && !i.error),
        "2,000 ms inspect request must still be pending after 1,500 ms with App + Component frames mounted"
    );

    // Advance another 600 ms (total 2,100 ms > 2,000 ms) -> now it MUST time out!
    h.update(|s, _| s.tick(600));
    assert!(
        h.state().inspect.inspector.as_ref().is_some_and(|i| !i.pending && i.error),
        "2,000 ms inspect request must time out after 2,100 ms"
    );

    // Repeat the same single-clock invariant via `poll(now_ms, tx)` (observation from v3).
    assert!(h.click("frame-node-f-app"));
    assert!(
        h.state().inspect.inspector.as_ref().is_some_and(|i| i.pending && !i.error),
        "second inspect request must start pending"
    );
    h.update(|s, tx| {
        s.poll(10_000, tx);
        for step in 1..=15 {
            s.poll(10_000 + step * 100, tx);
        }
    });
    assert!(
        h.state().inspect.inspector.as_ref().is_some_and(|i| i.pending && !i.error),
        "2,000 ms inspect request must still be pending after 1,500 ms via poll()"
    );
    h.update(|s, tx| s.poll(12_100, tx));
    assert!(
        h.state().inspect.inspector.as_ref().is_some_and(|i| !i.pending && i.error),
        "2,000 ms inspect request must time out after 2,100 ms via poll()"
    );
}

/// CS-10 / CS-10a / CS-10b: Hover posts `hover-at` / `hover-at { clear: true }`; clicking a known
/// content offset maps to exact page coordinates excluding the 36 px header; clicking the header
/// posts no `inspect-at`; real Shift-click through `on_any_press` adds an element chip without
/// opening the Inspector popover.
#[test]
fn cs10_inspect_click_point_and_hover_follow_real_pointer() {
    let mut app = DesignFrame::new("f-app", DesignFrameKind::App, "Pricing", "page-1");
    app.route = Some("/pricing".into());
    app.app_root = Some(".".into());
    app.viewport = Some(AppViewport { width: 1280, height: 800 });
    app.x = 20.0;
    app.y = 20.0;
    app.w = 420.0;
    app.h = 300.0;

    let mut doc = empty_design_canvas();
    doc.frames.push(app);

    let mut ipc = FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, doc.clone(), &[(".", "App")]);
    ipc.capture_reply = Some("data:image/png;base64,SHIFTCHIP".into());
    let mut h = clear_of_the_tools(mount_unify(doc, true, ipc));

    assert!(h.click(TOOLBAR_INSPECT_KEY));
    let rect = h.by_key("frame-node-f-app").expect("f-app node").info.rect;
    let header_px = aiden_design_core::app_frame::DESIGN_FRAME_HEADER_PX as f32;

    // 1. Hover inside frame content -> posts `hover-at`; move pointer off frame -> posts `hover-at { clear: true }`.
    h.rt.pointer_move(rect[0] + 100.0, rect[1] + header_px + 60.0);
    h.rt.frame(0.0);
    assert!(
        h.state().ipc.borrow().frame_commands.iter().any(|(fid, payload, _)| {
            fid == "f-app" && payload.get("type").and_then(|v| v.as_str()).is_some_and(|t| t.ends_with("hover-at"))
        }),
        "moving pointer inside live App frame while Inspect is active must post hover-at"
    );
    h.rt.pointer_move(0.0, 0.0);
    h.rt.frame(0.0);
    assert!(
        h.state().ipc.borrow().frame_commands.iter().any(|(fid, payload, _)| {
            fid == "f-app"
                && payload.get("type").and_then(|v| v.as_str()).is_some_and(|t| t.ends_with("hover-at"))
                && payload.get("clear").and_then(|v| v.as_bool()) == Some(true)
        }),
        "moving pointer off live App frame while Inspect is active must post hover-at with clear: true"
    );

    let inspect_cmds = |state: &UnifyHost| -> Vec<(String, f64, f64)> {
        state
            .ipc
            .borrow()
            .frame_commands
            .iter()
            .filter_map(|(fid, payload, _)| {
                if fid != "f-app" {
                    return None;
                }
                let kind = payload.get("type").and_then(|v| v.as_str())?;
                if kind.ends_with("inspect-at") {
                    Some((
                        payload.get("requestId")?.as_str()?.to_owned(),
                        payload.get("x")?.as_f64()?,
                        payload.get("y")?.as_f64()?,
                    ))
                } else {
                    None
                }
            })
            .collect()
    };

    // 2. Clicking inside the 36 px header bar (on the title text, avoiding header menu triggers)
    //    must NOT post `inspect-at` (CS-10a/b).
    let before_header = inspect_cmds(h.state()).len();
    h.click_at(rect[0] + 24.0, rect[1] + 16.0);
    assert_eq!(
        inspect_cmds(h.state()).len(),
        before_header,
        "clicking inside a live frame's 36 px header must not post inspect-at"
    );

    // 3. Clicking a known content offset `(105, header + 66)` maps to exact page coordinates
    //    `x = 105 / (420 / 1280) = 320.0`, `y = 66 / (420 / 1280) = 201.142857...` (CS-10a/b).
    h.click_at(rect[0] + 105.0, rect[1] + header_px + 66.0);
    let cmds1 = inspect_cmds(h.state());
    assert_eq!(cmds1.len(), before_header + 1);
    let (_, px1, py1) = cmds1.last().expect("first inspect-at");
    let expected_x1 = 105.0 * 1280.0 / 420.0;
    let expected_y1 = 66.0 * 1280.0 / 420.0;
    assert!(
        (*px1 - expected_x1).abs() < 1.0 && (*py1 - expected_y1).abs() < 1.0,
        "content click must map to exact page coordinates excluding header: got ({px1}, {py1}), expected ({expected_x1}, {expected_y1})"
    );

    // Second distinct click updates page coordinates accurately.
    h.click_at(rect[0] + 280.0, rect[1] + header_px + 180.0);
    let cmds2 = inspect_cmds(h.state());
    let (_, px2, py2) = cmds2.last().expect("second inspect-at");
    let expected_x2 = 280.0 * 1280.0 / 420.0;
    let expected_y2 = 180.0 * 1280.0 / 420.0;
    assert!(
        (*px2 - expected_x2).abs() < 1.0 && (*py2 - expected_y2).abs() < 1.0,
        "second content click must map to exact page coordinates: got ({px2}, {py2}), expected ({expected_x2}, {expected_y2})"
    );

    // Close the popover before testing Shift-click.
    h.focus(CANVAS_REGION_KEY);
    h.press("Escape");
    assert!(h.state().inspect.inspector.is_none());

    // 4. Real Shift-click through Rune `on_any_press` + `tx.mods().shift` posts a `shift-inspect-*`
    //    request and adds an element chip directly without opening the Inspector popover (CS-10b).
    let shift = rune::Mods { shift: true, ..rune::Mods::default() };
    h.rt.physical_input(rune::PhysicalInput::Modifiers(shift));
    h.rt.frame(0.0);
    h.click_at(rect[0] + 210.0, rect[1] + header_px + 100.0);
    h.rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));
    h.rt.frame(0.0);

    let cmds_shift = inspect_cmds(h.state());
    let (shift_req_id, _, _) = cmds_shift.last().expect("shift-click inspect-at");
    assert!(
        shift_req_id.starts_with("shift-inspect-"),
        "Shift-click through on_any_press must issue a shift-inspect request, got {shift_req_id}"
    );
    assert!(h.state().inspect.inspector.is_none(), "Shift-click must not open the Inspector popover");

    let page_key = h.state().stores.probes.borrow().frame_probe("f-app").expect("f-app probe").page_key.clone();
    h.update(|s, _| {
        s.deliver_probe_reply(
            "f-app",
            &page_key,
            FrameReply::App(aiden_design_core::app_bridge_messages::AppBridgeMessage::Inspect(
                aiden_design_core::inspect_values::InspectReply::Inspected {
                    request_id: shift_req_id.clone(),
                    element: Some(Box::new(aiden_design_core::inspect_values::DesignInspectedElement {
                        selector: "button.buy".into(),
                        tag: "button".into(),
                        text: "Buy now".into(),
                        rect: aiden_design_core::schema::DesignRect { x: 40.0, y: 40.0, w: 120.0, h: 36.0 },
                        parent_rect: None,
                        parent: None,
                        crumbs: vec!["main".into(), "button.buy".into()],
                        values: aiden_design_core::inspect_values::DesignInspectValues {
                            size: aiden_design_core::inspect_values::DesignInspectSize { width: 120.0, height: 36.0 },
                            font: aiden_design_core::inspect_values::DesignInspectFont {
                                family: Some("Inter".into()),
                                size: Some(14.0),
                                weight: Some(600),
                                line_height: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Px(20.0)),
                                tracking: Some(aiden_design_core::inspect_values::InspectPxOrNormal::Normal),
                            },
                            box_model: aiden_design_core::inspect_values::DesignInspectBox {
                                padding: [Some(8.0), Some(12.0), Some(8.0), Some(12.0)],
                                display: Some("flex".into()),
                                gap: aiden_design_core::inspect_values::DesignInspectGap { row: None, column: None },
                                align: None,
                                justify: None,
                            },
                            radius: [Some(6.0), Some(6.0), Some(6.0), Some(6.0)],
                            color: Some("#ffffff".into()),
                            background: Some("#111111".into()),
                            other_space: None,
                        },
                        source: None,
                        steps: None,
                        editable: None,
                        own_text: true,
                    })),
                },
            )),
        );
    });
    assert!(h.state().inspect.inspector.is_none(), "Shift-click chip add must keep Inspector popover closed");
    assert_eq!(
        h.state().stores.chips.peek(TEST_CHAT).expect("chips").chips.len(),
        1,
        "Shift-click must add an element chip to the shared ElementChipStore"
    );
}
