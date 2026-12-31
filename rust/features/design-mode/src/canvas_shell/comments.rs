//! Comments on the canvas (`renderer/design/design-comments.tsx`): the comment tool, picking an
//! element on a live page through its bridge, pins that follow their frame or element, the comment
//! box with its pen, and finding commented elements again after a page loads or updates.

use aiden_ui::ShapeExt as _;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use crate::nodes::shared::with_shadows;
use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::bridge_messages::{BridgeLocateItem, DesignBridgeCommand, DesignBridgeMessage};
use aiden_design_core::comments::{
    AddCommentInput, DesignCommentAnchorInput, DesignCommentPlace, DesignLocateResult, DesignLocated,
    DesignPageElement, EditCommentPatch, add_comment, apply_anchor_report, comment_label, delete_comment, edit_comment,
    element_label, locate_anchor, reopen_comment, resolve_comment, set_comment_queued,
};
use aiden_design_core::inspect_values::{DesignInspectSource, DesignInspectSourceBase};
use aiden_design_core::schema::{
    DesignAnchorState, DesignCanvas, DesignComment, DesignCommentAnchor, DesignCommentMark, DesignCommentState,
    DesignFrame, DesignFrameKind, DesignViewport,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, checkbox, segmented_whole};
use aiden_ui::components::overlay::popover;
use aiden_ui::pal::Tone;
use aiden_ui::toast::ToastKind;
use aiden_ui::{FocusExt, Motion, Pal, Type};
use rune::{
    Drag, El, Key, KeyEvent, LineCap, Phase, Shape, TextEdit, Tx, WheelEvent, canvas_with, col, el, row, text,
    text_input,
};

use crate::canvas_core::canvas_keymap::CanvasTool;
use crate::canvas_core::comment_geometry::{
    CanvasStroke, FrameScroll, comment_numbers, element_place, marks_from_canvas, marks_on_canvas, pin_place,
};
use crate::canvas_shell::design_canvas_state::{CommentDialogState, DesignCanvasShell};
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::canvas_shell::ipc::IpcDispatch;
use crate::frame_helpers::frame_probe::{FrameCommand, FrameEvent, FrameProbeKind, FrameReply};
use crate::inspect::chips::ResolvedSource;
use crate::nodes::shared::SharedProbes;

/// How long a page has to answer a pick, its source included.
const PICK_TIMEOUT_MS: u64 = 1500;
/// How long a page has to say where its comments' elements are.
const LOCATE_TIMEOUT_MS: u64 = 2000;
/// After a hot update, how long the page settles before it is asked, and the one retry's wait for
/// what came back lost.
const HMR_SETTLE_MS: u64 = 250;
const HMR_RETRY_MS: u64 = 500;
/// The picture taken of a commented spot, in points.
const CROP_SIZE: (f64, f64) = (520.0, 360.0);
/// Room a comment box needs beside its pin, in points.
const BOX_SPACE: (f64, f64) = (340.0, 200.0);
const BOX_W: f32 = 288.0;
const PIN_PX: f32 = 28.0;

/// Key of the comment box's text field.
pub const COMMENT_INPUT_KEY: &str = "comment-dialog-input";
/// Key of the surface that takes the pointer while the comment pen is on.
pub const COMMENT_DRAW_KEY: &str = "comment-draw-surface";
const ALL_COMMENTS_KEY: &str = "tool-all-comments";

/// What a page answered.
enum PageAnswer {
    Picked { seq: u64, reply: Option<FrameReply> },
    Located { frame_id: String, version: u64, keep_lost: bool, reply: Option<FrameReply> },
}

/// A click on a live page waiting to hear which element it was on.
struct PendingPick {
    seq: u64,
    frame_id: String,
    title: String,
    x: f64,
    y: f64,
    due_ms: u64,
}

/// A picked app element waiting for main to say where its source is.
struct PendingSource {
    req_id: u64,
    due_ms: u64,
    draft: (String, DesignCommentPlace, String),
}

/// What comments keep on screen besides the open box.
pub struct CommentsState {
    pick_seq: u64,
    pick: Option<PendingPick>,
    source: Option<PendingSource>,
    answers: Rc<RefCell<Vec<PageAnswer>>>,
    /// Page events heard since the canvas last looked.
    events: Rc<RefCell<Vec<(String, FrameEvent)>>>,
    /// Pages to ask again: when, which, and whether what comes back lost gets another look.
    asks: Vec<(u64, String, bool)>,
    hovered: Option<String>,
    highlighted: Option<(String, String, String)>,
    was_active: bool,
    /// The file version each comment was sent at; a newer version that still finds its element
    /// resolves it.
    sent_versions: HashMap<String, u64>,
    /// The box opened without an event to focus its field from.
    focus_box: bool,
    /// The stroke under the pointer, in canvas units.
    stroke: Option<CanvasStroke>,
    /// Pictures on their way: request id to comment id.
    crop_requests: BTreeMap<u64, String>,
    /// The picture taken of each waiting comment's spot.
    pub crops: BTreeMap<String, String>,
}

impl CommentsState {
    /// A state that hears every page of `probes`.
    pub(crate) fn listening(probes: &SharedProbes) -> Self {
        let events: Rc<RefCell<Vec<(String, FrameEvent)>>> = Rc::default();
        let heard = Rc::clone(&events);
        probes.borrow_mut().on_any_frame_event(move |frame_id, event| {
            if matches!(event, FrameEvent::Ready { .. } | FrameEvent::Hmr) {
                heard.borrow_mut().push((frame_id.to_owned(), event.clone()));
            }
        });
        Self {
            pick_seq: 0,
            pick: None,
            source: None,
            answers: Rc::default(),
            events,
            asks: Vec::new(),
            hovered: None,
            highlighted: None,
            was_active: false,
            sent_versions: HashMap::new(),
            focus_box: false,
            stroke: None,
            crop_requests: BTreeMap::new(),
            crops: BTreeMap::new(),
        }
    }
}

/// The frames whose pages report elements.
fn has_page(frame: &DesignFrame) -> bool {
    matches!(frame.kind, DesignFrameKind::File | DesignFrameKind::App | DesignFrameKind::Component)
}

