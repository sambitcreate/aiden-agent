//! The canvas's side of the Tweaks controls (`tweakOps` in `renderer/design/design-canvas.tsx`):
//! keeping values on the frame, versions' pictures, Make default, Show all, and the panel that
//! floats over an entered page.

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind};
use aiden_design_core::tweaks::{
    DesignTweakValues, extract_design_tweak_controls, tweaks_after_bake, tweaks_after_bake_undo,
    tweaks_after_taken_back_bake, tweaks_taken_back_during_bake,
};
use aiden_ui::toast::ToastKind;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, KeyEvent, Tx, col};

use crate::app_actions::support::AppToastAction;
use crate::canvas_shell::design_canvas_state::{
    DesignCanvasShell, FlushWork, FrameSourceKey, canvas_key_from_rune, page_screen_rect,
};
use crate::canvas_shell::design_canvas_sync::DesignCanvasStatus;
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::canvas_shell::ipc::{BakeTweaksReply, FrameSourceReply, IpcDispatch, UndoBakeTweaksReply};
use crate::frame_helpers::tweak_versions::{
    TweakPictureCanvasView, TweakPictureCaptureTicket, show_design_tweak_versions,
};
use crate::panels::side_panel::DesignPanelTab;
use crate::panels::tweaks_panel::{DesignTweaksHooks, DesignTweaksState, TweaksPreferences, design_tweaks_float_view};

/// The values of one Make default while main writes them.
#[derive(Clone)]
pub(super) struct PendingBake {
    frame_id: String,
    path: String,
    values: DesignTweakValues,
    /// What main wrote and what it wrote over, once the person took values back meanwhile and the
    /// write is being undone.
    taken_back: Option<(DesignTweakValues, DesignTweakValues)>,
}

/// Tweaks of one canvas beyond the side panel's tab.
#[derive(Default)]
pub struct TweaksState {
    /// The floating panel over the entered page; its controls stay empty until its file was read.
    pub float: Option<DesignTweaksState>,
    float_key: Option<FrameSourceKey>,
    float_read: Option<u64>,
    captures: BTreeMap<u64, TweakPictureCaptureTicket>,
    baking: BTreeMap<String, ()>,
    bakes: BTreeMap<u64, PendingBake>,
    undo_bakes: BTreeMap<u64, PendingBake>,
    undo_tokens: BTreeMap<String, PendingBake>,
}

/// The canvas as a version's picture is checked against, before and after it is taken.
struct PictureCanvas {
    frames: Vec<(DesignFrame, u64)>,
}

impl TweakPictureCanvasView for PictureCanvas {
    fn frame_now(&self, frame_id: &str) -> Option<DesignFrame> {
        self.frames.iter().find(|(frame, _)| frame.id == frame_id).map(|(frame, _)| frame.clone())
    }

    fn file_version(&self, frame: &DesignFrame) -> u64 {
        self.frames.iter().find(|(entry, _)| entry.id == frame.id).map_or(0, |(_, version)| *version)
    }
}

impl DesignCanvasShell {
    fn file_version_of(&self, frame: &DesignFrame) -> u64 {
        self.frame_version(&frame.id, frame.path.as_deref().unwrap_or_default())
    }

    /// The side panel's Tweaks tab changed its page or has something to say.
    pub fn side_panel_tweaks_changed(&mut self) {
        let said = std::mem::take(&mut self.side_panel.tweaks.said);
        let (frame, prefs) = (self.side_panel.tweaks.frame.clone(), self.side_panel.tweaks.prefs.clone());
        self.keep_tweaks(&frame, &prefs, said);
    }

    /// The same for the floating panel.
    pub fn float_tweaks_changed(&mut self) {
        let Some(float) = self.tweaks.float.as_mut() else {
            return;
        };
        let said = std::mem::take(&mut float.said);
        let (frame, prefs) = (float.frame.clone(), float.prefs.clone());
        self.keep_tweaks(&frame, &prefs, said);
    }

