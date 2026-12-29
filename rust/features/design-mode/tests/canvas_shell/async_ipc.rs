//! The canvas over an IPC that answers later, as the desktop's does: nothing is settled, shown or
//! said until the reply arrives, and then it is what the reply says.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, DesignViewport, empty_design_canvas};
use aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell;
use aiden_feature_design_mode::canvas_shell::design_view::KeptDesignView;
use aiden_feature_design_mode::canvas_shell::ipc::{
    CopyImageReply, DesignCanvasIpc, DesignCanvasSaveOptions, DesignCanvasSaveReply, DesignSystemPayload,
    FrameSourceReply, IpcDispatch, PlaceComponentsReply,
};
use aiden_feature_design_mode::canvas_shell::save_notice::LATE_SAVE_MS;
use aiden_feature_design_mode::frame_helpers::styles_frame_data::StylesWatchAnswer;
use aiden_feature_design_mode::panels::side_panel::{DesignPanelTab, FrameSourceState};

struct LateIpc {
    stored: DesignCanvas,
    /// Saves are answered when the test says so.
    holds_saves: bool,
    saves: Vec<(u64, u64)>,
    kept: Vec<u64>,
    systems: Vec<(u64, String)>,
    components: Vec<u64>,
    copies: Vec<u64>,
    sources: Vec<(u64, String)>,
    watches: Vec<(u64, Vec<String>)>,
    boards_started: usize,
}

impl LateIpc {
    fn new(stored: DesignCanvas) -> Self {
        Self {
            stored,
            holds_saves: false,
            saves: Vec::new(),
            kept: Vec::new(),
            systems: Vec::new(),
            components: Vec::new(),
            copies: Vec::new(),
            sources: Vec::new(),
            watches: Vec::new(),
            boards_started: 0,
        }
    }
}

fn toast_titles(shell: &DesignCanvasShell) -> Vec<String> {
    let stack = shell.toasts.stack();
    stack.ids().into_iter().filter_map(|id| stack.spec(id)).map(|spec| spec.title.clone()).collect()
}

impl DesignCanvasIpc for LateIpc {
    fn get(&mut self, _req_id: u64, _chat_id: &str) -> IpcDispatch<Result<DesignCanvas, String>> {
        IpcDispatch::Ready(Ok(self.stored.clone()))
    }
    fn save(
        &mut self,
        req_id: u64,
        _chat_id: &str,
        doc: &DesignCanvas,
        base_revision: u64,
        _options: &DesignCanvasSaveOptions,
    ) -> IpcDispatch<DesignCanvasSaveReply> {
        if self.holds_saves {
            self.saves.push((req_id, base_revision + 1));
            return IpcDispatch::Pending;
        }
        self.stored = doc.clone();
        self.stored.revision = base_revision + 1;
        IpcDispatch::Ready(DesignCanvasSaveReply::Ok { revision: base_revision + 1, chat_pages: None, named_for: None })
    }
    fn get_kept_view_dispatch(&mut self, req_id: u64, _chat_id: &str) -> IpcDispatch<Option<KeptDesignView>> {
        self.kept.push(req_id);
        IpcDispatch::Pending
    }
    fn design_system_dispatch(
        &mut self,
        req_id: u64,
        _chat_id: &str,
        app_root: &str,
    ) -> IpcDispatch<Option<DesignSystemPayload>> {
        self.systems.push((req_id, app_root.to_owned()));
        IpcDispatch::Pending
    }
    fn place_components_dispatch(
        &mut self,
        req_id: u64,
        _chat_id: &str,
        _app_root: &str,
        _component_file: &str,
        _export_name: Option<&str>,
    ) -> IpcDispatch<PlaceComponentsReply> {
        self.components.push(req_id);
        IpcDispatch::Pending
    }
    fn copy_image_dispatch(
        &mut self,
        req_id: u64,
        _x: f64,
        _y: f64,
        _w: f64,
        _h: f64,
        _capturing_chrome: bool,
    ) -> IpcDispatch<CopyImageReply> {
        self.copies.push(req_id);
        IpcDispatch::Pending
    }
    fn read_source_dispatch(&mut self, req_id: u64, _chat_id: &str, frame_id: &str) -> IpcDispatch<FrameSourceReply> {
        self.sources.push((req_id, frame_id.to_owned()));
        IpcDispatch::Pending
    }
    fn styles_watch_dispatch(
        &mut self,
        _chat_id: &str,
        seq: u64,
        app_roots: &[String],
    ) -> IpcDispatch<StylesWatchAnswer> {
        self.watches.push((seq, app_roots.to_vec()));
        IpcDispatch::Pending
    }
    fn start_board(&mut self, _chat_id: &str, _app_root: &str) {
        self.boards_started += 1;
    }
}