/// A stand-in comment for placing a pin that isn't saved yet.
fn pin_comment(dialog: &CommentDialogState) -> DesignComment {
    DesignComment {
        id: dialog.draft_id.clone(),
        page_id: dialog.page_id.clone(),
        frame_id: dialog.frame_id.clone(),
        x: dialog.x,
        y: dialog.y,
        anchor: dialog.anchor.clone().map(|a| DesignCommentAnchor {
            comment_id: dialog.draft_id.clone(),
            selector: a.selector,
            text: a.text,
            tag: a.tag,
            source_path: a.source_path,
            rect: a.rect,
            point: a.point,
            html: a.html,
        }),
        marks: None,
        note: String::new(),
        state: DesignCommentState::Open,
        anchor_state: DesignAnchorState::Anchored,
        created_at: String::new(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: None,
    }
}

impl DesignCanvasShell {
    /// Turns the comment tool on or off.
    pub fn set_commenting(&mut self, on: bool) {
        self.commenting = on;
        if on {
            self.toolbar.tool = CanvasTool::Select;
            self.draw_tool = None;
            self.entered = None;
            self.selection.clear();
            self.inspect.set_inspect_active(false);
        }
        self.sync_effects();
    }

    /// Opens the box for a new comment at `place`.
    pub(crate) fn start_comment_draft(
        &mut self,
        place: DesignCommentPlace,
        label: String,
        from_inspector: bool,
        tx: Option<&mut Tx>,
    ) {
        self.comments.pick_seq += 1;
        self.comments.pick = None;
        self.comments.source = None;
        self.comments.stroke = None;
        let draft_id = self.new_id();
        let page_id = self.page_id();
        let (frame_id, x, y, anchor) = match place {
            DesignCommentPlace::OnFrame { frame_id, x, y, anchor } => (Some(frame_id), x, y, anchor),
            DesignCommentPlace::OnCanvas { x, y } => (None, x, y, None),
        };
        self.comment_dialog = Some(CommentDialogState {
            editing_id: None,
            draft_id,
            page_id,
            frame_id,
            target_label: label,
            x,
            y,
            anchor,
            note: TextEdit::default(),
            send_to_aiden: true,
            drawing_marks: false,
            marks: Vec::new(),
            current_stroke: Vec::new(),
            reply_text: None,
            from_inspector,
        });
        match tx {
            Some(tx) => tx.focus(COMMENT_INPUT_KEY, true),
            None => self.comments.focus_box = true,
        }
    }

    /// Opens the box for a new comment at canvas coordinates `(x, y)`, or there on `frame_id`.
    pub fn open_new_comment(&mut self, frame_id: Option<&str>, x: f64, y: f64, tx: Option<&mut Tx>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let (place, label) = match frame_id.and_then(|id| doc.frames.iter().find(|f| f.id == id)) {
            Some(frame) => (
                DesignCommentPlace::OnFrame {
                    frame_id: frame.id.clone(),
                    x: x - frame.x,
                    y: y - frame.y,
                    anchor: None,
                },
                frame.title.clone(),
            ),
            None => (DesignCommentPlace::OnCanvas { x, y }, "Canvas".to_owned()),
        };
        self.start_comment_draft(place, label, false, tx);
    }

    /// The Comment button on an item's bar: a pin at the item's top right.
    pub fn comment_on(&mut self, frame_id: &str, tx: Option<&mut Tx>) {
        let frame = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == frame_id));
        if let Some(frame) = frame {
            self.start_comment_draft(corner_place(&frame), frame.title, false, tx);
        }
    }

    /// Opens the box for a new comment on `element` of `frame_id`'s page.
    pub fn comment_on_element(&mut self, frame_id: &str, element: &DesignPageElement, tx: Option<&mut Tx>) {
        let frame = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == frame_id));
        if let Some(frame) = frame {
            let place = element_place(&frame, element, self.page_scroll(frame_id));
            let label = format!("{} › {}", frame.title, element_label(&element.tag, &element.text));
            self.start_comment_draft(place, label, false, tx);
        }
    }

    fn page_scroll(&self, frame_id: &str) -> FrameScroll {
        self.stores.probes.borrow().frame_scroll(frame_id)
    }

    /// Queues `note` on an element of a page for the next message; false when the canvas is full.
    pub fn queue_comment_on_element(&mut self, frame_id: &str, element: &DesignPageElement, note: &str) -> bool {
        let frame = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == frame_id));
        frame.is_some_and(|frame| {
            let place = element_place(&frame, element, self.page_scroll(frame_id));
            self.queue_comment(place, note.to_owned())
        })
    }

    /// Queues `note` on a whole frame for the next message; false when the canvas is full.
    pub fn queue_comment_on_frame(&mut self, frame_id: &str, note: String) -> bool {
        let frame = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == frame_id));
        frame.is_some_and(|frame| self.queue_comment(corner_place(&frame), note))
    }

    fn queue_comment(&mut self, place: DesignCommentPlace, note: String) -> bool {
        let id = self.new_id();
        let added = self.add_comment(&id, place, note, true, None);
        if added {
            self.capture_comment_spot(&id);
        }
        added
    }

    fn add_comment(
        &mut self,
        id: &str,
        place: DesignCommentPlace,
        note: String,
        queued: bool,
        marks: Option<Vec<DesignCommentMark>>,
    ) -> bool {
        let added = Rc::new(Cell::new(false));
        let was_added = Rc::clone(&added);
        let input = AddCommentInput {
            id: id.to_owned(),
            place,
            note,
            created_at: self.now_iso(),
            page_id: self.page_id(),
            chat_id: self.chat_id.clone(),
            queued,
            marks,
        };
        self.sync.change(
            Rc::new(move |doc| match add_comment(doc, input.clone()) {
                Some(next) => {
                    was_added.set(true);
                    next
                }
                None => doc.clone(),
            }),
            true,
        );
        self.sync_effects();
        added.get()
    }

    /// Shows a comment's page, brings its pin into view and opens it.
    pub fn open_existing_comment(&mut self, comment_id: &str, tx: Option<&mut Tx>) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let Some(comment) = doc.comments.iter().find(|c| c.id == comment_id) else {
            return;
        };
        self.all_comments_open = false;
        if comment.page_id != self.page_id() {
            self.show_page(&comment.page_id);
        }
        let place = pin_place(&doc, comment, &self.page_scrolls(&doc));
        let zoom = self.zoom().max(0.5);
        self.viewport = DesignViewport {
            x: self.view_size.0 / 2.0 - (place.x + 160.0) * zoom,
            y: self.view_size.1 / 2.0 - place.y * zoom,
            zoom,
        };
        self.view.moved(self.viewport, Some(&doc), self.sync.now_ms);
        self.show_comment_box(&doc, comment, tx);
        self.sync_effects();
    }

    /// A pin was pressed: its box opens, or closes when it is the open one.
    pub fn toggle_comment(&mut self, comment_id: &str, tx: Option<&mut Tx>) {
        let was_open = self.comment_dialog.take().is_some_and(|d| d.editing_id.as_deref() == Some(comment_id));
        let doc = self.shown_doc();
        if !was_open
            && let Some(doc) = doc
            && let Some(comment) = doc.comments.iter().find(|c| c.id == comment_id)
        {
            self.show_comment_box(&doc, comment, tx);
        }
        self.sync_effects();
    }

    fn show_comment_box(&mut self, doc: &DesignCanvas, comment: &DesignComment, tx: Option<&mut Tx>) {
        self.comments.stroke = None;
        self.comment_dialog = Some(CommentDialogState {
            editing_id: Some(comment.id.clone()),
            draft_id: comment.id.clone(),
            page_id: comment.page_id.clone(),
            frame_id: comment.frame_id.clone(),
            target_label: comment_label(doc, comment),
            x: comment.x,
            y: comment.y,
            anchor: comment.anchor.as_ref().map(|a| DesignCommentAnchorInput {
                selector: a.selector.clone(),
                text: a.text.clone(),
                tag: a.tag.clone(),
                source_path: a.source_path.clone(),
                rect: a.rect,
                point: a.point,
                html: a.html.clone(),
            }),
            note: TextEdit::new(&comment.note),
            send_to_aiden: comment.queued == Some(true),
            drawing_marks: false,
            marks: comment.marks.clone().unwrap_or_default(),
            current_stroke: Vec::new(),
            reply_text: comment.reply.as_ref().map(|r| r.text.clone()),
            from_inspector: false,
        });
        match tx {
            Some(tx) => tx.focus(COMMENT_INPUT_KEY, true),
            None => self.comments.focus_box = true,
        }
    }

    /// Saves the open box: a new comment, or the words and marks of the one it is open on.
    pub fn save_comment_dialog(&mut self) {
        let Some(dialog) = self.comment_dialog.as_mut() else {
            return;
        };
        let note = dialog.note.text.trim().to_owned();
        if note.is_empty() {
            return;
        }
        dialog.drawing_marks = false;
        let dialog = dialog.clone();
        let marks = (!dialog.marks.is_empty()).then_some(dialog.marks);
        let queued = dialog.send_to_aiden;
        if let Some(id) = dialog.editing_id {
            let (edited, chat_id) = (id.clone(), self.chat_id.clone());
            self.sync.change(
                Rc::new(move |doc| {
                    let patch = EditCommentPatch { note: Some(note.clone()), marks: Some(marks.clone()) };
                    set_comment_queued(&edit_comment(doc, &edited, patch), &edited, queued, Some(&chat_id))
                }),
                true,
            );
            self.comment_dialog = None;
            self.sync_effects();
            if queued {
                self.capture_comment_spot(&id);
            }
            return;
        }
        let place = match dialog.frame_id {
            Some(frame_id) => DesignCommentPlace::OnFrame { frame_id, x: dialog.x, y: dialog.y, anchor: dialog.anchor },
            None => DesignCommentPlace::OnCanvas { x: dialog.x, y: dialog.y },
        };
        if !self.add_comment(&dialog.draft_id, place, note, queued, marks) {
            self.push_toast(
                ToastKind::Error,
                "This canvas has too many comments. Delete some to add another.",
                None,
                None,
            );
            return;
        }
        self.comment_dialog = None;
        if dialog.from_inspector {
            self.ipc().borrow_mut().report_point_used("comment");
        }
        self.sync_effects();
        self.capture_comment_spot(&dialog.draft_id);
    }

    fn change_open_comment(&mut self, close: bool, change: impl Fn(&DesignCanvas, &str) -> DesignCanvas + 'static) {
        let Some(id) = self.comment_dialog.as_ref().and_then(|d| d.editing_id.clone()) else {
            return;
        };
        self.sync.change(Rc::new(move |doc| change(doc, &id)), true);
        if close {
            self.comment_dialog = None;
        }
        self.sync_effects();
    }

    /// Deletes the comment the box is open on.
    pub fn delete_open_comment(&mut self) {
        if let Some(id) = self.comment_dialog.as_ref().and_then(|d| d.editing_id.clone()) {
            self.comments.crops.remove(&id);
        }
        self.change_open_comment(true, delete_comment);
    }

    /// Resolves the sent comment the box is open on.
    pub fn resolve_open_comment(&mut self) {
        let at = self.now_iso();
        self.change_open_comment(true, move |doc, id| resolve_comment(doc, id, &at));
    }

    /// Opens a resolved comment again; its box stays open, and its words can be changed.
    pub fn reopen_open_comment(&mut self) {
        self.change_open_comment(false, reopen_comment);
    }

    /// Closes the box without saving.
    pub fn close_comment_box(&mut self, tx: Option<&mut Tx>) {
        self.comment_dialog = None;
        self.sync_effects();
        self.focus_canvas(tx, false);
    }

    /// Escape: the pen, then the box, then the tool. False when there was nothing to leave.
    pub(crate) fn escape_comments(&mut self, tx: Option<&mut Tx>) -> bool {
        if let Some(dialog) = self.comment_dialog.as_mut() {
            if dialog.drawing_marks {
                dialog.drawing_marks = false;
                self.comments.stroke = None;
                return true;
            }
            self.close_comment_box(tx);
            return true;
        }
        if self.commenting {
            self.set_commenting(false);
            return true;
        }
        false
    }

    /// A click outside the box closes it, unless it holds words not saved yet. Returns whether
    /// there was a box.
    fn comment_outside_click(&mut self) -> bool {
        let Some(dialog) = self.comment_dialog.as_ref() else {
            return false;
        };
        if dialog.editing_id.is_some() || dialog.note.text.trim().is_empty() {
            self.comment_dialog = None;
            self.sync_effects();
        }
        true
    }

    /// A click on the empty canvas. Returns whether the canvas's own click is off.
    pub(crate) fn comment_pane_click(&mut self, at: Option<(f64, f64)>, tx: Option<&mut Tx>) -> bool {
        if self.comment_outside_click() || !self.commenting {
            return self.commenting;
        }
        if let Some((px, py)) = at {
            let zoom = self.zoom();
            let place =
                DesignCommentPlace::OnCanvas { x: (px - self.viewport.x) / zoom, y: (py - self.viewport.y) / zoom };
            self.start_comment_draft(place, "Canvas".to_owned(), false, tx);
        }
        true
    }

    /// A click on a frame with the comment tool: on the element there when its page is live.
    pub(crate) fn comment_frame_click(&mut self, frame_id: &str, px: f64, py: f64, wide: bool, tx: Option<&mut Tx>) {
        if self.comment_outside_click() {
            return;
        }
        let Some(frame) = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == frame_id)) else {
            return;
        };
        let zoom = self.zoom();
        let x = (px - self.viewport.x) / zoom - frame.x;
        let y = (py - self.viewport.y) / zoom - frame.y;
        let probe = (has_page(&frame) && self.live.contains(frame_id))
            .then(|| self.stores.probes.borrow().frame_probe(frame_id).cloned())
            .flatten();
        let point = probe.as_ref().and_then(|probe| (probe.page_point)(px, py));
        let (Some(probe), Some([page_x, page_y])) = (probe, point) else {
            let place = DesignCommentPlace::OnFrame { frame_id: frame.id, x, y, anchor: None };
            self.start_comment_draft(place, frame.title, false, tx);
            return;
        };
        self.comments.pick_seq += 1;
        let seq = self.comments.pick_seq;
        self.comments.pick = Some(PendingPick {
            seq,
            frame_id: frame.id,
            title: frame.title,
            x,
            y,
            due_ms: self.sync.now_ms.saturating_add(PICK_TIMEOUT_MS),
        });
        let request_id = self.new_id();
        let command = match probe.kind {
            FrameProbeKind::File => {
                FrameCommand::Design(DesignBridgeCommand::PickAt { request_id, x: page_x, y: page_y, wide: Some(wide) })
            }
            FrameProbeKind::App => {
                FrameCommand::App(AppBridgeCommand::PickAt { request_id, x: page_x, y: page_y, wide: Some(wide) })
            }
        };
        let answers = Rc::clone(&self.comments.answers);
        self.stores.probes.borrow_mut().request_from_frame_with_callback(
            frame_id,
            command,
            PICK_TIMEOUT_MS,
            Some(Box::new(move |reply| answers.borrow_mut().push(PageAnswer::Picked { seq, reply }))),
        );
    }

    fn finish_pick(&mut self, seq: u64, reply: Option<FrameReply>) {
        let Some(pick) = self.comments.pick.take_if(|pick| pick.seq == seq) else {
            return;
        };
        if self.comments.pick_seq != seq {
            return;
        }
        let (element, point, source) = match reply {
            Some(FrameReply::Design(DesignBridgeMessage::Picked { element, point, .. })) => (element, point, None),
            Some(FrameReply::App(AppBridgeMessage::Picked { element, point, source, .. })) => (element, point, source),
            _ => (None, [0.0; 2], None),
        };
        let Some(element) = element else {
            let place = DesignCommentPlace::OnFrame { frame_id: pick.frame_id, x: pick.x, y: pick.y, anchor: None };
            self.start_comment_draft(place, pick.title, false, None);
            return;
        };
        let label = format!("{} › {}", pick.title, element_label(&element.tag, &element.text));
        let anchor = DesignCommentAnchorInput {
            selector: element.selector,
            text: element.text,
            tag: element.tag,
            source_path: element.source_path.filter(|path| !path.is_empty()),
            rect: Some(element.rect),
            point: Some(point),
            html: element.html.filter(|html| !html.is_empty()),
        };
        let place =
            DesignCommentPlace::OnFrame { frame_id: pick.frame_id.clone(), x: pick.x, y: pick.y, anchor: Some(anchor) };
        match source {
            Some(DesignInspectSource { path: Some(path), line, base, .. }) => {
                let req_id = self.alloc_ipc_req_id();
                let chat_id = self.chat_id.clone();
                let base = base.map(|DesignInspectSourceBase::Workspace| "workspace");
                let sent = self.ipc().borrow_mut().element_source_dispatch(
                    req_id,
                    &chat_id,
                    &pick.frame_id,
                    &path,
                    line,
                    base,
                );
                self.comments.source =
                    Some(PendingSource { req_id, due_ms: pick.due_ms, draft: (pick.frame_id, place, label) });
                if let IpcDispatch::Ready(resolved) = sent {
                    self.finish_pick_source(req_id, resolved);
                }
            }
            _ => self.start_comment_draft(place, label, false, None),
        }
    }

    /// Main said where a picked app element's source is. False when another caller asked.
    pub(crate) fn finish_pick_source(&mut self, req_id: u64, resolved: Option<ResolvedSource>) -> bool {
        let Some(pending) = self.comments.source.take_if(|pending| pending.req_id == req_id) else {
            return false;
        };
        let (_, mut place, label) = pending.draft;
        if let (Some(source), DesignCommentPlace::OnFrame { anchor: Some(anchor), .. }) = (resolved, &mut place) {
            anchor.source_path = Some(source.text());
        }
        self.start_comment_draft(place, label, false, None);
        true
    }

    /// Outlines the element under the pointer inside its page.
    pub(crate) fn comment_hover(&mut self, frame_id: &str, px: f64, py: f64, wide: bool) {
        if self.comment_dialog.as_ref().is_some_and(|dialog| dialog.editing_id.is_none()) {
            return;
        }
        let probe =
            self.live.contains(frame_id).then(|| self.stores.probes.borrow().frame_probe(frame_id).cloned()).flatten();
        let Some(probe) = probe else {
            self.clear_comment_hover();
            return;
        };
        if self.comments.hovered.as_deref().is_some_and(|hovered| hovered != frame_id) {
            self.clear_comment_hover();
        }
        self.comments.hovered = Some(frame_id.to_owned());
        let command = match ((probe.page_point)(px, py), probe.kind) {
            (Some([x, y]), FrameProbeKind::File) => {
                FrameCommand::Design(DesignBridgeCommand::HoverAt { x, y, wide: Some(wide) })
            }
            (Some([x, y]), FrameProbeKind::App) => {
                FrameCommand::App(AppBridgeCommand::HoverAt { x, y, wide: Some(wide) })
            }
            (None, kind) => hover_clear(kind),
        };
        (probe.post)(command);
    }

    pub(crate) fn clear_comment_hover(&mut self) {
        if let Some(frame_id) = self.comments.hovered.take() {
            let probe = self.stores.probes.borrow().frame_probe(&frame_id).cloned();
            if let Some(probe) = probe {
                (probe.post)(hover_clear(probe.kind));
            }
        }
    }

    /// Asks a page where its comments' elements are now. With `keep_lost`, one that comes back
    /// lost isn't marked yet: the page is asked again.
    fn locate_comments(&mut self, frame_id: &str, keep_lost: bool) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id).filter(|f| has_page(f)) else {
            return;
        };
        let items: Vec<BridgeLocateItem> = doc
            .comments
            .iter()
            .filter(|comment| comment.frame_id.as_deref() == Some(frame_id))
            .filter_map(|comment| {
                comment.anchor.as_ref().map(|anchor| BridgeLocateItem {
                    comment_id: comment.id.clone(),
                    selector: anchor.selector.clone(),
                    text: anchor.text.clone(),
                    tag: anchor.tag.clone(),
                })
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let version = self.path_version(frame.path.as_deref());
        let request_id = self.new_id();
        let command = if frame.kind == DesignFrameKind::File {
            FrameCommand::Design(DesignBridgeCommand::Locate { request_id, items })
        } else {
            FrameCommand::App(AppBridgeCommand::Locate { request_id, items })
        };
        let answers = Rc::clone(&self.comments.answers);
        let id = frame_id.to_owned();
        self.stores.probes.borrow_mut().request_from_frame_with_callback(
            frame_id,
            command,
            LOCATE_TIMEOUT_MS,
            Some(Box::new(move |reply| {
                answers.borrow_mut().push(PageAnswer::Located { frame_id: id, version, keep_lost, reply });
            })),
        );
    }

    fn path_version(&self, path: Option<&str>) -> u64 {
        path.and_then(|path| self.file_versions.get(path)).copied().unwrap_or(0)
    }

    fn apply_located(&mut self, frame_id: String, version: u64, keep_lost: bool, reply: Option<FrameReply>) {
        let found = |id: &str| -> Option<DesignLocateResult> {
            match &reply {
                Some(FrameReply::Design(DesignBridgeMessage::Anchors { results, .. })) => results.get(id).cloned(),
                Some(FrameReply::App(AppBridgeMessage::Anchors { results, .. })) => results.get(id).cloned(),
                _ => None,
            }
        };
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let file = doc.frames.iter().any(|f| f.id == frame_id && f.kind == DesignFrameKind::File);
        let (mut plain, mut resolving) = (HashMap::new(), HashMap::new());
        let mut lost = false;
        for comment in doc.comments.iter().filter(|c| c.frame_id.as_deref() == Some(frame_id.as_str())) {
            let (Some(anchor), Some(result)) = (comment.anchor.as_ref(), found(&comment.id)) else {
                continue;
            };
            let located = locate_anchor(anchor, &result);
            if matches!(located, DesignLocated::Lost) {
                lost = true;
                if keep_lost {
                    continue;
                }
            }
            // App comments never resolve by themselves: an app run has no file version.
            let changed_since = file
                && comment.state == DesignCommentState::Sent
                && self.comments.sent_versions.get(&comment.id).is_some_and(|sent| version > *sent);
            if changed_since { &mut resolving } else { &mut plain }.insert(comment.id.clone(), located);
        }
        if keep_lost && lost {
            self.comments.asks.push((self.sync.now_ms.saturating_add(HMR_RETRY_MS), frame_id.clone(), false));
        }
        if plain.is_empty() && resolving.is_empty() {
            return;
        }
        let at = self.now_iso();
        self.sync.change(
            Rc::new(move |doc| {
                let placed = apply_anchor_report(doc, &frame_id, &plain, false, None);
                apply_anchor_report(&placed, &frame_id, &resolving, true, Some(&at))
            }),
            false,
        );
    }

    /// Notes which version of its page each comment goes to Aiden with.
    pub(crate) fn note_comments_sent(&mut self, ids: &[String]) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        for comment in doc.comments.iter().filter(|c| ids.contains(&c.id)) {
            let frame = comment.frame_id.as_deref().and_then(|id| doc.frames.iter().find(|f| f.id == id));
            let version = self.path_version(frame.and_then(|f| f.path.as_deref()));
            self.comments.sent_versions.insert(comment.id.clone(), version);
        }
    }

    pub(crate) fn forget_comments_sent(&mut self, ids: &[String]) {
        for id in ids {
            self.comments.sent_versions.remove(id);
        }
    }

    /// Takes a comment out of the tray; it stays on the canvas.
    pub fn keep_comment_back(&mut self, comment_id: &str) {
        let id = comment_id.to_owned();
        self.sync.change(Rc::new(move |doc| set_comment_queued(doc, &id, false, None)), true);
        self.sync_effects();
    }

    /// Takes a picture of the spot a comment is about, to go with it to Aiden.
    fn capture_comment_spot(&mut self, comment_id: &str) {
        let (view_w, view_h) = self.view_size;
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let Some(comment) = doc.comments.iter().find(|c| c.id == comment_id) else {
            return;
        };
        if self.hidden || view_w < 1.0 || view_h < 1.0 || comment.queued != Some(true) {
            return;
        }
        let place = pin_place(&doc, comment, &self.page_scrolls(&doc));
        let zoom = self.zoom();
        let (w, h) = (CROP_SIZE.0.min(view_w), CROP_SIZE.1.min(view_h));
        let x = (place.x * zoom + self.viewport.x - w / 2.0).min(view_w - w).max(0.0);
        let y = (place.y * zoom + self.viewport.y - h / 2.0).min(view_h - h).max(0.0);
        let req_id = self.alloc_ipc_req_id();
        let sent = self.ipc().borrow_mut().capture_rect(req_id, x, y, w, h);
        match sent {
            IpcDispatch::Ready(Some(picture)) => {
                self.comments.crops.insert(comment_id.to_owned(), picture);
            }
            // A missing picture leaves the words to speak for the spot.
            IpcDispatch::Ready(None) => {}
            IpcDispatch::Pending => {
                self.comments.crop_requests.insert(req_id, comment_id.to_owned());
            }
        }
    }

    /// Takes a picture a comment asked for. False when another caller asked for it.
    pub(crate) fn finish_comment_crop(&mut self, req_id: u64, picture: Option<&str>) -> bool {
        let Some(id) = self.comments.crop_requests.remove(&req_id) else {
            return false;
        };
        if let Some(picture) = picture {
            self.comments.crops.insert(id, picture.to_owned());
        }
        true
    }

    pub(crate) fn page_scrolls(&self, doc: &DesignCanvas) -> HashMap<String, FrameScroll> {
        let probes = self.stores.probes.borrow();
        doc.frames.iter().map(|f| (f.id.clone(), probes.frame_scroll(&f.id))).collect()
    }

    /// What pages said since the canvas last looked, and what the pages show for the open box.
    pub(crate) fn sync_comments(&mut self, doc: &DesignCanvas) {
        if self.comments.was_active && !self.commenting {
            self.comments.pick_seq += 1;
            self.comments.pick = None;
            self.comments.source = None;
            self.clear_comment_hover();
            self.comment_dialog.take_if(|dialog| dialog.editing_id.is_none());
        }
        self.comments.was_active = self.commenting;

        let now = self.sync.now_ms;
        let events = std::mem::take(&mut *self.comments.events.borrow_mut());
        for (frame_id, event) in events {
            let kind = doc.frames.iter().find(|f| f.id == frame_id).map(|f| f.kind);
            match (event, kind) {
                (FrameEvent::Ready { .. }, _) => self.comments.asks.push((now, frame_id, false)),
                // React's Fast Refresh can commit after Vite's update, so the page settles first.
                (_, Some(DesignFrameKind::App | DesignFrameKind::Component)) => {
                    self.comments.asks.push((now.saturating_add(HMR_SETTLE_MS), frame_id, true));
                }
                _ => {}
            }
        }
        let (due, later): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.comments.asks).into_iter().partition(|(at, ..)| *at <= now);
        self.comments.asks = later;
        for (_, frame_id, keep_lost) in due {
            self.locate_comments(&frame_id, keep_lost);
        }
        let answers = std::mem::take(&mut *self.comments.answers.borrow_mut());
        for answer in answers {
            match answer {
                PageAnswer::Picked { seq, reply } => self.finish_pick(seq, reply),
                PageAnswer::Located { frame_id, version, keep_lost, reply } => {
                    self.apply_located(frame_id, version, keep_lost, reply);
                }
            }
        }
        if let Some(req_id) = self.comments.source.as_ref().filter(|s| now >= s.due_ms).map(|s| s.req_id) {
            self.finish_pick_source(req_id, None);
        }
        self.comment_dialog
            .take_if(|dialog| dialog.editing_id.as_ref().is_some_and(|id| !doc.comments.iter().any(|c| c.id == *id)));
        self.sync_comment_highlight();
    }

    /// The element the box is open on is outlined inside its page.
    fn sync_comment_highlight(&mut self) {
        let wanted = self.comment_dialog.as_ref().and_then(|dialog| {
            let frame_id = dialog.frame_id.clone().filter(|id| self.live.contains(id))?;
            let selector = dialog.anchor.as_ref().map(|anchor| anchor.selector.clone());
            if selector.is_none() && dialog.editing_id.is_some() {
                return None;
            }
            Some((frame_id, dialog.draft_id.clone(), selector.unwrap_or_default()))
        });
        if wanted == self.comments.highlighted {
            return;
        }
        let probe = |shell: &Self, id: &str| shell.stores.probes.borrow().frame_probe(id).cloned();
        if let Some((frame_id, ..)) = self.comments.highlighted.take()
            && let Some(probe) = probe(self, &frame_id)
        {
            (probe.post)(match probe.kind {
                FrameProbeKind::File => FrameCommand::Design(DesignBridgeCommand::HighlightClear { clear: true }),
                FrameProbeKind::App => FrameCommand::App(AppBridgeCommand::HighlightClear { clear: true }),
            });
        }
        if let Some((frame_id, comment_id, selector)) = wanted
            && let Some(probe) = probe(self, &frame_id)
        {
            let (id, sel) = (comment_id.clone(), (!selector.is_empty()).then(|| selector.clone()));
            (probe.post)(match probe.kind {
                FrameProbeKind::File => {
                    FrameCommand::Design(DesignBridgeCommand::Highlight { comment_id: id, selector: sel })
                }
                FrameProbeKind::App => FrameCommand::App(AppBridgeCommand::Highlight { comment_id: id, selector: sel }),
            });
            self.comments.highlighted = Some((frame_id, comment_id, selector));
        }
    }

    /// How long until a page is asked again or an app element's source is given up on.
    pub(crate) fn comments_due_ms(&self) -> Option<u64> {
        let asks = self.comments.asks.iter().map(|(at, ..)| *at);
        let source = self.comments.source.iter().map(|source| source.due_ms);
        asks.chain(source).min().map(|at| at.saturating_sub(self.sync.now_ms))
    }

    /// Focuses the field of a box that opened without an event.
    pub(crate) fn focus_comment_box(&mut self, tx: &mut Tx) {
        if std::mem::take(&mut self.comments.focus_box) && self.comment_dialog.is_some() {
            tx.focus(COMMENT_INPUT_KEY, true);
        }
    }

    /// Adds a pen stroke to the open box, in canvas units.
    pub fn draw_comment_mark_stroke(&mut self, points: &[(f64, f64)]) {
        let doc = self.shown_doc();
        let Some(dialog) = self.comment_dialog.as_mut().filter(|dialog| dialog.drawing_marks) else {
            return;
        };
        let frame = dialog.frame_id.as_deref().and_then(|id| doc.as_ref()?.frames.iter().find(|f| f.id == id));
        let stroke: CanvasStroke = points.iter().map(|(x, y)| [*x, *y]).collect();
        dialog.marks.extend(marks_from_canvas(frame, &[stroke]).unwrap_or_default());
    }

    fn handle_mark_drag(&mut self, drag: &Drag) {
        let zoom = self.zoom();
        let tenth = |v: f64| (v * 10.0).round() / 10.0;
        let at =
            [tenth((f64::from(drag.x) - self.viewport.x) / zoom), tenth((f64::from(drag.y) - self.viewport.y) / zoom)];
        match drag.phase {
            Phase::Down => self.comments.stroke = Some(vec![at]),
            Phase::Move => {
                if let Some(stroke) = self.comments.stroke.as_mut() {
                    stroke.push(at);
                }
            }
            Phase::Up => {
                if let Some(stroke) = self.comments.stroke.take() {
                    let points: Vec<(f64, f64)> = stroke.iter().map(|[x, y]| (*x, *y)).collect();
                    self.draw_comment_mark_stroke(&points);
                }
            }
        }
    }
}

