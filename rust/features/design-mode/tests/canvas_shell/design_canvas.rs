//! port-of: renderer/design/design-canvas.test.tsx

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_devices::AppDevice;
use aiden_design_core::app_frame::{AppResizeMode, AppViewport};
use aiden_design_core::app_frame_errors::{DesignAppFrameErrorAt, PageErrorKind};
use aiden_design_core::app_scan_messages::{AppScanReply, AppTokensReply};
use aiden_design_core::consistency::OffScaleExample;
use aiden_design_core::design_tokens::{AppCssVar, DesignMdTokenWire, ScanExample, ScanGroup, ScanProperty};
use aiden_design_core::element_chips::DesignChip;
use aiden_design_core::inspect_values::{
    DesignGaps, DesignInspectBox, DesignInspectFont, DesignInspectGap, DesignInspectSize, DesignInspectValues,
    DesignInspectedElement,
};
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
use aiden_design_core::schema::{
    DesignCanvas, DesignComment, DesignCommentState, DesignFrame, DesignFrameKind, DesignPage, DesignRect,
    DesignViewport, empty_design_canvas,
};
use aiden_design_core::styles_frame::{StylesComponentRef, StylesComponentRefStatus};
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::{CANVAS_REGION_KEY, CanvasFocusRequest};
use aiden_feature_design_mode::canvas_core::canvas_keymap::CanvasKeyEvent;
use aiden_feature_design_mode::canvas_core::consistency_check::DesignSystemReply;
use aiden_feature_design_mode::canvas_shell::design_canvas_state::{
    AdoptOpener, AdoptPlan, AdoptStatus, AppAdoptReply, AppFrameMountReply, AppMoreLayer, AppPageTrashReply,
    AppPageVariantReply, ArtifactSrcReply, CopyImageReply, DesignCanvasShell, DesignPanelState, DesignPanelTab,
    DesignSystemPayload, FrameProbe, FrameProbeKind, GrantReply, PANEL_STORAGE_KEY, PageFileOutcomeEvent,
    PickFileReply, PlaceComponentsReply, PlaceStylesReply,
};
use aiden_feature_design_mode::canvas_shell::design_canvas_sync::{
    DESIGN_CANVAS_SAVE_DELAY_MS, DesignCanvasSaveReply, DesignCanvasUpdatedEvent,
};
use aiden_feature_design_mode::canvas_shell::design_canvas_view::{
    HasDesignCanvasShell, design_canvas_view_with, handle_design_canvas_global_key,
};
use aiden_feature_design_mode::canvas_shell::design_view::{DESIGN_VIEW_REPORT_DELAY_MS, KeptDesignView};
use aiden_feature_design_mode::frame_helpers::app_frame_error_card::ErrorCardSource;
use aiden_feature_design_mode::frame_helpers::frame_probe::{FrameCommand, FrameEvent, FrameReply};
use aiden_feature_design_mode::frame_helpers::frame_snapshots::{FrameSnapshotKey, FrameSnapshotSource};
use aiden_feature_design_mode::inspect::{InspectAsk, KEPT_MEASURE_POPOVER_KEY, KEPT_MEASURE_REMOVE_KEY};
use aiden_rune_test::Harness;

use crate::support::{
    ComposerAndCanvasHost, FakeDesignCanvasIpc, ScriptedSaveReply, composer_and_canvas_view, test_theme,
};

const TEST_WORKSPACE: &str = "ws-1";
const TEST_CHAT: &str = "chat-1";

pub(super) struct ShellTestHost {
    pub(super) shell: DesignCanvasShell,
    pub(super) ipc: Rc<RefCell<FakeDesignCanvasIpc>>,
}

impl HasDesignCanvasShell for ShellTestHost {
    fn shell(&self) -> &DesignCanvasShell {
        &self.shell
    }

    fn shell_mut(&mut self) -> &mut DesignCanvasShell {
        &mut self.shell
    }
}

impl Deref for ShellTestHost {
    type Target = DesignCanvasShell;
    fn deref(&self) -> &Self::Target {
        &self.shell
    }
}

impl DerefMut for ShellTestHost {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shell
    }
}

impl ShellTestHost {
    fn push_save_reply(&self, reply: ScriptedSaveReply) {
        self.ipc.borrow_mut().push_save_reply(reply);
    }

    fn last_saved_doc(&self) -> Option<DesignCanvas> {
        self.ipc.borrow().save_calls.last().map(|c| c.doc.clone())
    }
}

fn make_frame(id: &str, kind: DesignFrameKind, title: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, kind, title, "page-1");
    f.w = 400.0;
    f.h = 300.0;
    f
}

pub(super) fn file_frame(id: &str, path: &str, title: &str, x: f64, y: f64) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::File, title);
    f.path = Some(path.into());
    f.x = x;
    f.y = y;
    f.w = 1280.0;
    f.h = 800.0;
    f
}

pub(super) fn note_frame(id: &str, title: &str, text: &str, x: f64, y: f64) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::Note, title);
    f.text = Some(text.into());
    f.x = x;
    f.y = y;
    f.w = 240.0;
    f.h = 160.0;
    f
}

fn group_frame(id: &str, title: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::Group, title);
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f
}

fn app_frame(id: &str, route: &str, title: &str, x: f64, y: f64) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::App, title);
    f.route = Some(route.into());
    f.app_root = Some(".".into());
    f.x = x;
    f.y = y;
    f.w = 1280.0;
    f.h = 800.0;
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f
}

pub(super) fn styles_frame(id: &str, app_root: &str, page_id: &str) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::Styles, "Styles");
    f.page_id = page_id.into();
    f.app_root = Some(app_root.into());
    f.x = 40.0;
    f.y = 40.0;
    f.w = 720.0;
    f.h = 560.0;
    f
}

pub(super) fn component_frame(id: &str, app_root: &str, component_file: &str, export_name: &str) -> DesignFrame {
    let mut f = make_frame(id, DesignFrameKind::Component, export_name);
    f.app_root = Some(app_root.into());
    f.component_file = Some(component_file.into());
    f.export_name = Some(export_name.into());
    f.x = 60.0;
    f.y = 60.0;
    f.w = 320.0;
    f.h = 240.0;
    f
}

pub(super) fn doc_with_frames(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn doc_with_pages_and_frames(pages: Vec<(&str, &str)>, frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.pages =
        pages.into_iter().map(|(id, name)| DesignPage { id: id.into(), name: name.into(), named_for: None }).collect();
    doc.frames = frames;
    doc
}

pub(super) fn mount_canvas(
    doc: DesignCanvas,
    design_live: bool,
    mut ipc: FakeDesignCanvasIpc,
    storage: BTreeMap<String, String>,
) -> Harness<ShellTestHost> {
    ipc.stored = doc;
    let ipc = ipc.shared();
    let mut shell = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, design_live, ipc.clone(), storage);
    shell.is_mac = true;
    let mut h = Harness::mount(
        ShellTestHost { shell, ipc },
        |host, _| {
            let (pal, ty, motion) = test_theme(false);
            design_canvas_view_with(host, &pal, &ty, &motion)
        },
        (1280.0, 900.0),
        false,
    );
    h.rt.on_key = Some(handle_design_canvas_global_key);
    h
}

fn mount_canvas_with_composer(
    doc: DesignCanvas,
    design_live: bool,
    mut ipc: FakeDesignCanvasIpc,
    storage: BTreeMap<String, String>,
) -> (Harness<ComposerAndCanvasHost>, Rc<RefCell<FakeDesignCanvasIpc>>) {
    ipc.stored = doc;
    let ipc = ipc.shared();
    let mut shell = DesignCanvasShell::new(TEST_WORKSPACE, TEST_CHAT, design_live, ipc.clone(), storage);
    shell.is_mac = true;
    let host = ComposerAndCanvasHost::new(shell);
    let mut h = Harness::mount(host, composer_and_canvas_view, (1520.0, 900.0), false);
    h.rt.on_key = Some(handle_design_canvas_global_key);
    (h, ipc)
}

pub(super) fn default_backend() -> FakeDesignCanvasIpc {
    FakeDesignCanvasIpc::default()
}

pub(super) fn running_app_backend(roots: &[(&str, &str)]) -> FakeDesignCanvasIpc {
    FakeDesignCanvasIpc::running_apps(TEST_WORKSPACE, empty_design_canvas(), roots)
}

pub(super) fn toasts_of<S: HasDesignCanvasShell>(h: &Harness<S>) -> Vec<aiden_ui::toast::ToastSpec> {
    let sh = h.state().shell();
    sh.toasts.live_ids().into_iter().filter_map(|id| sh.toasts.stack().spec(id).cloned()).collect()
}

fn emit_doc_update(host: &mut ShellTestHost, next: DesignCanvas, revision: u64) {
    let mut stored = next;
    stored.revision = revision;
    host.ipc.borrow_mut().stored = stored;
    host.shell.emit_updated(DesignCanvasUpdatedEvent {
        workspace_id: TEST_WORKSPACE.into(),
        chat_id: "chat-other".into(),
        revision,
        aiden_turn: None,
        step: None,
    });
}

fn ok_design_system(app_root: &str, path: &str, tokens: Vec<DesignMdTokenWire>) -> DesignSystemPayload {
    DesignSystemPayload {
        reply: DesignSystemReply::Ok { app_root: app_root.into(), path: path.into(), hash: "h-1".into(), tokens },
        component_refs: Vec::new(),
        wire: None,
    }
}

fn register_test_probe(s: &mut DesignCanvasShell, frame_id: &str, page_key: &str) -> Rc<RefCell<Vec<FrameCommand>>> {
    let posted: Rc<RefCell<Vec<FrameCommand>>> = Rc::new(RefCell::new(Vec::new()));
    let posted_c = posted.clone();
    s.stores.probes.borrow_mut().register_frame_probe(FrameProbe::new(
        frame_id,
        FrameProbeKind::App,
        page_key,
        move |cmd| {
            posted_c.borrow_mut().push(cmd);
        },
    ));
    posted
}

fn answer_probe_requests(
    s: &mut DesignCanvasShell,
    frame_id: &str,
    page_key: &str,
    posted: &Rc<RefCell<Vec<FrameCommand>>>,
    vars: &[AppCssVar],
    groups: &[ScanGroup],
) {
    let cmds: Vec<FrameCommand> = posted.borrow().clone();
    for cmd in cmds {
        match cmd {
            FrameCommand::App(AppBridgeCommand::TokensRead { request_id }) => {
                s.deliver_probe_reply(
                    frame_id,
                    page_key,
                    FrameReply::App(AppBridgeMessage::Tokens(AppTokensReply {
                        request_id,
                        vars: vars.to_vec(),
                        root_font_size: 16.0,
                        truncated: false,
                    })),
                );
            }
            FrameCommand::App(AppBridgeCommand::Scan { request_id }) => {
                s.deliver_probe_reply(
                    frame_id,
                    page_key,
                    FrameReply::App(AppBridgeMessage::Scanned(AppScanReply {
                        request_id,
                        groups: groups.to_vec(),
                        elements: 1,
                        truncated: false,
                    })),
                );
            }
            _ => {}
        }
    }
}

fn key_ev(code: &str) -> CanvasKeyEvent {
    CanvasKeyEvent {
        key: String::new(),
        code: code.into(),
        shift_key: false,
        ctrl_key: false,
        meta_key: false,
        alt_key: false,
        repeat: false,
        is_composing: false,
    }
}

fn shift_cmd_key(code: &str) -> CanvasKeyEvent {
    CanvasKeyEvent { shift_key: true, meta_key: true, ..key_ev(code) }
}

fn tick<S: HasDesignCanvasShell>(h: &mut Harness<S>, ms: u64) {
    h.update(|s, _| s.shell_mut().tick(ms));
}

fn a11y_text<S: 'static>(h: &Harness<S>) -> String {
    h.a11y().to_string()
}

fn make_measure(id: &str, top: i64, right: i64, bottom: i64, left: i64) -> DesignMeasure {
    DesignMeasure {
        id: id.into(),
        from: DesignMeasureEnd {
            selector: ".a".into(),
            tag: "button".into(),
            text: "A".into(),
            rect: DesignRect { x: 10.0, y: 10.0, w: 40.0, h: 20.0 },
        },
        to: DesignMeasureEnd {
            selector: ".b".into(),
            tag: "div".into(),
            text: "B".into(),
            rect: DesignRect { x: 60.0, y: 10.0, w: 40.0, h: 20.0 },
        },
        relation: DesignMeasureRelation::Inside,
        gaps: DesignGaps::Inside { top, right, bottom, left },
        state: DesignMeasureState::Ok,
        created_at: "2026-12-17T00:00:00.000Z".into(),
    }
}

/// ts: an empty canvas invites a design or a note
#[test]
fn empty_canvas_invites_design_or_note() {
    let h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    let tree = a11y_text(&h);
    assert!(tree.contains("Ask Aiden to design something, or add a note."));
    assert!(h.by_key("empty-add-note").is_some());
}

/// ts: the Note button places a note in the middle of the view and puts the cursor in it
#[test]
fn note_button_places_note_and_focuses_it() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    assert!(h.click("design-toolbar-note"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);

    let doc = h.state().shown_doc().unwrap();
    assert_eq!(doc.frames.len(), 1);
    assert_eq!(doc.frames[0].kind, DesignFrameKind::Note);
    assert!(h.focused().as_deref().unwrap_or("").starts_with("note-text-"));
    assert!(h.state().last_saved_doc().is_some());
}

/// ts: Add → Group adds an empty group called Group
#[test]
fn add_group_adds_empty_group_called_group() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    assert!(h.click("design-toolbar-add"));
    assert!(h.click("design-toolbar-add-group"));
    let doc = h.state().shown_doc().unwrap();
    assert_eq!(doc.frames.len(), 1);
    assert_eq!(doc.frames[0].kind, DesignFrameKind::Group);
    assert_eq!(doc.frames[0].title, "Group");
}