fn canvas(frames: &[(&str, DesignFrameKind)]) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    let page = doc.pages[0].id.clone();
    for (index, (id, kind)) in frames.iter().enumerate() {
        let mut frame = DesignFrame::new(*id, *kind, *id, &page);
        (frame.x, frame.y, frame.w, frame.h) = (index as f64 * 400.0, 0.0, 320.0, 240.0);
        match kind {
            DesignFrameKind::File => frame.path = Some(format!("{id}.html")),
            DesignFrameKind::Styles => frame.app_root = Some(".".to_owned()),
            _ => {}
        }
        doc.frames.push(frame);
    }
    doc
}

fn open(doc: DesignCanvas) -> (DesignCanvasShell, Rc<RefCell<LateIpc>>) {
    let ipc = Rc::new(RefCell::new(LateIpc::new(doc)));
    let shared: Rc<RefCell<dyn DesignCanvasIpc>> = ipc.clone();
    let mut shell = DesignCanvasShell::new("ws-late", "chat-late", true, shared, BTreeMap::new());
    shell.view_size = (1280.0, 800.0);
    shell.sync_effects();
    (shell, ipc)
}

fn open_at(doc: DesignCanvas) -> (DesignCanvasShell, Rc<RefCell<LateIpc>>) {
    let (mut shell, ipc) = open(doc);
    let asked = ipc.borrow().kept[0];
    shell.deliver_kept_view_reply(asked, None);
    (shell, ipc)
}

#[test]
fn the_view_opens_where_main_kept_it_once_main_answers() {
    let doc = canvas(&[("card", DesignFrameKind::File)]);
    let page = doc.pages[0].id.clone();
    let (mut shell, ipc) = open(doc);
    assert!(!shell.view.loaded());
    let asked = ipc.borrow().kept.clone();
    assert_eq!(asked.len(), 1);
    let kept = DesignViewport { x: 12.0, y: -30.0, zoom: 0.5 };
    let reply = KeptDesignView {
        page_id: page.clone(),
        viewport: kept,
        focus_id: 0,
        viewports: BTreeMap::from([(page, kept)]),
    };
    shell.deliver_kept_view_reply(asked[0] + 900, Some(reply.clone()));
    assert!(!shell.view.loaded(), "another request's reply is not this one's");
    shell.deliver_kept_view_reply(asked[0], Some(reply));
    assert!(shell.view.loaded());
    assert_eq!(shell.viewport, kept);
}

#[test]
fn copying_the_canvas_says_what_happened_only_after_the_reply() {
    let (mut shell, ipc) = open_at(canvas(&[("card", DesignFrameKind::File)]));
    for (reply, said) in [
        (CopyImageReply::Error("unavailable".to_owned()), "The canvas couldn't be copied."),
        (CopyImageReply::Ok { width: 10, height: 10 }, "Copied as an image."),
    ] {
        let before = toast_titles(&shell).len();
        shell.copy_image();
        assert_eq!(toast_titles(&shell).len(), before);
        assert!(shell.capturing_chrome);
        let asked = *ipc.borrow().copies.last().expect("asked");
        shell.deliver_copy_image_reply(asked, reply);
        assert!(toast_titles(&shell).iter().any(|title| title == said));
        assert!(!shell.capturing_chrome);
    }
}

#[test]
fn the_code_tab_loads_a_component_cards_file() {
    let (mut shell, ipc) = open_at(canvas(&[("card", DesignFrameKind::Component)]));
    shell.panel.open = true;
    shell.panel.tab = DesignPanelTab::Code;
    shell.selection = BTreeSet::from(["card".to_owned()]).into_iter().collect();
    shell.sync_effects();
    let asked = ipc.borrow().sources.clone();
    assert_eq!(asked.len(), 1, "the card's file is read");
    let text = "export function Primary() {}".to_owned();
    shell.deliver_frame_source_reply(asked[0].0, FrameSourceReply::Ok { text: text.clone(), truncated: false });
    assert!(matches!(&shell.side_panel.code_source, FrameSourceState::Loaded { text: shown, .. } if *shown == text));
}