/// An item's top right corner, where a comment on the whole of it goes.
fn corner_place(frame: &DesignFrame) -> DesignCommentPlace {
    DesignCommentPlace::OnFrame { frame_id: frame.id.clone(), x: (frame.w - 8.0).max(0.0), y: 8.0, anchor: None }
}

fn hover_clear(kind: FrameProbeKind) -> FrameCommand {
    match kind {
        FrameProbeKind::File => FrameCommand::Design(DesignBridgeCommand::HoverClear { clear: true }),
        FrameProbeKind::App => FrameCommand::App(AppBridgeCommand::HoverClear { clear: true }),
    }
}

// ── Views ──

/// Marks, pins and the open comment box, over the frames.
pub(crate) fn comments_layer<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    doc: &DesignCanvas,
    pal: &Pal,
    ty: &Type,
) -> Vec<El> {
    let page_id = state.page_id();
    let scrolls = state.page_scrolls(doc);
    let numbers = comment_numbers(doc);
    let dialog = state.comment_dialog.as_ref();
    let open_id = dialog.and_then(|d| d.editing_id.as_deref());
    let (vx, vy, zoom) = (state.viewport.x, state.viewport.y, state.zoom());
    let on_pane = |x: f64, y: f64| ((x * zoom + vx) as f32, (y * zoom + vy) as f32);
    let frame_of = |id: Option<&str>| id.and_then(|id| doc.frames.iter().find(|f| f.id == id));
    let comments: Vec<&DesignComment> = doc
        .comments
        .iter()
        .filter(|c| c.page_id == page_id && (c.state != DesignCommentState::Resolved || open_id == Some(c.id.as_str())))
        .collect();
    let mut layer = Vec::new();

    let mut shape = Shape::new();
    let mut draw = |strokes: Vec<CanvasStroke>, color: rune::Color| {
        for stroke in strokes.into_iter().filter(|s| s.len() > 1) {
            let points: Vec<[f32; 2]> = stroke.iter().map(|[x, y]| on_pane(*x, *y).into()).collect();
            for pair in points.windows(2) {
                shape = std::mem::take(&mut shape).line(pair[0], pair[1], 3.0, LineCap::Round, color);
            }
        }
    };
    let ink = pal.fill_accent.rest;
    // Saved marks of the other comments on the page, drawn faintly.
    for comment in comments.iter().filter(|c| open_id != Some(c.id.as_str()) && c.state != DesignCommentState::Resolved)
    {
        let frame = frame_of(comment.frame_id.as_deref());
        draw(marks_on_canvas(frame, comment.marks.as_deref()), ink.alpha(ink.a * 0.45));
    }
    if let Some(dialog) = dialog {
        draw(marks_on_canvas(frame_of(dialog.frame_id.as_deref()), Some(&dialog.marks)), ink);
        draw(state.comments.stroke.iter().cloned().collect(), ink);
    }
    if !shape.is_empty() {
        layer.push(
            canvas_with(move |_, _| shape.clone())
                .key("comment-marks")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .inert()
                .a11y_hidden(),
        );
    }
    if dialog.is_some_and(|d| d.drawing_marks) {
        layer.push(
            el().key(COMMENT_DRAW_KEY)
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .cursor(rune::Cursor::Crosshair)
                .instant_changes()
                .on_drag(|s: &mut S, drag: &mut Drag, _: &mut Tx| s.shell_mut().handle_mark_drag(drag))
                .on_wheel(|s: &mut S, ev: WheelEvent, _| s.shell_mut().handle_wheel(ev)),
        );
    }
    for comment in comments {
        let place = pin_place(doc, comment, &scrolls);
        let open = open_id == Some(comment.id.as_str());
        if place.hidden && !open {
            continue;
        }
        let number = numbers.get(&comment.id).copied().unwrap_or(0);
        let at = on_pane(place.x, place.y);
        layer.push(saved_pin::<S>(doc, comment, number, open, at, pal, ty));
        if open && let Some(dialog) = dialog {
            layer.push(comment_box::<S>(state, dialog, Some(comment), at, pal, ty));
        }
    }
    if let Some(dialog) = dialog.filter(|d| d.editing_id.is_none()) {
        let place = pin_place(doc, &pin_comment(dialog), &scrolls);
        let at = on_pane(place.x, place.y);
        let number = doc.comments.iter().filter(|c| c.page_id == page_id).count() + 1;
        layer.push(
            pin_el(
                "comment-pin-new",
                "New comment".into(),
                number,
                (DesignCommentState::Open, false),
                true,
                at,
                pal,
                ty,
            )
            .inert(),
        );
        layer.push(comment_box::<S>(state, dialog, None, at, pal, ty));
    }
    layer
}