/// ts: Add → File… asks for a workspace page and frames the one chosen
#[test]
fn add_file_asks_for_workspace_page_and_frames_it() {
    let mut backend = default_backend();
    backend.pick_file_replies.push_back(PickFileReply::Picked { path: "pages/landing.html".into() });
    let mut h = mount_canvas(empty_design_canvas(), false, backend, BTreeMap::new());
    assert!(h.click("design-toolbar-add"));
    assert!(h.click("design-toolbar-add-file"));

    assert_eq!(h.state().ipc.borrow().pick_file_calls, vec![(TEST_CHAT.into(), "file".into())]);
    let doc = h.state().shown_doc().unwrap();
    assert_eq!(doc.frames.len(), 1);
    assert_eq!(doc.frames[0].kind, DesignFrameKind::File);
    assert_eq!(doc.frames[0].path.as_deref(), Some("pages/landing.html"));
    assert_eq!(doc.frames[0].title, "landing.html");
}

/// ts: cancelling the file picker adds nothing
#[test]
fn cancelling_file_picker_adds_nothing() {
    let mut backend = default_backend();
    backend.pick_file_replies.push_back(PickFileReply::Cancelled);
    let mut h = mount_canvas(empty_design_canvas(), false, backend, BTreeMap::new());
    assert!(h.click("design-toolbar-add"));
    assert!(h.click("design-toolbar-add-file"));
    assert!(h.state().shown_doc().unwrap().frames.is_empty());
}

/// ts: Delete removes the selected frame and Command-Z brings it back
#[test]
fn delete_removes_selected_frame_and_cmd_z_brings_it_back() {
    let doc = doc_with_frames(vec![note_frame("n1", "Sticky", "hello", 10.0, 10.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    // The note's words take a click in its middle, as they do in the renderer; its header selects it.
    assert!(h.click("frame-header-n1"));
    h.press("Backspace");
    assert!(h.state().shown_doc().unwrap().frames.is_empty());

    h.press("Cmd+Z");
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
    assert_eq!(h.state().shown_doc().unwrap().frames[0].id, "n1");
}

/// ts: canvas keys with a printable character stay with the canvas instead of typing into the chat
#[test]
fn canvas_keys_with_printable_character_stay_with_canvas() {
    let (mut h, _ipc) = mount_canvas_with_composer(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("n");
    let doc = h.state().shell.shown_doc().unwrap();
    assert_eq!(doc.frames.len(), 1);
    assert_eq!(doc.frames[0].kind, DesignFrameKind::Note);
    assert!(h.focused().as_deref().unwrap_or("").starts_with("note-text-"));
    assert_eq!(h.state().composer_text.text, "");
}

/// ts: Enter on a selected page enters it, so the keyboard reaches what a double-click does
#[test]
fn enter_on_selected_page_enters_it() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.state().entered.is_none());
    assert!(h.click("frame-node-f1"));
    h.press("Enter");
    assert_eq!(h.state().entered.as_deref(), Some("f1"));
    assert!(h.by_key("file-frame-f1-iframe").is_some());
}

/// ts: a change the app cannot save says so instead of failing silently
#[test]
fn unsavable_change_shows_error_instead_of_failing_silently() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError { message: "io".into() }));
    });
    assert!(h.click("design-toolbar-note"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.state().save_error().is_some());
    assert!(h.by_key("save-error-banner").is_some());
    assert!(a11y_text(&h).contains("Changes couldn't be saved."));
}

/// ts: Escape leaves an entered frame without leaving design mode
#[test]
fn escape_leaves_entered_frame_without_leaving_design_mode() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("f1".into());
        s.entered = Some("f1".into());
        s.sync_effects();
    });
    h.focus(CANVAS_REGION_KEY);
    h.press("Escape");
    assert!(h.state().entered.is_none());
    assert!(h.state().ipc.borrow().set_design_mode_calls.is_empty());
}

/// ts: the canvas watches its pages and reloads one when its file changes
#[test]
fn canvas_watches_pages_and_reloads_when_file_changes() {
    let doc = doc_with_frames(vec![file_frame("f1", "pages/home.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert_eq!(h.state().ipc.borrow().watch_calls.last(), Some(&(TEST_CHAT.into(), vec!["pages/home.html".into()])));
    let before = h.state().file_frame_src("f1", "pages/home.html").unwrap();

    h.update(|s, _| s.on_files_changed(TEST_CHAT, &["pages/home.html".into()], None));
    let after = h.state().file_frame_src("f1", "pages/home.html").unwrap();
    assert_ne!(before, after);
}

/// ts: a text edit written to a file shown twice reloads only the other frame
#[test]
fn text_edit_on_shared_file_reloads_only_other_frame() {
    let doc = doc_with_frames(vec![
        file_frame("f1", "pages/shared.html", "Desktop", 0.0, 0.0),
        file_frame("f2", "pages/shared.html", "Mobile", 1320.0, 0.0),
    ]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    let f1_before = h.state().file_frame_src("f1", "pages/shared.html").unwrap();
    let f2_before = h.state().file_frame_src("f2", "pages/shared.html").unwrap();

    h.update(|s, _| s.on_files_changed(TEST_CHAT, &["pages/shared.html".into()], Some("f1")));
    assert_eq!(h.state().file_frame_src("f1", "pages/shared.html").unwrap(), f1_before);
    assert_ne!(h.state().file_frame_src("f2", "pages/shared.html").unwrap(), f2_before);
}

/// ts: a page edited in place does not show its picture from before the edit once it stops being live
#[test]
fn page_edited_in_place_drops_stale_snapshot_when_no_longer_live() {
    let doc = doc_with_frames(vec![file_frame("f1", "pages/home.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    let v0 = h.state().frame_version("f1", "pages/home.html");
    h.update(|s, _| {
        s.stores.snapshots.borrow_mut().set(
            "f1",
            FrameSnapshotKey::from(i64::try_from(v0).unwrap()),
            "data:image/png;base64,OLD",
            None,
            FrameSnapshotSource::Screen,
        );
        s.on_files_changed(TEST_CHAT, &["pages/home.html".into()], Some("f1"));
        s.on_page_text_edit_end("f1");
        s.viewport = DesignViewport { x: 0.0, y: 0.0, zoom: 0.05 };
        s.sync_effects();
    });
    let v1 = h.state().frame_version("f1", "pages/home.html");
    tick(&mut h, 1050);
    assert!(
        h.state().stores.snapshots.borrow().peek("f1", &FrameSnapshotKey::from(i64::try_from(v1).unwrap())).is_none()
    );
    assert!(h.elements().iter().any(|e| e.key.as_deref() == Some("file-frame-f1-skeleton")));
    assert!(h.by_key("file-frame-f1-snapshot").is_none());
    assert!(!a11y_text(&h).contains("OLD"));
}

/// ts: a visual Aiden draws again under the same title replaces the one in its frame
#[test]
fn visual_drawn_again_under_same_title_replaces_frame() {
    let mut art = make_frame("a1", DesignFrameKind::Artifact, "Pricing Chart");
    art.chat_id = Some(TEST_CHAT.into());
    art.media_id = Some("m-1".into());
    let mut backend = default_backend();
    backend
        .artifacts
        .insert("m-1".into(), Some(ArtifactSrcReply { title: "Pricing Chart".into(), src: "<html>v1</html>".into() }));
    let mut h = mount_canvas(doc_with_frames(vec![art]), false, backend, BTreeMap::new());
    assert_eq!(h.state().artifact_srcs.get("a1").and_then(|o| o.as_deref()), Some("<html>v1</html>"));

    h.update(|s, _| {
        s.ipc.borrow_mut().artifacts.insert(
            "m-2".into(),
            Some(ArtifactSrcReply { title: "Pricing Chart".into(), src: "<html>v2</html>".into() }),
        );
        let mut updated = s.raw_doc().unwrap();
        updated.frames[0].media_id = Some("m-2".into());
        emit_doc_update(s, updated, 2);
    });
    assert_eq!(h.state().artifact_srcs.get("a1").and_then(|o| o.as_deref()), Some("<html>v2</html>"));
}

/// ts: a visual another chat of the workspace made loads through that chat
#[test]
fn visual_from_another_chat_loads_through_that_chat() {
    let mut art = make_frame("a2", DesignFrameKind::Artifact, "Flow");
    art.chat_id = Some("chat-other".into());
    art.media_id = Some("m-flow".into());
    let mut backend = default_backend();
    backend
        .artifacts
        .insert("m-flow".into(), Some(ArtifactSrcReply { title: "Flow".into(), src: "<html>other</html>".into() }));
    let h = mount_canvas(doc_with_frames(vec![art]), false, backend, BTreeMap::new());
    assert!(h.state().ipc.borrow().artifact_calls.contains(&("chat-other".into(), "m-flow".into())));
    assert_eq!(h.state().artifact_srcs.get("a2").and_then(|o| o.as_deref()), Some("<html>other</html>"));
}

/// ts: a visual whose chat no longer has it says so and can be removed
#[test]
fn missing_visual_says_so_and_can_be_removed() {
    let mut art = make_frame("a3", DesignFrameKind::Artifact, "Gone");
    art.chat_id = Some("chat-old".into());
    art.media_id = Some("m-gone".into());
    let mut backend = default_backend();
    backend.artifacts.insert("m-gone".into(), None);
    let mut h = mount_canvas(doc_with_frames(vec![art]), false, backend, BTreeMap::new());
    assert!(a11y_text(&h).contains("Visual no longer available"));
    assert!(h.click("remove-artifact-a3"));
    assert!(h.state().shown_doc().unwrap().frames.is_empty());
}

/// ts: Aiden's snapshot request is answered with a picture of the canvas region, and only for this chat
#[test]
fn snapshot_request_answered_only_for_this_chat() {
    let mut backend = default_backend();
    backend.capture_reply = Some("data:image/png;base64,CANVAS".into());
    let mut h = mount_canvas(empty_design_canvas(), false, backend, BTreeMap::new());

    h.update(|s, _| s.on_snapshot_request("req-other", "chat-other"));
    assert!(h.state().ipc.borrow().snapshot_answers.is_empty());

    h.update(|s, _| s.on_snapshot_request("req-1", TEST_CHAT));
    assert_eq!(
        h.state().ipc.borrow().snapshot_answers,
        vec![("req-1".into(), Some("data:image/png;base64,CANVAS".into()))]
    );
}

/// ts: the canvas shows one page at a time; switching pages moves only this chat's view, saves nothing and is no undo step
#[test]
fn switching_pages_moves_only_this_chats_view_without_saving_or_undo() {
    let mut f1 = note_frame("n1", "Home note", "a", 0.0, 0.0);
    f1.page_id = "p1".into();
    let mut f2 = note_frame("n2", "Pricing note", "b", 0.0, 0.0);
    f2.page_id = "p2".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![f1, f2]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());

    assert_eq!(h.state().page_id(), "p1");
    assert_eq!(h.state().shown_nodes().len(), 1);
    assert_eq!(h.state().shown_nodes()[0].id, "n1");

    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-radio-p2"));
    assert_eq!(h.state().page_id(), "p2");
    assert_eq!(h.state().shown_nodes()[0].id, "n2");
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.state().last_saved_doc().is_none());
    assert!(!h.state().sync.view().can_undo);
}

/// ts: the canvas opens on the chat's kept page, and on the first page when that page no longer exists
#[test]
fn opens_on_kept_page_and_falls_back_when_missing() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![]);
    let mut backend = default_backend();
    backend.kept_views.insert(
        TEST_CHAT.into(),
        KeptDesignView {
            page_id: "p2".into(),
            viewport: DesignViewport { x: 10.0, y: 20.0, zoom: 1.5 },
            focus_id: 0,
            viewports: BTreeMap::new(),
        },
    );
    let h = mount_canvas(doc.clone(), false, backend, BTreeMap::new());
    assert_eq!(h.state().page_id(), "p2");

    let mut backend_missing = default_backend();
    backend_missing.kept_views.insert(
        TEST_CHAT.into(),
        KeptDesignView {
            page_id: "deleted".into(),
            viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
            focus_id: 0,
            viewports: BTreeMap::new(),
        },
    );
    let h2 = mount_canvas(doc, false, backend_missing, BTreeMap::new());
    assert_eq!(h2.state().page_id(), "p1");
}

/// ts: Aiden's focus on frames of another page shows that page; a counted focus naming no page finds its frames' page
#[test]
fn aidens_focus_switches_page_with_or_without_explicit_page_id() {
    let mut f2 = note_frame("n2", "P2", "hi", 0.0, 0.0);
    f2.page_id = "p2".into();
    let mut f3 = note_frame("n3", "P3", "hi", 0.0, 0.0);
    f3.page_id = "p3".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing"), ("p3", "FAQ")], vec![f2, f3]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());

    h.update(|s, _| {
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["n2".into()],
            page_id: Some("p2".into()),
            focus_id: Some(1),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert_eq!(h.state().page_id(), "p2");

    h.update(|s, _| {
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["n3".into()],
            page_id: None,
            focus_id: Some(2),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert_eq!(h.state().page_id(), "p3");
}

/// rust-only: Aiden places a page's first frame and asks to show the page; the request came before the canvas
/// had read the frame, and was gone when it had.
#[test]
fn a_request_to_show_the_page_waits_for_its_first_frame() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home")], Vec::new());
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.set_view_size((700.0, 900.0));
        s.receive_focus(CanvasFocusRequest {
            ids: Vec::new(),
            page_id: Some("p1".into()),
            focus_id: Some(1),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    let mut note = note_frame("n1", "Directions", "hi", 5_000.0, 0.0);
    note.page_id = "p1".into();
    let read = doc_with_pages_and_frames(vec![("p1", "Home")], vec![note.clone()]);
    h.update(|s, _| emit_doc_update(s, read, 2));
    tick(&mut h, 16);

    let view = h.state().viewport;
    let left = note.x * view.zoom + view.x;
    assert!(left >= 0.0 && left + note.w * view.zoom <= 700.0, "the note is in view: {view:?}");
}

/// ts: a fit main did not count never takes the canvas back to a page a later page change left
#[test]
fn uncounted_fit_never_pulls_canvas_back_after_page_change() {
    let mut f1 = note_frame("n1", "P1", "a", 0.0, 0.0);
    f1.page_id = "p1".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![f1]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| s.show_page("p2"));
    assert_eq!(h.state().page_id(), "p2");

    h.update(|s, _| {
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["n1".into()],
            page_id: None,
            focus_id: None,
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert_eq!(h.state().page_id(), "p2");
}

/// ts: Aiden's page change applies even when the person just moved the canvas and its frames are not fitted
#[test]
fn aidens_page_change_applies_even_after_user_interaction() {
    let mut f2 = note_frame("n2", "P2", "b", 400.0, 400.0);
    f2.page_id = "p2".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![f2]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.note_interaction();
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["n2".into()],
            page_id: Some("p2".into()),
            focus_id: Some(1),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert_eq!(h.state().page_id(), "p2");
    assert!(h.state().fitted_ids.is_empty());
}

/// ts: a page change Aiden sent before the canvas loaded still shows its page, even once too old to fit its frames
#[test]
fn stale_pre_load_page_change_still_shows_page() {
    let mut f2 = note_frame("n2", "P2", "b", 0.0, 0.0);
    f2.page_id = "p2".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![f2]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    tick(&mut h, 10_000);
    h.update(|s, _| {
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["n2".into()],
            page_id: Some("p2".into()),
            focus_id: Some(1),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert_eq!(h.state().page_id(), "p2");
    assert!(h.state().fitted_ids.is_empty());
}

/// ts: each chat of the workspace keeps its own page: A shows Pricing, B opens on Home, and A comes back to Pricing
#[test]
fn each_chat_keeps_its_own_page() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| s.show_page("p2"));
    assert_eq!(h.state().page_id(), "p2");
    tick(&mut h, DESIGN_VIEW_REPORT_DELAY_MS);

    h.update(|s, _| s.switch_chat("chat-b"));
    assert_eq!(h.state().page_id(), "p1");

    h.update(|s, _| s.switch_chat(TEST_CHAT));
    assert_eq!(h.state().page_id(), "p2");
}

/// ts: when another chat deletes the page on screen, the canvas goes back to the page it showed before
#[test]
fn deleting_shown_page_returns_to_previous_page() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing"), ("p3", "FAQ")], vec![]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.show_page("p2");
        s.show_page("p3");
    });
    assert_eq!(h.state().page_id(), "p3");

    h.update(|s, _| {
        let mut next = s.raw_doc().unwrap();
        next.pages.retain(|p| p.id != "p3");
        emit_doc_update(s, next, 2);
    });
    assert_eq!(h.state().page_id(), "p2");
}

/// ts: when another chat deletes the page on screen, the canvas shows this chat's claim
#[test]
fn deleting_shown_page_falls_back_to_chats_claim() {
    let mut doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing"), ("p3", "FAQ")], vec![]);
    doc.chat_pages.insert(TEST_CHAT.into(), "p2".into());
    let mut backend = default_backend();
    backend.kept_views.insert(
        TEST_CHAT.into(),
        KeptDesignView {
            page_id: "p3".into(),
            viewport: DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 },
            focus_id: 0,
            viewports: BTreeMap::new(),
        },
    );
    let mut h = mount_canvas(doc, false, backend, BTreeMap::new());
    assert_eq!(h.state().page_id(), "p3");

    h.update(|s, _| {
        let mut next = s.raw_doc().unwrap();
        next.pages.retain(|p| p.id != "p3");
        emit_doc_update(s, next, 2);
    });
    assert_eq!(h.state().page_id(), "p2");
}

/// ts: the page picker marks this chat's page and counts other chats on theirs
#[test]
fn page_picker_marks_this_chats_page_and_counts_others() {
    let mut doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![]);
    doc.chat_pages.insert(TEST_CHAT.into(), "p1".into());
    doc.chat_pages.insert("chat-2".into(), "p1".into());
    doc.chat_pages.insert("chat-3".into(), "p2".into());
    doc.chat_pages.insert("chat-4".into(), "p2".into());
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.click("page-picker-trigger"));
    let tree = a11y_text(&h);
    assert!(tree.contains("This chat · 1 more"));
    assert!(tree.contains("2 chats"));
}

/// ts: the page picker reads This chat on a page only this chat uses
#[test]
fn page_picker_reads_this_chat_alone() {
    let mut doc = doc_with_pages_and_frames(vec![("p1", "Home")], vec![]);
    doc.chat_pages.insert(TEST_CHAT.into(), "p1".into());
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.click("page-picker-trigger"));
    let tree = a11y_text(&h);
    assert!(tree.contains("Home, This chat"));
}

/// ts: a new page starts empty and is shown; deleting it can be undone from the toast
#[test]
fn new_page_starts_empty_and_delete_can_be_undone_from_toast() {
    let mut n1 = note_frame("n1", "A", "x", 0.0, 0.0);
    n1.page_id = "p1".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home")], vec![n1]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-new"));
    let added_page = h.state().page_id();
    assert_ne!(added_page, "p1");
    assert!(h.state().shown_nodes().is_empty());

    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-delete"));
    assert_eq!(h.state().page_id(), "p1");
    assert_eq!(h.state().shown_doc().unwrap().pages.len(), 1);

    let action_id = toasts_of(&h).last().and_then(|t| t.action.as_ref().map(|a| a.id.clone())).unwrap();
    h.update(|s, tx| {
        assert!(s.run_toast_action_by_label(&action_id, Some(tx)));
    });
    assert_eq!(h.state().shown_doc().unwrap().pages.len(), 2);
    assert_eq!(h.state().page_id(), added_page);
}