#[test]
fn the_code_tab_loads_and_drops_the_source_of_a_page_no_longer_selected() {
    let (mut shell, ipc) = open_at(canvas(&[("one", DesignFrameKind::File), ("two", DesignFrameKind::File)]));
    shell.panel.open = true;
    shell.panel.tab = DesignPanelTab::Code;
    shell.selection = BTreeSet::from(["one".to_owned()]).into_iter().collect();
    shell.sync_effects();
    shell.sync_effects();
    assert_eq!(ipc.borrow().sources.len(), 1, "one read for one page");
    assert!(matches!(shell.side_panel.code_source, FrameSourceState::Loading));
    shell.selection = BTreeSet::from(["two".to_owned()]).into_iter().collect();
    shell.sync_effects();
    let asked = ipc.borrow().sources.clone();
    assert_eq!(asked[1].1, "two");
    let text = |text: &str| FrameSourceReply::Ok { text: text.to_owned(), truncated: false };
    shell.deliver_frame_source_reply(asked[0].0, text("<p>one</p>"));
    assert!(matches!(shell.side_panel.code_source, FrameSourceState::Loading));
    shell.deliver_frame_source_reply(asked[1].0, text("<p>two</p>"));
    assert!(matches!(&shell.side_panel.code_source, FrameSourceState::Loaded { text, .. } if text == "<p>two</p>"));
}

#[test]
fn a_styles_frame_learns_its_design_md_cannot_be_watched() {
    let (mut shell, ipc) = open_at(canvas(&[("styles", DesignFrameKind::Styles)]));
    for _ in 0..4 {
        shell.tick(1_000);
        shell.sync_effects();
    }
    let (seq, roots) = ipc.borrow().watches.last().cloned().expect("a watch");
    assert_eq!(roots, vec![".".to_owned()]);
    assert!(shell.styles_watch_failed.is_empty());
    shell.deliver_styles_watch_reply(seq, StylesWatchAnswer::Ok { failed: vec![".".to_owned()] });
    assert!(shell.styles_watch_failed.contains("."));
    assert!(shell.styles_nodes["styles"].watch_failed);
}

#[test]
fn focusing_component_cards_starts_the_board_only_once_they_are_placed() {
    let (mut shell, ipc) = open_at(canvas(&[("card-1", DesignFrameKind::File)]));
    let page_id = shell.page_id();
    shell.activate_component_cards(".", "src/Button.canvas.tsx", None);
    assert_eq!((ipc.borrow().components.len(), ipc.borrow().boards_started), (1, 0));
    let asked = ipc.borrow().components[0];
    shell.deliver_place_components_reply(
        asked,
        PlaceComponentsReply::Ok { page_id, placed: Vec::new(), already: vec!["card-1".to_owned()] },
    );
    assert_eq!(ipc.borrow().boards_started, 1);
    assert!(shell.selection.contains("card-1"));
}

#[test]
fn a_design_system_read_is_asked_once_until_it_answers_or_changes() {
    let (mut shell, ipc) = open_at(canvas(&[("styles", DesignFrameKind::Styles)]));
    shell.sync_effects();
    shell.sync_effects();
    let first = ipc.borrow().systems.clone();
    assert_eq!(first.iter().filter(|(_, root)| root == ".").count(), 1);
    shell.on_design_system_changed("ws-late", ".");
    assert_eq!(ipc.borrow().systems.len(), first.len() + 1, "a changed file is read again");
}

/// A save that does not end is said to be late, once, and the next one starts over.
#[test]
fn a_save_that_does_not_end_is_told() {
    let (mut shell, ipc) = open(canvas(&[]));
    ipc.borrow_mut().holds_saves = true;
    let late = |shell: &DesignCanvasShell| {
        shell.toasts.titles().iter().filter(|title| title.contains("still saving your latest changes")).count()
    };
    shell.add_note(None).expect("a note");
    shell.sync.flush_all_pending_saves();
    assert_eq!(ipc.borrow().saves.len(), 1, "the save is on its way");
    shell.tick(LATE_SAVE_MS - 1);
    assert_eq!(late(&shell), 0);
    assert_eq!(shell.late_save_due_ms(), Some(shell.sync.now_ms + 1), "the window wakes for it");
    shell.tick(1);
    assert_eq!(late(&shell), 1);
    assert_eq!(shell.late_save_due_ms(), None, "it is said once");

    let (req_id, revision) = ipc.borrow().saves[0];
    let saved = DesignCanvasSaveReply::Ok { revision, chat_pages: None, named_for: None };
    shell.deliver_save_reply(req_id, saved);
    shell.tick(1);
    assert_eq!(late(&shell), 0, "what it said is over");
    assert!(!shell.sync.design_dirty());
    assert_eq!(shell.late_save_due_ms(), None);
}