fn saved_pin<S: HasDesignCanvasShell>(
    doc: &DesignCanvas,
    comment: &DesignComment,
    number: usize,
    open: bool,
    at: (f32, f32),
    pal: &Pal,
    ty: &Type,
) -> El {
    let lost = comment.anchor_state == DesignAnchorState::Lost;
    let state = match comment.state {
        DesignCommentState::Open => "",
        DesignCommentState::Sent => ", sent to Aiden",
        DesignCommentState::Resolved => ", resolved",
    };
    let missing = if lost { ", element not found" } else { "" };
    let name = format!("Comment {number} on {}{state}{missing}", comment_label(doc, comment));
    let id = comment.id.clone();
    let pin = pin_el(&format!("comment-pin-{id}"), name, number, (comment.state, lost), open, at, pal, ty)
        .expanded(open)
        .focusable(true)
        .focus_default(pal)
        .on_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().toggle_comment(&id, Some(tx)));
    if lost { pin.help("Element not found") } else { pin }
}

/// A pin whose tail, its bottom left, is on the spot.
#[allow(clippy::too_many_arguments, reason = "mirrors CommentPin's props")]
fn pin_el(
    key: &str,
    name: String,
    number: usize,
    (state, lost): (DesignCommentState, bool),
    open: bool,
    (x, y): (f32, f32),
    pal: &Pal,
    ty: &Type,
) -> El {
    let (fill, ink) = match state {
        DesignCommentState::Open => (pal.fill_accent.rest, pal.fill_accent.foreground),
        DesignCommentState::Sent => (pal.control, pal.text),
        DesignCommentState::Resolved => (pal.control, pal.text3),
    };
    let glyph = if state == DesignCommentState::Resolved {
        rune::icon(&lucide::CHECK, 14.0).color(ink)
    } else {
        text(number.to_string()).font(ty.button).color(ink)
    };
    let mut pin = el()
        .key(key.to_owned())
        .role("button")
        .label(name)
        .absolute(x, y - PIN_PX)
        .size(PIN_PX, PIN_PX)
        .button_shape()
        .fill(fill)
        .items_center()
        .justify_center()
        .raise()
        .child(glyph);
    if open {
        pin = pin.scale(1.1);
    }
    if lost {
        pin = pin.opacity(0.55);
    }
    with_shadows(pin, pal.elevation.control)
}