/// ts: undoing a new page goes back to the page it was added from, not the first
#[test]
fn undoing_new_page_returns_to_page_added_from() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| s.show_page("p2"));
    assert_eq!(h.state().page_id(), "p2");

    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-new"));
    assert_ne!(h.state().page_id(), "p2");

    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+Z");
    assert_eq!(h.state().page_id(), "p2");
}

/// ts: Rename page… names the page on screen
#[test]
fn rename_page_names_page_on_screen() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home")], vec![]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-rename"));
    assert!(h.by_key("rename-page-dialog").is_some());
    h.update(|s, _| {
        s.rename_page_edit = rune::TextEdit::new("Landing");
    });
    assert!(h.click("rename-page-save"));
    assert_eq!(h.state().page_name(), "Landing");
    assert_eq!(h.state().shown_doc().unwrap().pages[0].name, "Landing");
}

/// ts: double-clicking a frame's title renames it; Escape keeps the old name and F2 starts again
#[test]
fn inline_frame_rename_escape_and_f2() {
    let doc = doc_with_frames(vec![note_frame("n1", "Old Title", "body", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.selection.insert("n1".into());
        s.start_rename_frame("n1", Some(tx));
        s.rename_frame_edit = rune::TextEdit::new("Temp");
    });
    assert!(h.by_key("rename-frame-input").is_some());
    h.update(|s, _| s.cancel_rename_frame());
    assert_eq!(h.state().shown_doc().unwrap().frames[0].title, "Old Title");

    h.focus(CANVAS_REGION_KEY);
    h.press("F2");
    assert_eq!(h.state().renaming_frame.as_deref(), Some("n1"));
    h.update(|s, _| {
        s.rename_frame_edit = rune::TextEdit::new("Final Title");
        s.commit_rename_frame();
    });
    assert_eq!(h.state().shown_doc().unwrap().frames[0].title, "Final Title");
}

/// ts: the comment tool drops a pin on the canvas, and a saved comment waits in the tray for Aiden
#[test]
fn comment_tool_drops_pin_and_waits_in_tray() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    assert!(h.click("tool-comment"));
    h.update(|s, tx| {
        s.open_new_comment(None, 240.0, 180.0, Some(tx));
        if let Some(d) = s.comment_dialog.as_mut() {
            d.note = rune::TextEdit::new("Tighten the header spacing");
            d.send_to_aiden = true;
        }
        s.save_comment_dialog();
    });
    let tray = h.state().comment_tray().unwrap();
    assert_eq!(tray.comments.len(), 1);
    assert_eq!(tray.comments[0].note, "Tighten the header spacing");
    assert!(tray.block.contains("Tighten the header spacing"));
}

/// ts: when the canvas can't save a comment as sent, the comment stays in the tray and no send goes ahead
#[test]
fn failed_comment_save_keeps_comment_in_tray_and_blocks_send() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.open_new_comment(None, 120.0, 120.0, Some(tx));
        if let Some(d) = s.comment_dialog.as_mut() {
            d.note = rune::TextEdit::new("Fix contrast");
            d.send_to_aiden = true;
        }
        s.save_comment_dialog();
    });
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    let cid = h.state().comment_tray().unwrap().comments[0].id.clone();

    h.update(|s, _| {
        s.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError { message: "io".into() }));
    });
    let mut token = None;
    h.update(|s, _| {
        token = s.mark_tray_comments_sent(std::slice::from_ref(&cid));
    });
    assert!(token.is_none());
    assert_eq!(h.state().comment_tray().unwrap().comments.len(), 1);
    assert!(h.state().ipc.borrow().chat_send_calls.is_empty());
}

/// ts: a comment on a frame keeps its spot on the frame; with Send to Aiden off it stays a comment
#[test]
fn comment_on_frame_keeps_spot_and_send_to_aiden_off_skips_tray() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 100.0, 50.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.open_new_comment(Some("f1"), 160.0, 90.0, Some(tx));
        if let Some(d) = s.comment_dialog.as_mut() {
            d.note = rune::TextEdit::new("Keep note local");
            d.send_to_aiden = false;
        }
        s.save_comment_dialog();
    });
    let doc = h.state().shown_doc().unwrap();
    assert_eq!(doc.comments.len(), 1);
    assert_eq!(doc.comments[0].frame_id.as_deref(), Some("f1"));
    assert!((doc.comments[0].x - 60.0).abs() < 1e-6);
    assert!((doc.comments[0].y - 40.0).abs() < 1e-6);
    assert!(h.state().comment_tray().is_none());
}

/// ts: removing a frame removes its comments, and undo brings both back
#[test]
fn removing_frame_removes_comments_and_undo_restores_both() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.open_new_comment(Some("f1"), 40.0, 40.0, Some(tx));
        if let Some(d) = s.comment_dialog.as_mut() {
            d.note = rune::TextEdit::new("Check hero");
        }
        s.save_comment_dialog();
    });
    assert_eq!(h.state().shown_doc().unwrap().comments.len(), 1);

    h.update(|s, _| s.remove_frames(&["f1".into()]));
    assert!(h.state().shown_doc().unwrap().frames.is_empty());
    assert!(h.state().shown_doc().unwrap().comments.is_empty());

    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+Z");
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
    assert_eq!(h.state().shown_doc().unwrap().comments.len(), 1);
}

/// ts: All comments lists comments by state, and choosing one shows its page and opens it
#[test]
fn all_comments_lists_by_state_and_opens_selected() {
    let mut doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![]);
    doc.comments.push(DesignComment {
        id: "c1".into(),
        page_id: "p2".into(),
        frame_id: None,
        x: 10.0,
        y: 20.0,
        anchor: None,
        marks: None,
        note: "Adjust tier card".into(),
        state: DesignCommentState::Open,
        anchor_state: aiden_design_core::schema::DesignAnchorState::Anchored,
        created_at: "2026-12-17T00:00:00.000Z".into(),
        queued: Some(true),
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: Some(TEST_CHAT.into()),
    });
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.click("tool-all-comments"));
    assert!(h.by_key("all-comments-dialog").is_some());
    assert!(h.click("all-comments-row-c1"));
    assert_eq!(h.state().page_id(), "p2");
    assert!(h.by_key("comment-dialog").is_some());
    assert_eq!(h.state().comment_dialog.as_ref().unwrap().editing_id.as_deref(), Some("c1"));
}

/// ts: the pen in the comment box draws marks over a frame, saved as fractions of it
#[test]
fn comment_pen_draws_fractional_marks_over_frame() {
    let mut frame = file_frame("f1", "index.html", "Home", 100.0, 100.0);
    frame.w = 200.0;
    frame.h = 100.0;
    let mut h = mount_canvas(doc_with_frames(vec![frame]), false, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.open_new_comment(Some("f1"), 120.0, 120.0, Some(tx));
        if let Some(d) = s.comment_dialog.as_mut() {
            d.note = rune::TextEdit::new("Circle this");
            d.drawing_marks = true;
        }
        s.draw_comment_mark_stroke(&[(150.0, 125.0), (200.0, 150.0), (250.0, 175.0)]);
        s.save_comment_dialog();
    });
    let doc = h.state().shown_doc().unwrap();
    let marks = doc.comments[0].marks.as_ref().unwrap();
    assert_eq!(marks.len(), 1);
    assert!((marks[0].points[0][0] - 0.25).abs() < 1e-6);
    assert!((marks[0].points[0][1] - 0.25).abs() < 1e-6);
    assert!((marks[0].points[1][0] - 0.50).abs() < 1e-6);
    assert!((marks[0].points[1][1] - 0.50).abs() < 1e-6);
}

/// ts: the side panel opens again on the tab it was left on, Tweaks included
#[test]
fn side_panel_reopens_on_persisted_tab_including_tweaks() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    assert!(h.click("action-side-panel"));
    assert!(h.click("design-side-panel-tabs-tweaks"));
    let saved_storage = h.state().storage.clone();
    assert!(saved_storage.contains_key(PANEL_STORAGE_KEY));

    let h2 = mount_canvas(empty_design_canvas(), false, default_backend(), saved_storage);
    assert!(h2.state().panel.open);
    assert_eq!(h2.state().panel.tab, DesignPanelTab::Tweaks);
    assert!(a11y_text(&h2).contains("Select a page or an artifact to change how it looks."));
}

/// ts: while the canvas can't be saved, the Code tab says so instead of reading an older copy of the page
#[test]
fn code_tab_says_so_while_canvas_cannot_be_saved() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("f1".into());
        s.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError { message: "io".into() }));
        s.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError { message: "io".into() }));
    });
    assert!(h.click("design-toolbar-note"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    h.update(|s, _| {
        s.selection.clear();
        s.selection.insert("f1".into());
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Code });
        s.sync_effects();
    });
    assert!(h.state().ipc.borrow().source_calls.is_empty());
    assert!(a11y_text(&h).contains("The canvas couldn't be saved, so the code can't be shown yet."));
}

/// ts: 3c: a press on a resize control without a drag leaves no resize mode
#[test]
fn c3_press_on_resize_without_drag_leaves_no_mode() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.start_resize("a1", AppResizeMode::Right);
        s.end_resize_pointer_up();
    });
    assert_eq!(h.state().resize_modes.get("a1"), Some(&AppResizeMode::Right));
    tick(&mut h, 1);
    assert!(h.state().resize_modes.is_empty());
}