    /// Keeps a page's values, look and versions on its frame, as one undo step when they changed.
    fn keep_tweaks(&mut self, frame: &DesignFrame, prefs: &TweaksPreferences, said: Vec<(ToastKind, String)>) {
        prefs.write(&mut self.storage);
        self.side_panel.tweaks.prefs = prefs.clone();
        for (kind, words) in said {
            self.push_toast(kind, words, None, None);
        }
        let dark = frame.dark.filter(|dark| *dark);
        let saved = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|entry| entry.id == frame.id));
        let Some(saved) = saved else {
            return;
        };
        if saved.tweaks == frame.tweaks
            && saved.dark.filter(|dark| *dark) == dark
            && saved.tweak_versions == frame.tweak_versions
        {
            return;
        }
        let (id, tweaks, versions) = (frame.id.clone(), frame.tweaks.clone(), frame.tweak_versions.clone());
        self.change_frame(id, move |entry| {
            entry.tweaks.clone_from(&tweaks);
            entry.dark = dark;
            entry.tweak_versions.clone_from(&versions);
        });
        self.sync_effects();
    }

    fn change_frame(&mut self, frame_id: String, act: impl Fn(&mut DesignFrame) + 'static) {
        self.sync.change(
            Rc::new(move |doc| {
                let mut next = doc.clone();
                if let Some(entry) = next.frames.iter_mut().find(|entry| entry.id == frame_id) {
                    act(entry);
                }
                next
            }),
            true,
        );
    }

    // ── Floating panel ──

    /// The page whose controls float: the entered one, unless the side panel shows them already.
    fn floating_page(&self, doc: &DesignCanvas) -> Option<DesignFrame> {
        let entered = self.entered.as_ref()?;
        let in_panel = self.panel.open
            && self.panel.tab == DesignPanelTab::Tweaks
            && self.selection.len() == 1
            && self.selection.contains(entered);
        if in_panel || self.presentation.is_some() {
            return None;
        }
        doc.frames.iter().find(|frame| frame.id == *entered && frame.kind == DesignFrameKind::File).cloned()
    }

    /// Reads the entered page's controls, again after each change of its file, and gives the panel
    /// the frame as it is now.
    pub(super) fn sync_tweaks(&mut self, doc: &DesignCanvas) {
        if let Some(only) = doc.frames.iter().find(|frame| frame.id == self.side_panel.tweaks.frame.id) {
            self.side_panel.tweaks.file_version = self.file_version_of(only);
        }
        let Some(frame) = self.floating_page(doc) else {
            self.tweaks.float = None;
            self.tweaks.float_key = None;
            self.tweaks.float_read = None;
            return;
        };
        let version = self.file_version_of(&frame);
        let failing = self.sync.view().status == DesignCanvasStatus::Error;
        let key = (frame.id.clone(), frame.path.clone().unwrap_or_default(), version, failing);
        let id = frame.id.clone();
        match self.tweaks.float.as_mut().filter(|float| float.frame.id == frame.id) {
            Some(float) => {
                let controls = float.controls.clone();
                float.show(frame, controls);
                float.file_version = version;
            }
            None => {
                let prefs = TweaksPreferences::read(&self.storage);
                let mut float =
                    DesignTweaksState::with_pictures(frame, Vec::new(), prefs, Rc::clone(&self.tweak_pictures));
                float.file_version = version;
                self.tweaks.float = Some(float);
            }
        }
        if self.tweaks.float_key.as_ref() != Some(&key) {
            self.tweaks.float_key = Some(key);
            self.run_after_flush(FlushWork::FloatSource { frame_id: id }, None);
        }
    }

    pub(super) fn send_float_source(&mut self, saved: bool, frame_id: &str) {
        if !saved || self.tweaks.float_key.as_ref().is_none_or(|(wanted, ..)| wanted != frame_id) {
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc().borrow_mut().read_source_dispatch(req_id, &self.chat_id, frame_id);
        match dispatch {
            IpcDispatch::Ready(reply) => self.take_float_source(reply),
            IpcDispatch::Pending => self.tweaks.float_read = Some(req_id),
        }
    }

    /// Takes the page's file the floating panel asked for; gives the reply back when it didn't.
    pub(super) fn deliver_float_source(&mut self, req_id: u64, reply: FrameSourceReply) -> Option<FrameSourceReply> {
        if self.tweaks.float_read.take_if(|wanted| *wanted == req_id).is_none() {
            return Some(reply);
        }
        self.take_float_source(reply);
        None
    }

    fn take_float_source(&mut self, reply: FrameSourceReply) {
        if let Some(float) = self.tweaks.float.as_mut() {
            let controls = match reply {
                FrameSourceReply::Ok { text, .. } => extract_design_tweak_controls(&text),
                FrameSourceReply::Error(_) => Vec::new(),
            };
            let frame = float.frame.clone();
            float.show(frame, controls);
        }
    }

    // ── Versions ──

    fn picture_canvas(&self) -> PictureCanvas {
        let frames = self.shown_doc().map(|doc| doc.frames).unwrap_or_default();
        PictureCanvas {
            frames: frames
                .into_iter()
                .map(|frame| {
                    let version = self.file_version_of(&frame);
                    (frame, version)
                })
                .collect(),
        }
    }

    /// Takes the version pictures whose page has had time to show them.
    pub(super) fn tick_tweak_pictures(&mut self, ms: u64) {
        let canvas = self.picture_canvas();
        let due = self.tweak_pictures.borrow_mut().tick(ms, &canvas);
        for ask in due {
            let box_ = canvas
                .frame_now(&ask.frame_id)
                .filter(|frame| !self.hidden && self.live.contains(&frame.id))
                .and_then(|frame| self.visible_page_box(&frame));
            let Some((x, y, w, h)) = box_ else {
                self.finish_tweak_picture(ask.ticket, None);
                continue;
            };
            let req_id = self.alloc_ipc_req_id();
            let sent = self.ipc().borrow_mut().capture_rect(req_id, x, y, w, h);
            match sent {
                IpcDispatch::Ready(picture) => self.finish_tweak_picture(ask.ticket, picture),
                IpcDispatch::Pending => {
                    self.tweaks.captures.insert(req_id, ask.ticket);
                }
            }
        }
    }

    /// The part of a page inside the canvas, when enough of it is.
    fn visible_page_box(&self, frame: &DesignFrame) -> Option<(f64, f64, f64, f64)> {
        let page = page_screen_rect(frame, (self.viewport.x, self.viewport.y, self.zoom()));
        let (x, y) = (page.x.max(0.0), page.y.max(0.0));
        let w = (page.x + page.width).min(self.view_size.0) - x;
        let h = (page.y + page.height).min(self.view_size.1) - y;
        (w >= 8.0 && h >= 8.0).then_some((x, y, w, h))
    }

    fn finish_tweak_picture(&mut self, ticket: TweakPictureCaptureTicket, picture: Option<String>) {
        let canvas = self.picture_canvas();
        self.tweak_pictures.borrow_mut().complete_capture(ticket, picture, &canvas);
    }

    /// Takes a picture a version asked for; false when something else asked for it.
    pub(super) fn deliver_tweak_picture(&mut self, req_id: u64, picture: Option<&str>) -> bool {
        let Some(ticket) = self.tweaks.captures.remove(&req_id) else {
            return false;
        };
        self.finish_tweak_picture(ticket, picture.map(str::to_owned));
        true
    }

    /// Show all: lays out a copy of the page for V1 and each saved version, in a group beside it.
    pub fn show_tweak_versions(&mut self, frame_id: &str) {
        let Some(doc) = self.shown_doc() else {
            return;
        };
        let saved = doc.frames.iter().find(|f| f.id == frame_id).and_then(|f| f.tweak_versions.as_ref());
        let count = saved.map_or(0, Vec::len) + 2;
        // The ids are fixed here, so a replay after a save conflict adds the same frames.
        let ids: Rc<[String]> = (0..count).map(|_| self.new_id()).collect();
        let lay_out = move |current: &DesignCanvas, frame_id: &str| {
            let mut left = ids.iter().cloned();
            show_design_tweak_versions(current, frame_id, || left.next().unwrap_or_default())
        };
        let Some(shown) = lay_out(&doc, frame_id) else {
            self.push_toast(ToastKind::Error, "There isn't room on this page for every version.", None, None);
            return;
        };
        let id = frame_id.to_owned();
        self.sync.change(
            Rc::new(move |current| lay_out(current, &id).map_or_else(|| current.clone(), |shown| shown.doc)),
            true,
        );
        self.entered = None;
        self.selection.clear();
        self.selection.insert(shown.group_id.clone());
        self.fit_view(Some(std::slice::from_ref(&shown.group_id)));
        self.sync_effects();
    }

    // ── Make default ──

    /// Writes a page's values into its file as its defaults, once the canvas is saved: main reads
    /// the frame from the saved canvas.
    pub fn make_tweaks_default(&mut self, frame_id: &str) {
        let frame = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == frame_id));
        let Some(frame) = frame.filter(|f| f.kind == DesignFrameKind::File) else {
            return;
        };
        let (Some(path), Some(values)) = (frame.path, frame.tweaks) else {
            return;
        };
        // One at a time: a second press would only find the file already changed.
        if self.tweaks.baking.insert(frame_id.to_owned(), ()).is_some() {
            return;
        }
        let bake = PendingBake { frame_id: frame_id.to_owned(), path, values, taken_back: None };
        self.run_after_flush(FlushWork::Bake { chat_id: self.chat_id.clone(), bake }, None);
    }

    pub(super) fn send_bake(&mut self, saved: bool, chat_id: &str, bake: PendingBake) {
        if !saved || chat_id != self.chat_id {
            self.tweaks.baking.remove(&bake.frame_id);
            if chat_id == self.chat_id {
                const UNSAVED: &str = "The canvas couldn't be saved, so the page's file wasn't changed.";
                self.push_toast(ToastKind::Error, UNSAVED, None, None);
                self.sync_effects();
            }
            return;
        }
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc().borrow_mut().bake_design_tweaks(req_id, chat_id, &bake.frame_id, &bake.values);
        match dispatch {
            IpcDispatch::Ready(reply) => self.finish_bake(bake, reply),
            IpcDispatch::Pending => {
                self.tweaks.bakes.insert(req_id, bake);
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:bakeDesignTweaks` reply.
    pub fn deliver_bake_tweaks_reply(&mut self, req_id: u64, reply: BakeTweaksReply) {
        if let Some(bake) = self.tweaks.bakes.remove(&req_id) {
            self.finish_bake(bake, reply);
        }
    }

    fn tweaks_now(&self, frame_id: &str) -> Option<DesignTweakValues> {
        self.shown_doc()?.frames.into_iter().find(|frame| frame.id == frame_id)?.tweaks
    }

    fn set_tweaks(&mut self, frame_id: &str, tweaks: Option<DesignTweakValues>) {
        self.change_frame(frame_id.to_owned(), move |entry| entry.tweaks.clone_from(&tweaks));
    }

    fn reload_baked(&mut self, path: &str) {
        let chat_id = self.chat_id.clone();
        self.on_files_changed(&chat_id, &[path.to_owned()], None);
    }

    fn finish_bake(&mut self, mut bake: PendingBake, reply: BakeTweaksReply) {
        let (undo_id, written, kept, previous) = match reply {
            BakeTweaksReply::Error { reason } => {
                self.tweaks.baking.remove(&bake.frame_id);
                let said = match reason.as_str() {
                    "read-only" => "This workspace can't change files, so nothing was changed.",
                    "changed" => "The file changed while it was being updated, so nothing was changed.",
                    _ => "The page's file couldn't be updated.",
                };
                self.push_toast(ToastKind::Error, said, None, None);
                return;
            }
            BakeTweaksReply::Ok { undo_id, written, kept, previous } => (undo_id, written, kept, previous),
        };
        let latest = self.tweaks_now(&bake.frame_id);
        // Reset, or a control moved back to its default, while the file was being written: the file
        // would bring that value straight back, so the write is undone and the frame keeps its look.
        if tweaks_taken_back_during_bake(latest.as_ref(), &bake.values, &written) {
            bake.taken_back = Some((written, previous));
            self.send_undo_bake(bake, &undo_id);
            return;
        }
        self.tweaks.baking.remove(&bake.frame_id);
        // The frame lets go of what the file now says, keeping words the file couldn't take and
        // anything changed while it was written.
        self.set_tweaks(&bake.frame_id, tweaks_after_bake(latest.as_ref(), &written));
        self.reload_baked(&bake.path);
        let said = if kept.is_empty() {
            "Made these the page's defaults."
        } else {
            "Made these the page's defaults. Some words couldn't be placed in the file, so this frame keeps them."
        };
        let undo = Some(("Undo".into(), AppToastAction::Custom(format!("undo-bake:{undo_id}"))));
        self.tweaks.undo_tokens.insert(undo_id, bake);
        self.push_toast(ToastKind::Success, said, None, undo);
        self.sync_effects();
    }

    pub(super) fn undo_tweaks_default(&mut self, undo_id: &str) {
        if let Some(bake) = self.tweaks.undo_tokens.remove(undo_id) {
            self.send_undo_bake(bake, undo_id);
        }
    }

    fn send_undo_bake(&mut self, bake: PendingBake, undo_id: &str) {
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc().borrow_mut().undo_bake_design_tweaks(req_id, &self.chat_id, &bake.frame_id, undo_id);
        match dispatch {
            IpcDispatch::Ready(reply) => self.finish_undo_bake(bake, reply),
            IpcDispatch::Pending => {
                self.tweaks.undo_bakes.insert(req_id, bake);
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:undoBakeDesignTweaks` reply.
    pub fn deliver_undo_bake_tweaks_reply(&mut self, req_id: u64, reply: UndoBakeTweaksReply) {
        if let Some(bake) = self.tweaks.undo_bakes.remove(&req_id) {
            self.finish_undo_bake(bake, reply);
        }
    }

    fn finish_undo_bake(&mut self, bake: PendingBake, reply: UndoBakeTweaksReply) {
        let latest = self.tweaks_now(&bake.frame_id);
        match (bake.taken_back, reply) {
            (Some((written, previous)), reply) => {
                self.tweaks.baking.remove(&bake.frame_id);
                let said = if matches!(reply, UndoBakeTweaksReply::Ok) {
                    "The values changed while they were being written, so the page's file was left as it was."
                } else {
                    // Another write landed first, so the file keeps the new defaults; the frame keeps
                    // what the person set by pinning the old ones.
                    let pinned = tweaks_after_taken_back_bake(latest.as_ref(), &bake.values, &written, &previous);
                    self.set_tweaks(&bake.frame_id, pinned);
                    "The values changed while they were being written. The page's file has the new defaults, and this frame keeps what you set."
                };
                self.reload_baked(&bake.path);
                self.push_toast(ToastKind::Normal, said, None, None);
            }
            (None, UndoBakeTweaksReply::Ok) => {
                self.set_tweaks(&bake.frame_id, tweaks_after_bake_undo(latest.as_ref(), &bake.values));
                self.reload_baked(&bake.path);
                self.push_toast(ToastKind::Normal, "Put the page's file back as it was.", None, None);
            }
            (None, UndoBakeTweaksReply::Error { reason }) => {
                let said = if reason == "changed" {
                    "The file changed since, so it was left as it is."
                } else {
                    "The file couldn't be put back."
                };
                self.push_toast(ToastKind::Error, said, None, None);
            }
        }
        self.sync_effects();
    }
}

fn float_mut<S: HasDesignCanvasShell>(s: &mut S) -> &mut DesignTweaksState {
    let shell = s.shell_mut();
    // A handler of a panel that closed since works on the tab's state and changes nothing drawn.
    match shell.tweaks.float.as_mut() {
        Some(float) => float,
        None => &mut shell.side_panel.tweaks,
    }
}

/// The entered page's controls over the canvas, near its top right corner.
pub(crate) fn tweaks_float_layer<S: HasDesignCanvasShell>(host: &S, m: &Motion, p: &Pal, t: &Type) -> Option<El> {
    let shell = host.shell();
    if shell.tweaks.float.as_ref()?.controls.is_empty() {
        return None;
    }
    let hooks = DesignTweaksHooks {
        state: |s: &S| {
            let shell = s.shell();
            shell.tweaks.float.as_ref().unwrap_or(&shell.side_panel.tweaks)
        },
        state_mut: float_mut::<S>,
        on_action: |s: &mut S, frame_id: String, action: String| s.shell_mut().run_tweak_action(&frame_id, &action),
        on_send: |s: &mut S, frame_id: String, note: String| s.shell_mut().send_tweaks_to_aiden(&frame_id, note),
        on_make_default: |s: &mut S, frame_id: String| s.shell_mut().make_tweaks_default(&frame_id),
        on_show_all: |s: &mut S, frame_id: String| s.shell_mut().show_tweak_versions(&frame_id),
        on_change: |s: &mut S| s.shell_mut().float_tweaks_changed(),
    };
    let room = (shell.view_size.1 as f32 - 136.0).max(36.0);
    let panel = design_tweaks_float_view(host, hooks, m, p, t).max_h(room);
    Some(
        col()
            .key("design-tweaks-float-layer")
            .pin(None, Some(64.0), Some(12.0), None)
            // Its keys are its own, so the canvas's single-key shortcuts don't fire from it; Escape
            // still leaves the page, and Undo and Redo reach the canvas from anything but a text box,
            // which takes them itself.
            .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                let key = canvas_key_from_rune(ev);
                let letter = key.key.to_lowercase();
                let undo = (key.meta_key || key.ctrl_key) && !key.alt_key && (letter == "z" || letter == "y");
                if ev.key == Key::Escape || undo {
                    s.shell_mut().handle_key(&key, false, false, false, Some(tx));
                }
                ev.key != Key::Tab
            })
            .child(panel),
    )
}