fn comment_box<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    dialog: &CommentDialogState,
    comment: Option<&DesignComment>,
    (x, y): (f32, f32),
    pal: &Pal,
    ty: &Type,
) -> El {
    let (view_w, view_h) = (state.view_size.0, state.view_size.1);
    let (px, py) = (f64::from(x), f64::from(y));
    let left = view_w > 0.0 && px + BOX_SPACE.0 > view_w && px - BOX_SPACE.0 > 0.0;
    let up = view_h > 0.0 && py + BOX_SPACE.1 > view_h && py - BOX_SPACE.1 > 0.0;
    let box_x = if left { x - 8.0 - BOX_W } else { x + 36.0 };
    let editable = comment.is_none_or(|c| c.state == DesignCommentState::Open);
    let icon_button = |key: &str, label: &str, glyph: &'static rune::Icon| {
        Button::<S>::new(key.to_owned(), label.to_owned())
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
    };
    let quiet = |words: &str| text(words.to_owned()).font(ty.small).color(pal.text2);

    let mut head = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .pb(6.0)
        .pl(4.0)
        .child(text(dialog.target_label.clone()).font(ty.small).color(pal.text2).truncate().min_w(0.0).grow(1.0));
    match comment.map(|c| c.state) {
        Some(DesignCommentState::Sent) => head = head.child(quiet("Sent to Aiden")),
        Some(DesignCommentState::Resolved) => head = head.child(quiet("Resolved")),
        _ => {}
    }
    head = head.child(
        icon_button("comment-cancel", "Close comment", &lucide::X)
            .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().close_comment_box(Some(tx)))
            .build(pal, ty),
    );

    let mut body = col()
        .key("comment-dialog")
        // Its own presses are its own: one that reached the canvas would close it.
        .on_press(|_: &mut S| {})
        .role("dialog")
        .label(if comment.is_some() { "Comment" } else { "New comment" })
        .w(BOX_W)
        .padding(8.0)
        .radius(RADII.button)
        .fill(pal.popover)
        .raise()
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                s.shell_mut().close_comment_box(Some(tx));
            }
            // Its keys are its own, so the canvas's single-key shortcuts don't fire from it.
            ev.key == Key::Escape || !(ev.mods.cmd || ev.mods.ctrl)
        })
        .child(head);
    body = if up {
        body.pin(Some(box_x), None, None, Some((view_h - py) as f32 + 36.0))
    } else {
        body.absolute(box_x, y - PIN_PX)
    };
    if comment.is_some_and(|c| c.anchor_state == DesignAnchorState::Lost) {
        let ink = pal.status(Tone::Red).ink;
        body = body.child(text("Element not found").font(ty.small).color(ink).px(4.0).pb(6.0));
    }
    body = body.child(if editable {
        col()
            .w_full()
            .min_h(28.0)
            .max_h(160.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(pal.input)
            .focus_within_flat()
            .child(note_field::<S>(dialog, pal, ty))
    } else {
        text(comment.map_or_else(String::new, |c| c.note.clone())).font(ty.regular).color(pal.text).wrap().px(4.0)
    });
    if let Some(reply) = comment.and_then(|c| c.reply.as_ref()) {
        body = body.child(
            col()
                .key("comment-reply")
                .role("region")
                .label("Aiden's reply")
                .w_full()
                .mt(8.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.button)
                .fill(pal.control)
                .child(quiet("Aiden"))
                .child(text(reply.text.clone()).font(ty.regular).color(pal.text).wrap()),
        );
    }

    let mut actions = row().w_full().mt(8.0).items_center().gap(4.0);
    if editable {
        let drawing = dialog.drawing_marks;
        actions = actions.child(
            icon_button("comment-draw-marks", "Draw marks", &lucide::PEN_LINE)
                .pressed(drawing)
                .on_press(|s: &mut S, _| {
                    if let Some(d) = s.shell_mut().comment_dialog.as_mut() {
                        d.drawing_marks = !d.drawing_marks;
                    }
                })
                .build(pal, ty)
                .help("Draw marks"),
        );
        if !dialog.marks.is_empty() {
            actions = actions.child(
                icon_button("comment-clear-marks", "Clear marks", &lucide::ERASER)
                    .on_press(|s: &mut S, _| {
                        if let Some(d) = s.shell_mut().comment_dialog.as_mut() {
                            d.marks.clear();
                        }
                    })
                    .build(pal, ty)
                    .help("Clear marks"),
            );
        }
    }
    if comment.is_some() {
        actions = actions.child(
            icon_button("comment-delete", "Delete comment", &lucide::TRASH_2)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    s.shell_mut().delete_open_comment();
                    s.shell_mut().focus_canvas(Some(tx), false);
                })
                .build(pal, ty),
        );
    }
    actions = actions.child(el().grow(1.0));
    let action = |key: &str, label: &str, variant: Variant| {
        Button::<S>::new(key.to_owned(), label.to_owned()).variant(variant).size(Size::Small)
    };
    actions = if editable {
        actions
            .child(checkbox::<S>(
                "comment-send",
                "Send to Aiden",
                dialog.send_to_aiden,
                false,
                |s: &mut S| {
                    if let Some(d) = s.shell_mut().comment_dialog.as_mut() {
                        d.send_to_aiden = !d.send_to_aiden;
                    }
                },
                pal,
                ty,
            ))
            .child(
                action("comment-save", "Save", Variant::Accent)
                    .disabled(dialog.note.text.trim().is_empty())
                    .on_press(|s: &mut S, tx: &mut Tx| save_box(s, tx))
                    .build(pal, ty),
            )
    } else if comment.is_some_and(|c| c.state == DesignCommentState::Sent) {
        actions.child(
            action("comment-resolve", "Resolve", Variant::Filled)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    s.shell_mut().resolve_open_comment();
                    s.shell_mut().focus_canvas(Some(tx), false);
                })
                .build(pal, ty),
        )
    } else {
        actions.child(
            action("comment-reopen", "Reopen", Variant::Filled)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    s.shell_mut().reopen_open_comment();
                    tx.focus(COMMENT_INPUT_KEY, true);
                })
                .build(pal, ty),
        )
    };
    with_shadows(body.child(actions), pal.elevation.composer)
}