/// ts: 3c: a real drag clears its mode on the final change, not on a timer
#[test]
fn c3_real_drag_clears_mode_on_final_change_not_timer() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.start_resize("a1", AppResizeMode::Right);
        s.apply_resize_drag("a1", 900.0, 800.0, true);
        s.end_resize_pointer_up();
    });
    tick(&mut h, 50);
    assert_eq!(h.state().resize_modes.get("a1"), Some(&AppResizeMode::Right));

    h.update(|s, _| s.apply_resize_drag("a1", 900.0, 800.0, false));
    assert!(h.state().resize_modes.is_empty());
}

/// ts: 3c: a new resize started before the timer fires keeps its mode
#[test]
fn c3_new_resize_before_timer_keeps_mode() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.start_resize("a1", AppResizeMode::Right);
        s.end_resize_pointer_up();
        s.start_resize("a1", AppResizeMode::Corner);
    });
    tick(&mut h, 10);
    assert_eq!(h.state().resize_modes.get("a1"), Some(&AppResizeMode::Corner));
}

/// ts: 3c: choosing iPad sets 768 × 1024, keeps the scale, and ⌘Z puts it back
#[test]
fn c3_choosing_ipad_sets_768x1024_keeps_scale_and_undoes() {
    let mut frame = app_frame("a1", "/pricing", "Pricing", 0.0, 0.0);
    frame.w = 640.0;
    frame.h = 400.0;
    frame.scale = Some(0.5);
    let mut h = mount_canvas(doc_with_frames(vec![frame]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    assert!(h.click("app-device-a1-trigger"));
    assert!(h.click("app-device-a1-menu-tablet"));

    let updated = &h.state().shown_doc().unwrap().frames[0];
    let (exp_w, exp_h) = aiden_design_core::app_frame::app_frame_box(AppViewport { width: 768, height: 1024 }, 0.5);
    assert_eq!(updated.viewport, Some(AppViewport { width: 768, height: 1024 }));
    assert_eq!(updated.scale, Some(0.5));
    assert!((updated.w - exp_w as f64).abs() < 1e-6);
    assert!((updated.h - exp_h as f64).abs() < 1e-6);

    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+Z");
    let restored = &h.state().shown_doc().unwrap().frames[0];
    assert_eq!(restored.viewport, Some(AppViewport { width: 1280, height: 800 }));
    assert!((restored.w - 640.0).abs() < 1e-6);
}

/// ts: 3c: a grouped frame changed to Desktop still fits its group
#[test]
fn c3_grouped_frame_changed_to_desktop_refits_group() {
    let grp = group_frame("g1", "Flow", 0.0, 0.0, 480.0, 900.0);
    let mut child = app_frame("a1", "/pricing", "Pricing", 20.0, 60.0);
    child.group_id = Some("g1".into());
    child.viewport = Some(AppViewport { width: 390, height: 844 });
    child.w = 390.0;
    child.h = 844.0;
    let mut h =
        mount_canvas(doc_with_frames(vec![grp, child]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| s.set_app_device("a1", AppDevice::Desktop));
    let doc = h.state().shown_doc().unwrap();
    let g = doc.frames.iter().find(|f| f.id == "g1").unwrap();
    let a = doc.frames.iter().find(|f| f.id == "a1").unwrap();
    assert!(g.x + g.w >= a.x + a.w);
    assert!(g.y + g.h >= a.y + a.h);
}

/// ts: 3c: ⌘D with one app frame selected duplicates its page, after saving what's pending
#[test]
fn c3_cmd_d_with_one_app_frame_duplicates_page_after_flush() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.app_page_variant_replies.push_back(AppPageVariantReply::Placed {
        id: "a2".into(),
        page_id: "page-1".into(),
        route: "/pricing-v2".into(),
        file: "app/pricing-v2/page.tsx".into(),
    });
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| {
        let _ = s.add_note(None);
        s.selection.clear();
        s.selection.insert("a1".into());
        s.sync_effects();
    });
    assert!(h.state().last_saved_doc().is_none());
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+D");
    assert!(h.state().last_saved_doc().is_some());
    assert_eq!(h.state().ipc.borrow().app_page_variant_calls, vec![(TEST_CHAT.into(), "a1".into())]);
}

/// ts: 3c: ⌘D with two frames, a non-app frame, or the flag off duplicates as today
#[test]
fn c3_cmd_d_multi_non_app_or_flag_off_duplicates_normally() {
    let doc = doc_with_frames(vec![
        app_frame("a1", "/pricing", "Pricing", 0.0, 0.0),
        note_frame("n1", "Note", "hi", 1320.0, 0.0),
    ]);
    let mut h = mount_canvas(doc.clone(), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("a1".into());
        s.selection.insert("n1".into());
    });
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+D");
    assert!(h.state().ipc.borrow().app_page_variant_calls.is_empty());
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 4);

    let mut h_off = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h_off.update(|s, _| {
        s.selection.insert("a1".into());
    });
    h_off.focus(CANVAS_REGION_KEY);
    h_off.press("Cmd+D");
    assert!(h_off.state().ipc.borrow().app_page_variant_calls.is_empty());
    assert_eq!(h_off.state().shown_doc().unwrap().frames.len(), 3);
}

/// ts: 3c: ⌘D and ⌫ do nothing while a frame menu or the Trash confirmation is open
#[test]
fn c3_cmd_d_and_backspace_blocked_while_menu_or_trash_confirm_open() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("a1".into());
        s.active_more_menu_frame = Some("a1".into());
        let st = &mut s.active_more_menu;
        st.menu.set_open(&mut st.layers, true, false);
    });
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+D");
    h.press("Backspace");
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
    assert!(h.state().ipc.borrow().app_page_variant_calls.is_empty());

    h.update(|s, _| {
        let st = &mut s.active_more_menu;
        st.menu.set_open(&mut st.layers, false, false);
        st.layer = Some(AppMoreLayer::Trash);
    });
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+D");
    h.press("Backspace");
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
}

/// ts: 3c: ⌫ does nothing while the Download menu is open, with the flag off
#[test]
fn c3_backspace_blocked_while_download_menu_open_flag_off() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("f1".into());
    });
    assert!(h.click("download-btn-f1"));
    assert!(h.by_role("menuitem", "PDF").is_some(), "the Download menu is open");
    h.focus(CANVAS_REGION_KEY);
    h.press("Backspace");
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
}

/// ts: 3c: a refusal shows its reason, and Ask Aiden queues a note on the frame
#[test]
fn c3_refusal_shows_reason_and_ask_aiden_queues_note() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.app_page_variant_replies.push_back(AppPageVariantReply::Error("dynamic".into()));
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| s.duplicate_app_page("a1"));

    let toasts = toasts_of(&h);
    let toast = toasts.last().unwrap();
    assert!(toast.title.contains("dynamic route"));
    let action_id = toast.action.as_ref().unwrap().id.clone();
    h.update(|s, tx| {
        assert!(s.run_toast_action_by_label(&action_id, Some(tx)));
    });

    let tray = h.state().comment_tray().unwrap();
    assert_eq!(tray.comments.len(), 1);
    assert!(tray.comments[0].note.contains("/pricing-v2"));
}

/// ts: 3c: Trash dims the page's frames at once and puts them back on failure
#[test]
fn c3_trash_dims_pages_frames_and_restores_on_failure() {
    let doc = doc_with_frames(vec![
        app_frame("a1", "/pricing", "Pricing Desktop", 0.0, 0.0),
        app_frame("a2", "/pricing?tab=pro", "Pricing Mobile", 1320.0, 0.0),
    ]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.hold_trash = true;
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    assert!(h.click("app-more-a1-trigger"));
    assert!(h.click("app-more-a1-menu-trash"));
    assert!(h.click("app-more-a1-trash-confirm"));
    assert!(h.state().is_frame_dimmed("a1"));
    assert!(h.state().is_frame_dimmed("a2"));

    let req_id = *h.state().ipc.borrow().trash_req_ids.last().unwrap();
    h.update(|s, tx| s.deliver_trash_reply(req_id, AppPageTrashReply::Error("io".into()), Some(tx)));
    assert!(!h.state().is_frame_dimmed("a1"));
    assert!(!h.state().is_frame_dimmed("a2"));
    assert!(toasts_of(&h).iter().any(|t| t.title.contains("Trash")));
}

/// A file that went to the Trash while the canvas could not change, and could not be put back,
/// says where it is.
#[test]
fn a_trash_that_could_not_be_restored_says_the_file_is_in_the_trash() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.hold_trash = true;
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, tx| {
        s.trash_app_page("a1", Some(tx));
    });
    let req_id = *h.state().ipc.borrow().trash_req_ids.last().unwrap();
    h.update(|s, tx| s.deliver_trash_reply(req_id, AppPageTrashReply::RestoreFailed("io".into()), Some(tx)));
    assert!(!h.state().is_frame_dimmed("a1"));
    let expected = "The page's file is in the Trash, but the canvas couldn't change. Put the file back from the Trash.";
    assert!(toasts_of(&h).iter().any(|t| t.title == expected));
}

/// ts: 3c: a Trash that lands after the person moved on leaves their focus where it is
#[test]
fn c3_trash_landing_after_focus_moved_leaves_focus_alone() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.hold_trash = true;
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let (mut h, ipc) = mount_canvas_with_composer(doc, true, backend, BTreeMap::new());
    h.update(|s, tx| {
        s.shell.trash_app_page("a1", Some(tx));
    });
    h.focus("composer-input");
    assert_eq!(h.focused().as_deref(), Some("composer-input"));
    let req_id = *ipc.borrow().trash_req_ids.last().unwrap();
    h.update(|s, tx| {
        s.shell.deliver_trash_reply(
            req_id,
            AppPageTrashReply::Trashed {
                file: "app/pricing/page.tsx".into(),
                route: "/pricing".into(),
                removed: vec!["a1".into()],
                revision: 2,
            },
            Some(tx),
        );
    });
    assert_eq!(h.focused().as_deref(), Some("composer-input"));
}

/// ts: 3c: the Trash toast's Undo waits for the canvas to show the Trash, then undoes that step; focus is on the canvas
#[test]
fn c3_trash_toast_undo_waits_for_canvas_update_then_undoes_and_focuses_canvas() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.hold_trash = true;
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, tx| {
        s.trash_app_page("a1", Some(tx));
    });
    let req_id = *h.state().ipc.borrow().trash_req_ids.last().unwrap();
    h.update(|s, tx| {
        s.deliver_trash_reply(
            req_id,
            AppPageTrashReply::Trashed {
                file: "app/pricing/page.tsx".into(),
                route: "/pricing".into(),
                removed: vec!["a1".into()],
                revision: 1,
            },
            Some(tx),
        );
    });
    assert!(toasts_of(&h).is_empty(), "Undo toast waits until updated canvas lands");

    h.update(|s, _| {
        let mut next = s.raw_doc().unwrap();
        next.frames.clear();
        next.revision = 1;
        s.ipc.borrow_mut().stored = next;
        s.emit_updated(DesignCanvasUpdatedEvent {
            workspace_id: TEST_WORKSPACE.into(),
            chat_id: TEST_CHAT.into(),
            revision: 1,
            aiden_turn: None,
            step: Some("trash:a1".into()),
        });
    });
    let toasts = toasts_of(&h);
    let toast = toasts.last().unwrap();
    assert!(toast.title.contains("Moved app/pricing/page.tsx to the Trash."));
    let action_id = toast.action.as_ref().unwrap().id.clone();

    h.update(|s, tx| {
        assert!(s.run_toast_action_by_label(&action_id, Some(tx)));
    });
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
    assert_eq!(h.focused().as_deref(), Some(CANVAS_REGION_KEY));
}

/// ts: 3c: a page-file outcome shows a toast in its own chat only
#[test]
fn c3_page_file_outcome_toasts_in_own_chat_only() {
    let mut h = mount_canvas(empty_design_canvas(), true, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.on_page_file_outcome(PageFileOutcomeEvent {
            chat_id: "chat-other".into(),
            file: "app/pricing/page.tsx".into(),
            done: Some("restored".into()),
            failed: None,
            reason: None,
        });
    });
    assert!(toasts_of(&h).is_empty());

    h.update(|s, _| {
        s.on_page_file_outcome(PageFileOutcomeEvent {
            chat_id: TEST_CHAT.into(),
            file: "app/pricing/page.tsx".into(),
            done: Some("restore".into()),
            failed: None,
            reason: None,
        });
    });
    assert_eq!(toasts_of(&h).len(), 1);
    assert!(toasts_of(&h)[0].title.contains("Put app/pricing/page.tsx back."));
}

/// ts: 5c: the header's Adopt button on a direction is named Adopt v2 into /pricing and opens the dialog; Esc returns focus to it
#[test]
fn c5_header_adopt_button_opens_dialog_and_esc_returns_focus() {
    let mut v2 = app_frame("v2", "/pricing-v2", "Pricing v2", 1320.0, 0.0);
    v2.variant_of = Some("orig".into());
    let doc = doc_with_frames(vec![app_frame("orig", "/pricing", "Pricing", 0.0, 0.0), v2]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.app_adopt_plans.insert(
        "v2".into(),
        AdoptPlan {
            n: 2,
            original_frame_id: "orig".into(),
            original_route: "/pricing".into(),
            original_file: "app/pricing/page.tsx".into(),
            direction_frame_id: "v2".into(),
            direction_route: "/pricing-v2".into(),
            direction_file: "app/pricing-v2/page.tsx".into(),
            trashed_routes: vec![("/pricing-v2".into(), "app/pricing-v2/page.tsx".into())],
        },
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| s.show_frame("v2", false, None));
    let btn = h.by_key("app-more-v2-header-adopt").unwrap();
    assert_eq!(btn.name(), Some("Adopt v2 into /pricing"));
    assert!(h.click("app-more-v2-header-adopt"));
    assert!(matches!(h.state().app_adopt.state().map(|st| &st.status), Some(AdoptStatus::Ready { .. })));
    assert!(h.by_key("app-more-v2-popover").is_some());

    h.focus("app-more-v2-cancel");
    h.press("Escape");
    assert!(h.state().app_adopt.state().is_none());
    assert_eq!(h.focused().as_deref(), Some("app-more-v2-header-adopt"));
}

/// ts: 5c: with the original locked, or the set's group locked, the header button stays focusable, named and described, shows the tooltip, says why when pressed and opens nothing
#[test]
fn c5_locked_original_or_group_keeps_adopt_button_focusable_with_non_stacking_toast() {
    let mut orig = app_frame("orig", "/pricing", "Pricing", 0.0, 0.0);
    orig.locked = Some(true);
    let mut v2 = app_frame("v2", "/pricing-v2", "Pricing v2", 1320.0, 0.0);
    v2.variant_of = Some("orig".into());
    let mut h =
        mount_canvas(doc_with_frames(vec![orig, v2]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| s.show_frame("v2", false, None));
    let btn = h.by_key("app-more-v2-header-adopt").unwrap();
    assert_eq!(btn.name(), Some("Adopt v2 into /pricing"));
    assert!(h.click("app-more-v2-header-adopt"));
    assert!(h.click("app-more-v2-header-adopt"));
    assert!(h.state().app_adopt.state().is_none());
    assert!(h.state().ipc.borrow().app_adopt_plan_calls.is_empty());
    assert_eq!(toasts_of(&h).len(), 1, "locked adopt toast must not stack");
    assert!(toasts_of(&h)[0].title.contains("locked"));

    let mut grp = group_frame("g1", "Directions", 0.0, 0.0, 2700.0, 900.0);
    grp.locked = Some(true);
    let mut orig2 = app_frame("orig", "/pricing", "Pricing", 20.0, 40.0);
    orig2.group_id = Some("g1".into());
    let mut v2b = app_frame("v2", "/pricing-v2", "Pricing v2", 1340.0, 40.0);
    v2b.group_id = Some("g1".into());
    v2b.variant_of = Some("orig".into());
    let mut h2 = mount_canvas(
        doc_with_frames(vec![grp, orig2, v2b]),
        true,
        running_app_backend(&[(".", "App")]),
        BTreeMap::new(),
    );
    h2.update(|s, _| s.show_frame("v2", false, None));
    assert!(h2.click("app-more-v2-header-adopt"));
    assert!(h2.state().app_adopt.state().is_none());
    assert_eq!(toasts_of(&h2).len(), 1);
}

/// ts: 5c: on a compact frame the Adopt button folds into More
#[test]
fn c5_compact_frame_folds_adopt_into_more() {
    let orig = app_frame("orig", "/pricing", "Pricing", 0.0, 0.0);
    let mut v2 = app_frame("v2", "/pricing-v2", "Pricing v2", 1320.0, 0.0);
    v2.w = 220.0;
    v2.variant_of = Some("orig".into());
    let mut h =
        mount_canvas(doc_with_frames(vec![orig, v2]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| s.show_frame("v2", false, None));
    assert!(h.by_key("app-more-v2-header-adopt").is_none());
    assert!(h.click("app-more-v2-trigger"));
    assert!(h.by_key("app-more-v2-menu-adopt").is_some());
}

/// ts: 5c: flag off: no Explore or Adopt anywhere
#[test]
fn c5_flag_off_has_no_explore_or_adopt() {
    let mut v2 = app_frame("v2", "/pricing-v2", "Pricing v2", 1320.0, 0.0);
    v2.variant_of = Some("orig".into());
    let doc = doc_with_frames(vec![app_frame("orig", "/pricing", "Pricing", 0.0, 0.0), v2]);
    let h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.by_key("app-more-v2-header-adopt").is_none());
    assert!(h.by_key("app-more-v2-trigger").is_none());
    assert!(!a11y_text(&h).contains("Explore 3 directions"));
    assert!(!a11y_text(&h).contains("Adopt"));
}

/// ts: 5c: Explore puts focus in the composer and sends nothing
#[test]
fn c5_explore_focuses_composer_and_sends_nothing() {
    let doc = doc_with_frames(vec![app_frame("orig", "/pricing", "Pricing", 0.0, 0.0)]);
    let (mut h, ipc) = mount_canvas_with_composer(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    assert!(h.click("app-more-orig-trigger"));
    assert!(h.click("app-more-orig-menu-explore"));
    assert_eq!(h.focused().as_deref(), Some("composer-input"));
    assert!(ipc.borrow().chat_send_calls.is_empty());
    let chips = h.state().shell.current_element_chips();
    assert!(matches!(chips[0], DesignChip::Directions(_)));
}

/// ts: 5c: Adopt's dim ending doesn't undim a frame a Trash still dims
#[test]
fn c5_adopt_dim_ending_preserves_trash_dim() {
    let mut v2 = app_frame("v2", "/pricing-v2", "Pricing v2", 1320.0, 0.0);
    v2.variant_of = Some("orig".into());
    let mut v3 = app_frame("v3", "/pricing-v3", "Pricing v3", 2640.0, 0.0);
    v3.variant_of = Some("orig".into());
    let doc = doc_with_frames(vec![app_frame("orig", "/pricing", "Pricing", 0.0, 0.0), v2, v3]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.hold_adopt = true;
    backend.hold_trash = true;
    backend.app_adopt_plans.insert(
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
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, tx| {
        s.trash_app_page("v2", Some(tx));
        let _opened = s.open_adopt_for_frame("v2", AdoptOpener::Header, Some(tx));
        s.confirm_adopt(Some(tx));
    });
    assert!(h.state().is_frame_dimmed("v2"));
    assert!(h.state().is_frame_dimmed("v3"));

    let adopt_req = *h.state().ipc.borrow().adopt_req_ids.last().unwrap();
    h.update(|s, _| s.deliver_adopt_reply(adopt_req, AppAdoptReply::Error("io".into())));
    assert!(!h.state().is_frame_dimmed("v3"));
    assert!(h.state().is_frame_dimmed("v2"), "Trash still dims v2");
}

/// ts: 4c: ⌘F with the canvas focused opens Find a frame, and the composer's Find in chat doesn't open
#[test]
fn c4_cmd_f_with_canvas_focused_opens_find_frame_not_find_in_chat() {
    let doc = doc_with_frames(vec![note_frame("n1", "Hero", "hi", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+f");
    assert!(h.state().find.open);
    assert!(h.state().ipc.borrow().chat_find_runs.is_empty());
    assert!(h.by_key("design-find-dialog").is_some());
}

/// ts: 4c: choosing a frame on another page shows that page, selects the frame and focuses the canvas, with no save
#[test]
fn c4_find_frame_on_another_page_switches_selects_and_focuses_without_save() {
    let mut f2 = note_frame("n2", "Billing", "hi", 0.0, 0.0);
    f2.page_id = "p2".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![f2]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    assert!(h.click("design-find-button"));
    assert!(h.click("design-find-frames-option-0"));

    assert_eq!(h.state().page_id(), "p2");
    assert!(h.state().selection.contains("n2"));
    assert_eq!(h.focused().as_deref(), Some(CANVAS_REGION_KEY));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.state().last_saved_doc().is_none());
}

/// ts: 4c: choosing a frame on the page on screen right after typing selects it
#[test]
fn c4_find_frame_on_current_page_right_after_typing_selects_it() {
    let doc =
        doc_with_frames(vec![note_frame("n1", "Alpha", "a", 0.0, 0.0), note_frame("n2", "Beta", "b", 300.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    assert!(h.click("design-find-button"));
    h.type_text("beta");
    assert!(h.click("design-find-frames-option-0"));
    assert!(h.state().selection.contains("n2"));
    assert!(!h.state().find.open);
}

/// ts: 4c: ⌘F while the popover is open focuses the field again and selects its text
#[test]
fn c4_cmd_f_while_find_open_refocuses_and_selects_text() {
    let doc = doc_with_frames(vec![note_frame("n1", "Alpha", "a", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+f");
    h.type_text("alp");
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+f");
    assert_eq!(h.focused().as_deref(), Some("design-find-input"));
    assert_eq!(h.state().find.query.selected(), "alp");
}

/// ts: 4c: switching to the stacked Chat pane or presenting closes the popover
#[test]
fn c4_hiding_canvas_or_presenting_closes_find_popover() {
    let doc = doc_with_frames(vec![note_frame("n1", "Alpha", "a", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    assert!(h.click("design-find-button"));
    assert!(h.state().find.open);
    h.update(|s, _| s.set_hidden(true));
    assert!(!h.state().find.open);

    h.update(|s, tx| {
        s.set_hidden(false);
        s.open_find(Some(tx));
    });
    assert!(h.state().find.open);
    h.update(|s, _| s.start_present(None, false));
    assert!(!h.state().find.open);
}

/// ts: 4c: flag off: no Find button, and ⌘F opens Find in chat
#[test]
fn c4_flag_off_has_no_find_button_and_cmd_f_opens_find_in_chat() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    assert!(h.by_key("design-find-button").is_none());
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+f");
    assert!(!h.state().find.open);
    assert!(!h.state().ipc.borrow().chat_find_runs.is_empty());
}

/// ts: 4c: ⇧T tidies the page in one undo step, and ⌘Z puts every frame back
#[test]
fn c4_shift_t_tidies_page_in_one_undo_step() {
    let doc = doc_with_frames(vec![note_frame("n1", "A", "a", 120.0, 90.0), note_frame("n2", "B", "b", 125.0, 95.0)]);
    let mut h = mount_canvas(doc.clone(), true, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Shift+T");
    let tidied = h.state().shown_doc().unwrap();
    assert_ne!((tidied.frames[0].x, tidied.frames[1].x), (doc.frames[0].x, doc.frames[1].x));

    h.press("Cmd+Z");
    let restored = h.state().shown_doc().unwrap();
    assert!((restored.frames[0].x - 120.0).abs() < 1e-6);
    assert!((restored.frames[1].x - 125.0).abs() < 1e-6);
}

/// ts: 4c: ⇧T announces how many frames moved and how many locked ones stayed
#[test]
fn c4_shift_t_announces_moved_and_locked_counts() {
    let mut locked = note_frame("n1", "Locked", "a", 0.0, 0.0);
    locked.locked = Some(true);
    let doc =
        doc_with_frames(vec![locked, note_frame("n2", "B", "b", 10.0, 10.0), note_frame("n3", "C", "c", 15.0, 15.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Shift+T");
    assert!(h.state().announcement.contains("Tidied"));
    assert!(h.state().announcement.contains("locked"));
}

/// ts: 4c: ⇧T with nothing to tidy announces it, both times, and records no undo step
#[test]
fn c4_shift_t_nothing_to_tidy_announces_both_times_with_no_undo() {
    let doc = doc_with_frames(vec![note_frame("n1", "Solo", "a", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Shift+T");
    assert_eq!(h.state().announcement, "Nothing to tidy up.");
    assert!(!h.state().sync.view().can_undo);
    let first_text = h.state().announcement.clone();
    let first_seq = h.state().announcement_seq;

    h.press("Shift+T");
    assert_eq!(h.state().announcement.trim_end_matches('\u{a0}'), "Nothing to tidy up.");
    assert_ne!(h.state().announcement, first_text);
    assert!(h.state().announcement_seq > first_seq);
    assert!(!h.state().sync.view().can_undo);
}

/// ts: 4c: ⇧T in a note being edited types a T
#[test]
fn c4_shift_t_in_edited_note_does_not_tidy() {
    let doc = doc_with_frames(vec![note_frame("n1", "A", "a", 10.0, 10.0), note_frame("n2", "B", "b", 15.0, 15.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.focus("note-text-n1");
    h.press("Shift+T");
    assert!((h.state().shown_doc().unwrap().frames[1].x - 15.0).abs() < 1e-6);
}

/// ts: 4c: flag off: ⇧T does nothing
#[test]
fn c4_flag_off_shift_t_does_nothing() {
    let doc = doc_with_frames(vec![note_frame("n1", "A", "a", 10.0, 10.0), note_frame("n2", "B", "b", 15.0, 15.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Shift+T");
    assert!((h.state().shown_doc().unwrap().frames[1].x - 15.0).abs() < 1e-6);
}

/// ts: 4c: Tidy up in Properties tidies the selection, or the page with nothing selected
#[test]
fn c4_tidy_up_in_properties_tidies_selection_or_page() {
    let doc = doc_with_frames(vec![
        note_frame("n1", "A", "a", 10.0, 10.0),
        note_frame("n2", "B", "b", 15.0, 15.0),
        note_frame("n3", "C", "c", 900.0, 900.0),
    ]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Properties });
        s.selection.insert("n1".into());
        s.selection.insert("n2".into());
        s.sync_effects();
    });
    assert!(h.click("design-side-panel-tidy"));
    let after_sel = h.state().shown_doc().unwrap();
    assert!((after_sel.frames[2].x - 900.0).abs() < 1e-6, "unselected n3 stays put");

    h.update(|s, _| {
        s.selection.clear();
        s.sync_effects();
    });
    assert!(h.click("design-side-panel-tidy"));
    assert!(h.state().announcement.contains("Tidied") || h.state().announcement == "Nothing to tidy.");
}

/// ts: 5a (S279): I closes the side panel from inside it and puts focus back on the canvas; typing i in a panel field doesn't
#[test]
fn c5a_s279_i_closes_side_panel_from_inside_except_in_text_field() {
    let doc = doc_with_frames(vec![note_frame("n1", "A", "a", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("n1".into());
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Properties });
    });
    assert!(h.by_key("design-side-panel").is_some());

    // Typing `i` in a text input or select combobox inside the panel must NOT close it.
    h.update(|s, tx| {
        assert!(!s.handle_key(&key_ev("KeyI"), true, false, true, Some(tx)));
        assert!(!s.handle_key(&key_ev("KeyI"), false, true, true, Some(tx)));
    });
    assert!(h.state().panel.open);

    // Pressing `I` on a non-editable panel control DOES close it and returns focus to canvas.
    h.focus("design-side-panel-tabs-properties");
    h.press("i");
    assert!(!h.state().panel.open);
    assert_eq!(h.focused().as_deref(), Some(CANVAS_REGION_KEY));
}

/// ts: 4c: ⇧⌘C copies the view with nothing selected and says so; the chrome is hidden only while it's taken
#[test]
fn c4_shift_cmd_c_copies_view_hiding_chrome_only_during_capture() {
    let mut backend = default_backend();
    backend.copy_image_reply = CopyImageReply::Ok { width: 1000, height: 800 };
    let mut h = mount_canvas(empty_design_canvas(), true, backend, BTreeMap::new());
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+Shift+C");
    assert_eq!(h.state().ipc.borrow().copy_image_calls.len(), 1);
    assert!(h.state().ipc.borrow().copy_image_calls[0].4);
    assert!(!h.state().capturing_chrome);
    assert!(toasts_of(&h).iter().any(|t| t.title.contains("Copied")));
}

/// ts: 4c: a copy main can't make says the canvas couldn't be copied
#[test]
fn c4_copy_image_failure_says_canvas_could_not_be_copied() {
    let mut backend = default_backend();
    backend.copy_image_reply = CopyImageReply::Error("capture-failed".into());
    let mut h = mount_canvas(empty_design_canvas(), true, backend, BTreeMap::new());
    h.update(|s, _| s.copy_image());
    assert!(toasts_of(&h).iter().any(|t| t.title == "The canvas couldn't be copied."));
}

/// ts: 4c: Copy as image in Properties copies too
#[test]
fn c4_copy_as_image_in_properties_copies_too() {
    let mut h = mount_canvas(empty_design_canvas(), true, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Properties });
        s.sync_effects();
    });
    assert!(h.click("design-side-panel-copy-image"));
    assert_eq!(h.state().ipc.borrow().copy_image_calls.len(), 1);
}

/// ts: 4c: ⇧⌘C copies nothing while presenting, inside an entered page, or with the flag off
#[test]
fn c4_shift_cmd_c_blocked_when_presenting_entered_or_flag_off() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc.clone(), true, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.start_present(None, false);
        assert!(!s.handle_key(&shift_cmd_key("KeyC"), false, false, false, Some(tx)));
        s.stop_presenting(Some(tx));
        s.entered = Some("f1".into());
        assert!(!s.handle_key(&shift_cmd_key("KeyC"), false, false, false, Some(tx)));
    });
    assert!(h.state().ipc.borrow().copy_image_calls.is_empty());

    let mut h_off = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h_off.update(|s, tx| {
        assert!(!s.handle_key(&shift_cmd_key("KeyC"), false, false, false, Some(tx)));
    });
    assert!(h_off.state().ipc.borrow().copy_image_calls.is_empty());
}

/// ts: 4c: Remove on a kept measurement takes it out in one undo step, ⌘Z brings it back, and focus is on the canvas
#[test]
fn c4_remove_kept_measurement_undoes_and_focuses_canvas() {
    let mut frame = app_frame("a1", "/pricing", "Pricing", 0.0, 0.0);
    frame.measures = Some(vec![make_measure("m1", 16, 0, 0, 0)]);
    let mut h = mount_canvas(doc_with_frames(vec![frame]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.kept_measures.set_open_key(Some("a1:m1".into()));
    });
    assert!(h.click(KEPT_MEASURE_REMOVE_KEY));
    assert!(h.state().shown_doc().unwrap().frames[0].measures.as_deref().unwrap_or(&[]).is_empty());
    assert_eq!(h.focused().as_deref(), Some(CANVAS_REGION_KEY));

    h.press("Cmd+Z");
    assert_eq!(h.state().shown_doc().unwrap().frames[0].measures.as_ref().unwrap().len(), 1);
}

/// ts: 4c: the Arrange section lists the selected page's kept measurements; Remove removes one, says so, and keeps focus in the section
#[test]
fn c4_arrange_section_lists_kept_measurements_and_keeps_focus_on_remove() {
    let mut frame = app_frame("a1", "/pricing", "Pricing", 0.0, 0.0);
    frame.measures = Some(vec![make_measure("m1", 16, 0, 0, 0), make_measure("m2", 24, 0, 0, 0)]);
    let mut h = mount_canvas(doc_with_frames(vec![frame]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("a1".into());
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Properties });
        s.sync_effects();
    });
    assert!(h.by_key("design-side-panel-arrange").is_some());
    assert!(h.by_key("remove-measure-m1").is_some());
    assert!(h.click("remove-measure-m1"));
    assert_eq!(h.state().announcement, "Removed the measurement.");
    assert!(h.by_key("remove-measure-m2").is_some());
    assert_eq!(h.state().shown_doc().unwrap().frames[0].measures.as_ref().unwrap().len(), 1);
}

/// ts: 4c: ⌘F inside a measurement popover opens Find a frame
#[test]
fn c4_cmd_f_inside_measurement_popover_opens_find_frame() {
    let mut frame = app_frame("a1", "/pricing", "Pricing", 0.0, 0.0);
    frame.measures = Some(vec![make_measure("m1", 16, 0, 0, 0)]);
    let mut h = mount_canvas(doc_with_frames(vec![frame]), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.kept_measures.set_open_key(Some("a1:m1".into()));
    });
    h.focus(KEPT_MEASURE_REMOVE_KEY);
    h.press("Cmd+f");
    assert!(h.state().find.open);
}

/// ts: 4c: flag off: kept measurements in the document aren't drawn or located
#[test]
fn c4_flag_off_kept_measurements_not_drawn() {
    let mut frame = app_frame("a1", "/pricing", "Pricing", 0.0, 0.0);
    frame.measures = Some(vec![make_measure("m1", 16, 0, 0, 0)]);
    let mut h = mount_canvas(doc_with_frames(vec![frame]), false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("a1".into());
        s.set_panel(DesignPanelState { open: true, tab: DesignPanelTab::Properties });
    });
    assert!(h.by_key("remove-measure-m1").is_none());
    assert!(h.by_key(KEPT_MEASURE_POPOVER_KEY).is_none());
}

/// ts: 4b: with the minimap on, an app frame with an error has the error class in the minimap and loses it when the error clears
#[test]
fn c4b_minimap_shows_error_class_for_errored_app_frame_and_clears() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    assert!(h.click("canvas-zoom-minimap"));
    assert!(h.by_key("minimap-node-a1").is_some());
    assert_eq!(h.by_key("minimap-node-a1").unwrap().name(), Some("minimap-node:a1"));

    h.update(|s, _| s.note_page_error("a1", "ReferenceError: boom"));
    assert!(h.state().frame_has_error("a1"));
    assert!(h.by_key("minimap-node-a1").unwrap().name().unwrap().contains("design-minimap-error"));

    h.update(|s, _| s.note_frame_signal("a1", "hmr"));
    tick(&mut h, 500);
    assert!(!h.state().frame_has_error("a1"));
    assert_eq!(h.by_key("minimap-node-a1").unwrap().name(), Some("minimap-node:a1"));
}

/// ts: 5a: Check consistency on this page opens the Checks tab, lists what it found, and says so once
#[test]
fn c5a_check_consistency_opens_checks_tab_lists_findings_and_announces_once() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.design_systems.insert(
        ".".into(),
        ok_design_system(
            ".",
            "DESIGN.md",
            vec![DesignMdTokenWire {
                path: "spacing.md".into(),
                kind: "dimension".into(),
                value: "16px".into(),
                parts: None,
            }],
        ),
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    let mut posted = None;
    h.update(|s, _| {
        posted = Some(register_test_probe(s, "a1", "page-1"));
    });
    let posted = posted.unwrap();
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-check-consistency"));
    let vars = vec![AppCssVar { name: "--spacing-md".into(), value: "16px".into() }];
    let groups = vec![ScanGroup {
        property: ScanProperty::Padding,
        value: "19px".into(),
        count: 3,
        examples: vec![ScanExample {
            selector: ".card".into(),
            tag: "div".into(),
            text: "Pro".into(),
            rect: DesignRect { x: 10.0, y: 10.0, w: 100.0, h: 40.0 },
        }],
    }];
    h.update(|s, _| answer_probe_requests(s, "a1", "page-1", &posted, &vars, &groups));
    assert!(h.state().panel.open);
    assert_eq!(h.state().panel.tab, DesignPanelTab::Consistency);
    assert!(h.by_key("design-consistency-panel").is_some());
    assert!(h.by_key("design-consistency-off-scale").is_some());
    assert!(!h.state().announcement.is_empty());
    assert_eq!(h.state().ipc.borrow().drift_checked_calls, vec![(TEST_CHAT.into(), 1)]);
}

/// ts: 5a: Show selects the frame and outlines the example, with no undo step and nothing saved
#[test]
fn c5a_show_selects_frame_and_outlines_example_without_save_or_undo() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.design_systems.insert(
        ".".into(),
        ok_design_system(
            ".",
            "DESIGN.md",
            vec![DesignMdTokenWire {
                path: "spacing.md".into(),
                kind: "dimension".into(),
                value: "16px".into(),
                parts: None,
            }],
        ),
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    let mut posted = None;
    h.update(|s, _| {
        posted = Some(register_test_probe(s, "a1", "page-1"));
    });
    let posted = posted.unwrap();
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-check-consistency"));
    let vars = vec![AppCssVar { name: "--spacing-md".into(), value: "16px".into() }];
    let groups = vec![ScanGroup {
        property: ScanProperty::Padding,
        value: "19px".into(),
        count: 2,
        examples: vec![ScanExample {
            selector: ".card".into(),
            tag: "div".into(),
            text: "Pro".into(),
            rect: DesignRect { x: 10.0, y: 10.0, w: 100.0, h: 40.0 },
        }],
    }];
    h.update(|s, _| answer_probe_requests(s, "a1", "page-1", &posted, &vars, &groups));
    assert!(h.click("offscale-show-0"));

    assert!(h.state().selection.contains("a1"));
    assert!(posted.borrow().iter().any(|cmd| matches!(
        cmd,
        FrameCommand::App(AppBridgeCommand::Highlight { selector: Some(sel), .. }) if sel == ".card"
    )));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.state().last_saved_doc().is_none());
    assert!(!h.state().sync.view().can_undo);
}

/// ts: 5a: a frame whose app isn't running, or that shows an error card, is listed as not checked
#[test]
fn c5a_stopped_app_or_error_card_listed_as_not_checked() {
    let mut f_stopped = app_frame("a1", "/pricing", "Stopped App", 0.0, 0.0);
    f_stopped.app_root = Some("apps/web".into());
    let f_errored = app_frame("a2", "/docs", "Broken App", 1320.0, 0.0);
    let mut h = mount_canvas(
        doc_with_frames(vec![f_stopped, f_errored]),
        true,
        running_app_backend(&[(".", "App")]),
        BTreeMap::new(),
    );
    h.update(|s, _| {
        s.note_page_error("a2", "500");
    });
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-check-consistency"));
    assert!(h.by_key("design-consistency-skipped").is_some());
    let res = h.state().consistency_results.as_ref().unwrap();
    assert_eq!(res.skipped.len(), 2);
}

/// A page that never stops erroring still has its error told to main, and its card's source asked for.
#[test]
fn a_page_error_is_told_to_main_and_its_source_is_shown() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.element_sources.insert("src/Probe.tsx".into(), ("src/Probe.tsx".into(), Some(12)));
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    let at = DesignAppFrameErrorAt { path: "src/Probe.tsx".into(), line: Some(12) };
    h.update(|s, tx| s.poll(1_000, tx));
    for tick in 1..=100_i64 {
        let at = at.clone();
        h.update(move |s, tx| {
            let now = s.sync.now_ms as f64;
            s.stores.feedback.borrow_mut().note_page_error("a1", PageErrorKind::Error, "Boom", Some(at), now);
            s.sync_effects();
            s.poll(1_000 + tick * 16, tx);
        });
    }
    let reports = h.state().ipc.borrow().frame_error_reports.clone();
    assert!(!reports.is_empty() && reports.len() <= 7, "one report a quarter second: {}", reports.len());
    let error = reports.last().and_then(|r| r.error.clone()).expect("an error");
    assert_eq!((error.message.as_str(), error.at.as_ref()), ("Boom", Some(&at)));
    assert_eq!(h.state().app_nodes["a1"].card_source, Some(ErrorCardSource::Found("src/Probe.tsx:12".into())));
}

/// A page answers through its own node, not the shell, so the app's poll has to finish the check.
#[test]
fn c5a_the_apps_poll_finishes_a_check_the_pages_answered_or_let_time_out() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    let mut posted = None;
    h.update(|s, _| posted = Some(register_test_probe(s, "a1", "page-1")));
    let posted = posted.expect("the probe");
    h.update(|s, _| s.check_consistency(None));
    for cmd in posted.borrow_mut().drain(..) {
        let FrameCommand::App(cmd) = cmd else { continue };
        let reply = match cmd {
            AppBridgeCommand::TokensRead { request_id } => AppBridgeMessage::Tokens(AppTokensReply {
                request_id,
                vars: vec![],
                root_font_size: 16.0,
                truncated: false,
            }),
            AppBridgeCommand::Scan { request_id } => {
                AppBridgeMessage::Scanned(AppScanReply { request_id, groups: vec![], elements: 1, truncated: false })
            }
            _ => continue,
        };
        h.state().stores.probes.borrow_mut().deliver_frame_reply("a1", "page-1", FrameReply::App(reply));
    }
    assert!(h.state().consistency_running);
    h.update(|s, tx| s.poll(1_000, tx));
    assert!(!h.state().consistency_running, "the answers finish the check");
    assert_eq!(h.state().consistency_results.as_ref().map(|r| r.skipped.len()), Some(0));

    // A page that never answers is left out once its time is up.
    h.update(|s, _| s.check_consistency(None));
    h.update(|s, tx| s.poll(2_000, tx));
    assert!(h.state().consistency_running);
    h.update(|s, tx| s.poll(4_100, tx));
    assert!(!h.state().consistency_running, "the timeout finishes the check");
    assert_eq!(h.state().consistency_results.as_ref().map(|r| r.skipped.len()), Some(1));
}

/// Show's outline goes after its three seconds in the app too, which only polls.
#[test]
fn c5a_the_apps_poll_takes_shows_outline_away() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    let mut posted = None;
    h.update(|s, _| posted = Some(register_test_probe(s, "a1", "page-1")));
    let posted = posted.expect("the probe");
    h.update(|s, tx| s.poll(1_000, tx));
    let example = OffScaleExample {
        selector: ".odd".into(),
        tag: "div".into(),
        text: String::new(),
        rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        frame_id: "a1".into(),
        route: "/pricing".into(),
    };
    h.update(|s, _| s.show_consistency_example(&example));
    let cleared = || {
        let posted = posted.borrow();
        posted.iter().any(|c| matches!(c, FrameCommand::App(AppBridgeCommand::HighlightClear { .. })))
    };
    h.update(|s, tx| s.poll(3_900, tx));
    assert!(!cleared());
    h.update(|s, tx| s.poll(4_100, tx));
    assert!(cleared());
}

/// Edit text enters the frame on the canvas, so its page takes input; leaving the frame commits it.
#[test]
fn edit_text_enters_the_frame_and_leaving_it_finishes_the_edit() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    let mut posted = None;
    h.update(|s, _| posted = Some(register_test_probe(s, "a1", "page-1")));
    let posted = posted.expect("the probe");
    let frame = h.state().shown_doc().expect("the canvas").frames[0].clone();
    h.update(|s, _| {
        s.inspect.open_on(&frame, InspectAsk::Root);
        let open = s.inspect.inspector.as_mut().expect("the inspector");
        open.pending = false;
        open.not_live = None;
        open.element = Some(editable_tagline());
    });
    posted.borrow_mut().clear();
    h.update(|s, _| s.inspect.start_edit_text());
    h.update(|s, tx| s.poll(1_000, tx));
    assert_eq!(h.state().entered.as_deref(), Some("a1"), "the canvas entered the frame");
    let asked = |wanted: fn(&AppBridgeCommand) -> bool| {
        posted.borrow().iter().any(|c| matches!(c, FrameCommand::App(c) if wanted(c)))
    };
    assert!(asked(|c| matches!(c, AppBridgeCommand::EditBegin { .. })));
    assert!(!asked(|c| matches!(c, AppBridgeCommand::EditFinish { .. })));

    // What the page says reaches Inspect as its node reports it: an HMR update keeps the edit
    // open, and a new page load ends it.
    h.state().stores.probes.borrow_mut().deliver_frame_event("a1", FrameEvent::Hmr);
    h.update(|s, tx| s.poll(1_016, tx));
    assert!(h.state().inspect.text_edit.is_some());

    // A press on the canvas outside the page leaves it.
    h.update(|s, _| {
        s.entered = None;
        s.sync_effects();
    });
    assert_eq!(h.state().inspect.entered_frame_id, None);
    assert!(asked(|c| matches!(c, AppBridgeCommand::EditFinish { cancel: false })));
    let ready = FrameEvent::Ready { page_key: "page-2".into() };
    h.state().stores.probes.borrow_mut().deliver_frame_event("a1", ready);
    h.update(|s, tx| s.poll(1_032, tx));
    assert!(h.state().inspect.text_edit.is_none());
}

fn editable_tagline() -> DesignInspectedElement {
    DesignInspectedElement {
        selector: "#tagline".into(),
        tag: "p".into(),
        text: "Ship faster".into(),
        rect: DesignRect { x: 10.0, y: 10.0, w: 120.0, h: 40.0 },
        parent_rect: None,
        parent: None,
        crumbs: vec!["main".into(), "#tagline".into()],
        values: DesignInspectValues {
            size: DesignInspectSize { width: 120.0, height: 40.0 },
            font: DesignInspectFont { family: None, size: None, weight: None, line_height: None, tracking: None },
            box_model: DesignInspectBox {
                padding: [Some(0.0); 4],
                display: None,
                gap: DesignInspectGap { row: None, column: None },
                align: None,
                justify: None,
            },
            radius: [Some(0.0); 4],
            color: None,
            background: None,
            other_space: None,
        },
        source: None,
        steps: None,
        editable: Some(true),
        own_text: true,
    }
}

/// ts: 5a: Check consistency in an app frame's More menu checks that frame only
#[test]
fn c5a_check_consistency_in_frame_more_menu_checks_only_that_frame() {
    let doc = doc_with_frames(vec![
        app_frame("a1", "/pricing", "Pricing", 0.0, 0.0),
        app_frame("a2", "/docs", "Docs", 1320.0, 0.0),
    ]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    let mut p1 = None;
    let mut p2 = None;
    h.update(|s, _| {
        p1 = Some(register_test_probe(s, "a1", "page-1"));
        p2 = Some(register_test_probe(s, "a2", "page-1"));
    });
    let p1 = p1.unwrap();
    let p2 = p2.unwrap();
    assert!(h.click("app-more-a1-trigger"));
    assert!(h.click("app-more-a1-menu-check-consistency"));
    assert!(!p1.borrow().is_empty());
    assert!(p2.borrow().is_empty());
}

/// ts: 5a: switching pages while a check runs drops it, and the new page's Checks tab can check at once
#[test]
fn c5a_switching_pages_drops_inflight_check_and_new_page_can_check_at_once() {
    let mut f1 = app_frame("a1", "/pricing", "Pricing", 0.0, 0.0);
    f1.page_id = "p1".into();
    let mut f2 = app_frame("a2", "/docs", "Docs", 0.0, 0.0);
    f2.page_id = "p2".into();
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Docs")], vec![f1, f2]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    let mut p2 = None;
    h.update(|s, _| {
        let _ = register_test_probe(s, "a1", "p1");
    });
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-check-consistency"));
    assert!(h.state().consistency_running);

    h.update(|s, _| {
        s.show_page("p2");
        p2 = Some(register_test_probe(s, "a2", "p2"));
    });
    let p2 = p2.unwrap();
    assert!(!h.state().consistency_running);
    assert!(h.state().consistency_results.is_none());

    assert!(h.click("design-consistency-check-btn"));
    h.update(|s, _| answer_probe_requests(s, "a2", "p2", &p2, &[], &[]));
    assert!(h.state().consistency_results.is_some());
    assert_eq!(h.state().consistency_results.as_ref().unwrap().checked, 1);
}

/// ts: 5a: flag off: no Check consistency items and no Checks tab, and a stored Checks tab opens Properties
#[test]
fn c5a_flag_off_hides_checks_and_falls_back_stored_checks_tab_to_properties() {
    let mut storage = BTreeMap::new();
    storage.insert(PANEL_STORAGE_KEY.into(), r#"{"open":true,"tab":"consistency"}"#.into());
    let h = mount_canvas(empty_design_canvas(), false, default_backend(), storage);
    assert!(h.by_key("page-check-consistency").is_none());
    assert!(h.by_key("design-side-panel-tabs-consistency").is_none());
    assert_eq!(h.state().panel.tab, DesignPanelTab::Properties);
}

/// ts: 5a: Update code, Update DESIGN.md, Add to chat and Fix all put chips in the message, and none counts as a point used
#[test]
fn c5a_consistency_chip_actions_add_chips_without_counting_point_used() {
    let doc = doc_with_frames(vec![app_frame("a1", "/pricing", "Pricing", 0.0, 0.0)]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.design_systems.insert(
        ".".into(),
        ok_design_system(
            ".",
            "DESIGN.md",
            vec![
                DesignMdTokenWire {
                    path: "colors.primary".into(),
                    kind: "color".into(),
                    value: "#112233".into(),
                    parts: None,
                },
                DesignMdTokenWire {
                    path: "spacing.md".into(),
                    kind: "dimension".into(),
                    value: "16px".into(),
                    parts: None,
                },
            ],
        ),
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    let mut posted = None;
    h.update(|s, _| {
        posted = Some(register_test_probe(s, "a1", "page-1"));
    });
    let posted = posted.unwrap();
    assert!(h.click("page-picker-trigger"));
    assert!(h.click("page-check-consistency"));
    let vars = vec![
        AppCssVar { name: "--color-primary".into(), value: "#445566".into() },
        AppCssVar { name: "--spacing-md".into(), value: "16px".into() },
    ];
    let groups = vec![ScanGroup {
        property: ScanProperty::Padding,
        value: "19px".into(),
        count: 2,
        examples: vec![ScanExample {
            selector: ".card".into(),
            tag: "div".into(),
            text: "Card".into(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 80.0, h: 40.0 },
        }],
    }];
    h.update(|s, _| answer_probe_requests(s, "a1", "page-1", &posted, &vars, &groups));
    assert!(h.click("drift-code-0"));
    assert!(h.click("drift-md-0"));
    assert!(h.click("offscale-add-0"));
    assert!(h.click("design-consistency-fix-all-btn"));

    let chips = h.state().current_element_chips();
    assert!(chips.iter().any(|c| matches!(c, DesignChip::Drift(_))));
    assert!(chips.iter().any(|c| matches!(c, DesignChip::Consistency(_))));
    assert!(h.state().ipc.borrow().point_used_calls.is_empty());
}

/// ts: 5b: flag off: a stored styles frame isn't drawn or listed, Fit to screen ignores it, and saving keeps it in the document byte for byte
#[test]
fn c5b_flag_off_hides_styles_frame_and_preserves_it_on_save() {
    let st = styles_frame("st1", ".", "page-1");
    let doc = doc_with_frames(vec![note_frame("n1", "Note", "hi", 0.0, 0.0), st.clone()]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.by_key("frame-node-st1").is_none());
    assert_eq!(h.state().shown_nodes().len(), 1);
    assert_eq!(h.state().shown_nodes()[0].id, "n1");

    assert!(h.click("design-toolbar-note"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    let saved = h.state().last_saved_doc().unwrap();
    let kept = saved.frames.iter().find(|f| f.id == "st1").unwrap();
    assert_eq!(kept, &st);
}

/// ts: 5b: flag on: ⌘D on a Styles frame selects it and announces Already on this page
#[test]
fn c5b_flag_on_cmd_d_on_styles_frame_announces_already_on_this_page() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("st1".into());
    });
    h.focus(CANVAS_REGION_KEY);
    h.press("Cmd+D");
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
    assert!(h.state().selection.contains("st1"));
    assert_eq!(h.state().announcement, "Already on this page");
}

/// ts: 5b: Add ▸ Styles frame places at once with one app, offers a submenu with two, and is disabled with none
#[test]
fn c5b_add_styles_frame_single_two_and_none() {
    // One app -> places at once.
    let mut backend1 = running_app_backend(&[("apps/web", "Web")]);
    backend1.place_styles_replies.push_back(PlaceStylesReply::Placed { id: "st-new".into(), page_id: "page-1".into() });
    let mut h1 = mount_canvas(empty_design_canvas(), true, backend1, BTreeMap::new());
    assert!(h1.click("design-toolbar-add"));
    assert!(h1.click("add-styles-frame"));
    assert_eq!(
        h1.state().ipc.borrow().place_styles_calls,
        vec![(TEST_CHAT.into(), "apps/web".into(), "page-1".into())]
    );

    // Two apps -> opens submenu.
    let backend2 = running_app_backend(&[("apps/web", "Web"), ("apps/admin", "Admin")]);
    let mut h2 = mount_canvas(empty_design_canvas(), true, backend2, BTreeMap::new());
    assert!(h2.click("design-toolbar-add"));
    assert!(h2.click("add-styles-frame"));
    assert!(h2.by_key("add-styles-app-apps/web").is_some());
    assert!(h2.by_key("add-styles-app-apps/admin").is_some());

    // Zero apps -> disabled item.
    let mut h0 = mount_canvas(empty_design_canvas(), true, default_backend(), BTreeMap::new());
    assert!(h0.click("design-toolbar-add"));
    assert!(h0.by_role("menuitem", "Styles frame No web app in this workspace").is_some());
    let _ = h0.click("add-styles-frame");
    assert!(h0.state().ipc.borrow().place_styles_calls.is_empty());
}

/// ts: 5b: an already answer selects and shows the existing frame
#[test]
fn c5b_already_answer_selects_and_shows_existing_frame() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.place_styles_replies.push_back(PlaceStylesReply::Already { id: "st1".into(), page_id: "page-1".into() });
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| s.add_styles_frame("."));
    assert!(h.state().selection.contains("st1"));
    assert_eq!(h.state().announcement, "Showing Styles");
}

/// ts: 5b: a reply after the page changed is dropped
#[test]
fn c5b_reply_after_page_change_is_dropped() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home"), ("p2", "Pricing")], vec![styles_frame("st1", ".", "p1")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.hold_place_styles = true;
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| {
        s.add_styles_frame(".");
        s.show_page("p2");
    });
    let req_id = *h.state().ipc.borrow().place_styles_req_ids.last().unwrap();
    h.update(|s, _| {
        s.deliver_place_styles_reply(req_id, PlaceStylesReply::Already { id: "st1".into(), page_id: "p1".into() });
    });
    assert_eq!(h.state().page_id(), "p2");
    assert!(!h.state().selection.contains("st1"));
}

/// ts: 5b: the canvas hidden while Add ▸ Styles frame waits for the pending save places nothing
#[test]
fn c5b_hiding_canvas_while_waiting_for_save_places_nothing() {
    let backend = running_app_backend(&[(".", "App")]);
    let mut h = mount_canvas(empty_design_canvas(), true, backend, BTreeMap::new());
    h.update(|s, _| {
        s.set_hidden(true);
        s.add_styles_frame(".");
    });
    assert!(h.state().ipc.borrow().place_styles_calls.is_empty());
}

/// ts: 5b: a designSystemChanged for this workspace has that app root's token sets ask DESIGN.md again; another workspace's, or one with the flag off, asks nothing
#[test]
fn c5b_design_system_changed_rereads_token_set_only_for_own_workspace_when_flag_on() {
    let mut h = mount_canvas(empty_design_canvas(), true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.register_token_set_reader(".");
        s.on_design_system_changed("ws-other", ".");
    });
    assert_eq!(h.state().token_set_read_count("."), 1);

    h.update(|s, _| s.on_design_system_changed(TEST_WORKSPACE, "."));
    assert_eq!(h.state().token_set_read_count("."), 2);

    let mut h_off = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    h_off.update(|s, _| {
        s.register_token_set_reader(".");
        s.on_design_system_changed(TEST_WORKSPACE, ".");
    });
    assert_eq!(h_off.state().token_set_read_count("."), 1);
}

/// ts: 5b: double-click or Enter enters a Styles frame and Esc leaves it
#[test]
fn c5b_enter_enters_styles_frame_and_esc_leaves() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("st1".into());
    });
    h.focus(CANVAS_REGION_KEY);
    h.press("Enter");
    assert_eq!(h.state().entered.as_deref(), Some("st1"));

    h.press("Escape");
    assert!(h.state().entered.is_none());
}

/// ts: 5b: keys inside an entered Styles frame stay in it: the arrows move between its items and leave the frame where it is, and Backspace or Delete removes nothing
#[test]
fn c5b_keys_inside_entered_styles_frame_stay_in_it() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.design_systems.insert(
        ".".into(),
        ok_design_system(
            ".",
            "DESIGN.md",
            vec![
                DesignMdTokenWire {
                    path: "colors.primary".into(),
                    kind: "color".into(),
                    value: "#112233".into(),
                    parts: None,
                },
                DesignMdTokenWire {
                    path: "colors.accent".into(),
                    kind: "color".into(),
                    value: "#445566".into(),
                    parts: None,
                },
            ],
        ),
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("st1".into());
        s.entered = Some("st1".into());
    });
    let x_before = h.state().shown_doc().unwrap().frames[0].x;
    h.focus(CANVAS_REGION_KEY);
    h.press("ArrowRight");
    h.press("Backspace");
    h.press("Delete");
    assert_eq!(h.state().styles_focused_item, 1);
    assert_eq!(h.state().shown_doc().unwrap().frames.len(), 1);
    assert!((h.state().shown_doc().unwrap().frames[0].x - x_before).abs() < 1e-6);
}