fn save_box<S: HasDesignCanvasShell>(s: &mut S, tx: &mut Tx) {
    let shell = s.shell_mut();
    shell.save_comment_dialog();
    if shell.comment_dialog.is_none() {
        shell.focus_canvas(Some(tx), false);
    }
}

fn note_field<S: HasDesignCanvasShell>(dialog: &CommentDialogState, pal: &Pal, ty: &Type) -> El {
    text_input(&dialog.note, ty.regular)
        .key(COMMENT_INPUT_KEY)
        .label("Comment")
        .placeholder("What should change?", pal.text2)
        .caret(pal.text, pal.list_selection)
        .color(pal.text)
        .spellcheck(true)
        .no_focus_ring()
        .on_key_preview(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            match ev.key {
                Key::Escape => s.shell_mut().close_comment_box(Some(tx)),
                Key::Enter if !ev.mods.shift => save_box(s, tx),
                _ => return false,
            }
            true
        })
        .on_edit(|s: &mut S| {
            let sh = s.shell_mut();
            if let Some(d) = sh.comment_dialog.as_mut() { &mut d.note } else { &mut sh.rename_frame_edit }
        })
}

/// Every comment on the canvas, filtered to Open, Sent or Resolved. Choosing one brings its page
/// and pin on screen and opens it.
pub(crate) fn all_comments_popover<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    doc: &DesignCanvas,
    motion: &Motion,
    pal: &Pal,
    ty: &Type,
) -> El {
    let filter = state.all_comments_filter;
    let value = match filter {
        DesignCommentState::Open => "open",
        DesignCommentState::Sent => "sent",
        DesignCommentState::Resolved => "resolved",
    };
    let choices = [Choice::new("open", "Open"), Choice::new("sent", "Sent"), Choice::new("resolved", "Resolved")];
    let mut body = col().w(304.0).gap(8.0).child(
        segmented_whole::<S>(
            "all-comments-filter",
            "Show",
            &choices,
            value,
            |s: &mut S, picked: &str| {
                s.shell_mut().all_comments_filter = match picked {
                    "sent" => DesignCommentState::Sent,
                    "resolved" => DesignCommentState::Resolved,
                    _ => DesignCommentState::Open,
                };
            },
            pal,
            ty,
        )
        .w_full(),
    );
    let mut shown: Vec<&DesignComment> = doc.comments.iter().filter(|c| c.state == filter).collect();
    shown.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    if shown.is_empty() {
        let empty = match filter {
            DesignCommentState::Open => "No open comments. Press C and click anything to comment.",
            DesignCommentState::Sent => "Nothing is waiting on Aiden.",
            DesignCommentState::Resolved => "No resolved comments yet.",
        };
        body = body.child(text(empty).font(ty.small).color(pal.text2).wrap().px(8.0).py(24.0));
    }
    let numbers = comment_numbers(doc);
    let mut list = col()
        .key("all-comments-list")
        .role("list")
        .w_full()
        .max_h(384.0)
        .scroll(rune::ScrollSpec { stick_bottom: false });
    let any = !shown.is_empty();
    for comment in shown {
        let page = (doc.pages.len() > 1).then(|| {
            let name = doc.pages.iter().find(|p| p.id == comment.page_id).map_or("Page", |p| p.name.as_str());
            format!("{name} · ")
        });
        let lost = if comment.anchor_state == DesignAnchorState::Lost { " · Element not found" } else { "" };
        let about = format!("{}{}{lost}", page.unwrap_or_default(), comment_label(doc, comment));
        let number = numbers.get(&comment.id).copied().unwrap_or(0).to_string();
        let id = comment.id.clone();
        let badge = el()
            .size(20.0, 20.0)
            .corners([10.0, 10.0, 10.0, 0.0])
            .fill(pal.control)
            .items_center()
            .justify_center()
            .a11y_hidden()
            .child(text(number).font(ty.small_strong_plain).color(pal.text2));
        list = list.child(
            row()
                .key(format!("all-comments-row-{id}"))
                .role("button")
                .label(format!("{about} {}", comment.note))
                .w_full()
                .items_start()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .button_shape()
                .hover_fill(pal.list_hover)
                .focusable(true)
                .focus_default(pal)
                .on_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().open_existing_comment(&id, Some(tx)))
                .child(badge)
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(text(about).font(ty.small).color(pal.text2).truncate())
                        .child(text(comment.note.clone()).font(ty.regular).color(pal.text).wrap().max_lines(2)),
                ),
        );
    }
    if any {
        body = body.child(list);
    }
    popover::<S>(
        "all-comments-dialog",
        ALL_COMMENTS_KEY,
        body,
        8.0,
        |s: &mut S, _: &mut Tx| s.shell_mut().all_comments_open = false,
        motion,
        pal,
    )
    .label("All comments")
    .anchored(ALL_COMMENTS_KEY, rune::Side::Bottom, rune::Align::Start, 8.0)
    .raise()
}