/// ts: 5b: a swatch in an entered Styles frame adds a token chip with the frame's app root and main's DESIGN.md path
#[test]
fn c5b_swatch_in_entered_styles_frame_adds_token_chip() {
    let doc = doc_with_frames(vec![styles_frame("st1", "apps/web", "page-1")]);
    let mut backend = running_app_backend(&[("apps/web", "Web")]);
    backend.design_systems.insert(
        "apps/web".into(),
        ok_design_system(
            "apps/web",
            "apps/web/DESIGN.md",
            vec![DesignMdTokenWire {
                path: "colors.primary".into(),
                kind: "color".into(),
                value: "#112233".into(),
                parts: None,
            }],
        ),
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| {
        s.selection.insert("st1".into());
    });
    // Enter enters the frame and focuses its first section's item.
    h.focus(CANVAS_REGION_KEY);
    h.press("Enter");
    assert_eq!(h.focused().as_deref(), Some("styles-item-st1-Colors-colors.primary"));
    assert!(h.click("styles-item-st1-Colors-colors.primary"));
    let chips = h.state().current_element_chips();
    match &chips[0] {
        DesignChip::Token(tok) => {
            assert_eq!(tok.app_root, "apps/web");
            assert_eq!(tok.design_md_path, "apps/web/DESIGN.md");
            assert_eq!(tok.token, "colors.primary");
        }
        other => panic!("expected Token chip, got {other:?}"),
    }
}

/// ts: 5b: the watch list follows Styles frames added, removed and on other pages
#[test]
fn c5b_watch_list_follows_styles_frames_added_removed_and_across_pages() {
    let doc = doc_with_pages_and_frames(
        vec![("p1", "Home"), ("p2", "Tokens")],
        vec![styles_frame("st1", "apps/web", "p1"), styles_frame("st2", "apps/admin", "p2")],
    );
    let mut h =
        mount_canvas(doc, true, running_app_backend(&[("apps/web", "Web"), ("apps/admin", "Admin")]), BTreeMap::new());
    assert_eq!(
        h.state().ipc.borrow().styles_watch_calls.last().map(|(c, _, r)| (c.clone(), r.clone())),
        Some((TEST_CHAT.into(), vec!["apps/admin".into(), "apps/web".into()]))
    );

    h.update(|s, _| s.remove_frames(&["st1".into()]));
    assert_eq!(
        h.state().ipc.borrow().styles_watch_calls.last().map(|(c, _, r)| (c.clone(), r.clone())),
        Some((TEST_CHAT.into(), vec!["apps/admin".into()]))
    );
}

/// ts: 5b: a watch failure main reports shows the Styles frame's reopen line
#[test]
fn c5b_watch_failure_shows_reopen_line() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.styles_watch_failed = vec![".".into()];
    let h = mount_canvas(doc, true, backend, BTreeMap::new());
    assert!(a11y_text(&h).contains("Changes to DESIGN.md show when you reopen this canvas."));
}

/// ts: 5b: a designSystemChanged for another workspace doesn't re-read a Styles frame; one for its own does
#[test]
fn c5b_design_system_changed_rereads_styles_frame_only_for_own_workspace() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.design_systems.insert(".".into(), ok_design_system(".", "DESIGN.md", vec![]));
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    let initial = h.state().ipc.borrow().design_system_calls.len();

    h.update(|s, _| s.on_design_system_changed("ws-other", "."));
    assert_eq!(h.state().ipc.borrow().design_system_calls.len(), initial);

    h.update(|s, _| s.on_design_system_changed(TEST_WORKSPACE, "."));
    assert_eq!(h.state().ipc.borrow().design_system_calls.len(), initial + 1);
}

/// ts: 5b: the Styles frame's resizer stops at 480 × 360
#[test]
fn c5b_styles_frame_resizer_stops_at_480x360() {
    let doc = doc_with_frames(vec![styles_frame("st1", ".", "page-1")]);
    let mut h = mount_canvas(doc, true, running_app_backend(&[(".", "App")]), BTreeMap::new());
    h.update(|s, _| s.apply_resize_drag("st1", 200.0, 150.0, false));
    let f = &h.state().shown_doc().unwrap().frames[0];
    assert!((f.w - 480.0).abs() < 1e-6);
    assert!((f.h - 360.0).abs() < 1e-6);
}

/// Each mount of a card asks main again, so a card that comes back uses the new answer, not the
/// one its earlier page was admitted with.
#[test]
fn a_card_that_mounts_again_asks_main_again() {
    let doc = doc_with_frames(vec![component_frame("c1", ".", "src/Button.tsx", "Button")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    let answer = |port: u16| AppFrameMountReply {
        origin: format!("http://localhost:{port}"),
        card_path: "/__aiden/card".into(),
    };
    backend.app_frame_mounts.insert("c1".into(), answer(3000));
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    let asked = h.state().ipc.borrow().app_frame_mount_calls.len();
    assert_eq!(h.state().component_mounted_srcs["c1"], "http://localhost:3000/__aiden/card");

    h.state().ipc.borrow_mut().app_frame_mounts.insert("c1".into(), answer(3001));
    h.update(|s, _| s.set_hidden(true));
    h.update(|s, _| s.set_hidden(false));
    assert!(h.state().ipc.borrow().app_frame_mount_calls.len() > asked, "main hears of the new mount");
    assert_eq!(h.state().component_mounted_srcs["c1"], "http://localhost:3001/__aiden/card");
}

/// ts: 6a (UI B1 + M1 + m6): Return/Enter enters a mounted component card (dropping inert and setting data-app-frame-entered) and Esc leaves
#[test]
fn c6a_enter_enters_mounted_component_card_and_esc_leaves() {
    let doc = doc_with_frames(vec![component_frame("c1", ".", "src/Button.tsx", "Button")]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.app_frame_mounts.insert(
        "c1".into(),
        AppFrameMountReply { origin: "http://localhost:3000".into(), card_path: "/__aiden/card".into() },
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    assert!(h.state().component_mounted_srcs.contains_key("c1"));
    assert!(h.by_key("app-frame-iframe-c1").is_none(), "inert before Enter");
    assert!(h.state().entered.is_none());

    assert!(h.click("frame-node-c1"));
    h.press("Enter");
    assert_eq!(h.state().entered.as_deref(), Some("c1"));
    assert!(h.by_key("app-frame-iframe-c1").is_some(), "inert dropped when entered");
    assert!(h.by_key("frame-node-c1").unwrap().name().unwrap().contains("entered"));

    h.press("Escape");
    assert!(h.state().entered.is_none());
    assert!(h.by_key("app-frame-iframe-c1").is_none(), "inert restored on Esc");
}

/// ts: 6c (UI n1): receiveFocus preserves local own and select when a companion designCanvas:focus broadcast omits own right after a user click
#[test]
fn c6c_receive_focus_preserves_local_own_and_select_after_user_click() {
    let doc = doc_with_frames(vec![
        styles_frame("st1", ".", "page-1"),
        component_frame("c1", ".", "src/Button.tsx", "Button"),
    ]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.design_systems.insert(
        ".".into(),
        DesignSystemPayload {
            reply: DesignSystemReply::Ok {
                app_root: ".".into(),
                path: "DESIGN.md".into(),
                hash: "h-1".into(),
                tokens: Vec::new(),
            },
            component_refs: vec![StylesComponentRef {
                file: "src/Button.tsx".into(),
                export_name: Some("Button".into()),
                component_name: Some("Button".into()),
                status: StylesComponentRefStatus::Ok,
            }],
            wire: None,
        },
    );
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: Vec::new() };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| {
        s.note_interaction();
        s.activate_component_cards(".", "src/Button.tsx", Some("Button"));
        // Companion broadcast omits own/select right after the user click.
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["c1".into()],
            page_id: Some("page-1".into()),
            focus_id: Some(7),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert!(h.state().selection.contains("c1"));
    assert!(h.state().fitted_ids.contains(&"c1".to_owned()));
}

/// ts: hiding the stacked design canvas suspends live iframes without capturing occluded screenshots and restores them when shown
#[test]
fn hiding_stacked_canvas_suspends_live_iframes_without_occluded_capture() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.state().live.contains("f1"));
    assert!(h.elements().iter().any(|e| e.key.as_deref() == Some("file-frame-f1-iframe")));

    h.update(|s, _| s.set_hidden(true));
    assert!(h.state().live.is_empty());
    assert!(h.state().ipc.borrow().capture_calls.is_empty());

    h.update(|s, _| s.set_hidden(false));
    assert!(h.state().live.contains("f1"));
    assert!(h.elements().iter().any(|e| e.key.as_deref() == Some("file-frame-f1-iframe")));
}

/// ts: hiding the stacked design canvas while captures are in flight discards frame pixels and answers null for whole-canvas snapshots
#[test]
fn hiding_canvas_during_inflight_captures_discards_pixels_and_answers_null() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut backend = default_backend();
    backend.hold_captures = true;
    let mut h = mount_canvas(doc, false, backend, BTreeMap::new());
    let v = h.state().frame_version("f1", "index.html");
    h.update(|s, _| {
        s.on_snapshot_request("snap-1", TEST_CHAT);
        s.set_hidden(true);
    });
    let cap_reqs: Vec<u64> = h.state().ipc.borrow().capture_req_ids.clone();
    h.update(|s, _| {
        for req_id in cap_reqs {
            s.deliver_capture_reply(req_id, Some("data:image/png;base64,LATE".into()));
        }
    });
    assert!(
        h.state().stores.snapshots.borrow().peek("f1", &FrameSnapshotKey::from(i64::try_from(v).unwrap())).is_none()
    );
    assert_eq!(h.state().ipc.borrow().snapshot_answers, vec![("snap-1".into(), None)]);
}

/// ts: unmounting a visible design canvas while captures are in flight discards frame pixels and answers null for whole-canvas snapshots
#[test]
fn unmounting_visible_canvas_during_inflight_captures_discards_and_answers_null() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut backend = default_backend();
    backend.hold_captures = true;
    let mut h = mount_canvas(doc, false, backend, BTreeMap::new());
    let v = h.state().frame_version("f1", "index.html");
    h.update(|s, _| {
        s.on_snapshot_request("snap-2", TEST_CHAT);
        s.unmount();
    });
    let cap_reqs: Vec<u64> = h.state().ipc.borrow().capture_req_ids.clone();
    h.update(|s, _| {
        for req_id in cap_reqs {
            s.deliver_capture_reply(req_id, Some("data:image/png;base64,LATE".into()));
        }
    });
    assert!(
        h.state().stores.snapshots.borrow().peek("f1", &FrameSnapshotKey::from(i64::try_from(v).unwrap())).is_none()
    );
    assert_eq!(h.state().ipc.borrow().snapshot_answers, vec![("snap-2".into(), None)]);
}

/// ts: replacing a workspace folder refreshes mounted static frames' grant and re-registers their file watch
#[test]
fn replacing_workspace_folder_refreshes_grant_and_reregisters_watch() {
    let doc = doc_with_frames(vec![file_frame("f1", "pages/home.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    let before_src = h.state().file_frame_src("f1", "pages/home.html").unwrap();
    let watch_count = h.state().ipc.borrow().watch_calls.len();

    h.update(|s, _| {
        s.ipc.borrow_mut().grant_reply = GrantReply { grant: Some("c".repeat(52)), v2_backup_dir: None };
        s.on_workspaces_changed(Some("replaced"));
    });
    let after_src = h.state().file_frame_src("f1", "pages/home.html").unwrap();
    assert_ne!(before_src, after_src);
    assert!(h.state().ipc.borrow().watch_calls.len() > watch_count);
}

/// ts: save refusal shows a persistent error banner with Undo, Discard & reload, and Download backup, and Undo recovers
#[test]
fn save_refusal_shows_persistent_banner_with_recovery_actions_and_undo_recovers() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::Invalid {
            issues: vec!["too-large".into()],
        }));
    });
    assert!(h.click("design-toolbar-note"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.by_key("save-error-banner").is_some());
    assert!(h.by_key("save-error-undo").is_some());
    assert!(h.by_key("save-error-discard").is_some());
    assert!(h.by_key("save-error-download").is_some());

    assert!(h.click("save-error-undo"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.state().save_error().is_none());
    assert!(h.by_key("save-error-banner").is_none());
}

/// ts: transient save failure shows Try again (not Undo) and recovers on click
#[test]
fn transient_save_failure_shows_try_again_and_recovers_on_click() {
    let mut h = mount_canvas(empty_design_canvas(), false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.push_save_reply(ScriptedSaveReply::Immediate(DesignCanvasSaveReply::TransportError { message: "io".into() }));
    });
    assert!(h.click("design-toolbar-note"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.by_key("save-error-retry").is_some());
    assert!(h.by_key("save-error-undo").is_none());

    assert!(h.click("save-error-retry"));
    tick(&mut h, DESIGN_CANVAS_SAVE_DELAY_MS);
    assert!(h.state().save_error().is_none());
    assert!(h.by_key("save-error-banner").is_none());
}

/// ts: v2BackupDir in designCanvas:grant shows a one-time backup notice toast even if workspaces:changed cancels the first effect
#[test]
fn v2_backup_dir_shows_one_time_toast_even_after_workspaces_changed() {
    let mut backend = default_backend();
    backend.hold_grants = true;
    let mut h = mount_canvas(empty_design_canvas(), false, backend, BTreeMap::new());
    let first_gen = h.state().ipc.borrow().grant_generations[0];
    h.update(|s, _| {
        s.on_workspaces_changed(Some("replaced"));
        s.deliver_grant_reply(
            first_gen,
            GrantReply { grant: Some("a".repeat(52)), v2_backup_dir: Some("/tmp/design-v2-backup".into()) },
        );
    });
    let toasts = toasts_of(&h);
    let backup_toasts: Vec<_> = toasts.iter().filter(|t| t.title.contains("/tmp/design-v2-backup")).collect();
    assert_eq!(backup_toasts.len(), 1);
}
