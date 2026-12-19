//! Editing the words of an entered page, on the canvas's side: the bar above the page
//! (`renderer/design/nodes/page-text-bar.tsx`) and the shell's half of the file writes
//! (`renderer/design/page-text-edits.ts`), which wait for the canvas to save and for main.

use std::rc::Rc;

use aiden_design_core::bridge_messages::{DesignBridgeMessage, DesignTextCommand, format_design_bridge_command};
use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::rich_text::link_from_input;
use aiden_design_core::schema::empty_design_canvas;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem, popover};
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};

use crate::app_actions::page_text_edits::{
    EditDesignTextReason, EditDesignTextReply, PageTextEditEffect, PageTextEditsController,
};
use crate::app_actions::support::{AppToastStackExt, NamedToastStack};
use crate::canvas_core::canvas_history::HistoryEntryId;
use crate::canvas_shell::design_canvas_state::{DesignCanvasShell, FlushWork};
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::canvas_shell::ipc::IpcDispatch;
use crate::nodes::shared::with_shadows;
use crate::panels::menu_button::{ButtonMenus, MenuChoose, menu_button};
use crate::panels::styled_input_with_key;

const BAR_KEY: &str = "page-text-bar";
const STYLE_KEY: &str = "page-text-style";
const LINK_KEY: &str = "page-text-link";
const LINK_INPUT_KEY: &str = "page-text-link-input";
const BAR_H: f32 = 36.0;
const BAR_GAP: f32 = 10.0;

const STYLES: [(&str, &str); 4] = [("p", "Paragraph"), ("h1", "Heading 1"), ("h2", "Heading 2"), ("h3", "Heading 3")];

/// Page text editing of one canvas: the writes and their own undo steps, and the open bar.
pub struct PageTextState {
    edits: PageTextEditsController,
    /// The edited element's style as the menu shows it.
    style: String,
    menus: ButtonMenus,
    link_open: bool,
    link_edit: TextEdit,
    link_invalid: bool,
    /// The newest canvas change the file edits already gave way to, and how many there were.
    history_seen: (Option<HistoryEntryId>, usize),
}

impl Default for PageTextState {
    fn default() -> Self {
        Self {
            edits: PageTextEditsController::new(""),
            style: String::new(),
            menus: ButtonMenus::default(),
            link_open: false,
            link_edit: TextEdit::new(""),
            link_invalid: false,
            history_seen: (None, 0),
        }
    }
}

impl PageTextState {
    /// The frame whose words are being edited.
    #[must_use]
    pub fn editing_frame(&self) -> Option<&str> {
        self.edits.editing().map(|editing| editing.frame_id.as_str())
    }
}

fn page_key(frame_id: &str) -> String {
    format!("file-frame-{frame_id}-iframe")
}

fn edit_reply(reply: Result<(), String>) -> EditDesignTextReply {
    let Err(reason) = reply else {
        return EditDesignTextReply::Ok;
    };
    EditDesignTextReply::Refused(match reason.as_str() {
        "ambiguous" => EditDesignTextReason::Ambiguous,
        "not-found" => EditDesignTextReason::NotFound,
        "too-long" => EditDesignTextReason::TooLong,
        "changed" => EditDesignTextReason::Changed,
        "unchanged" => EditDesignTextReason::Unchanged,
        "unreachable" => return EditDesignTextReply::TransportError,
        _ => EditDesignTextReason::Other,
    })
}

impl DesignCanvasShell {
    /// Runs `act` on the controller with the canvas's comments and toasts, then its effects.
    fn with_page_edits<R>(
        &mut self,
        act: impl FnOnce(
            &mut PageTextEditsController,
            &mut dyn FnMut(&str, &DesignPageElement, &str) -> bool,
            &mut NamedToastStack,
            f64,
            &mut Vec<PageTextEditEffect>,
        ) -> R,
    ) -> R {
        let mut edits = std::mem::replace(&mut self.page_text.edits, PageTextEditsController::new(""));
        if edits.chat_id() != self.chat_id {
            edits = PageTextEditsController::new(self.chat_id.clone());
        }
        let mut toasts = NamedToastStack::new();
        let now = self.sync.now_ms as f64;
        let mut effects = Vec::new();
        let mut queue =
            |frame: &str, element: &DesignPageElement, note: &str| self.queue_comment_on_element(frame, element, note);
        let out = act(&mut edits, &mut queue, &mut toasts, now, &mut effects);
        self.page_text.edits = edits;
        for (_, spec) in toasts.live_toasts().into_iter().rev() {
            self.push_toast(spec.kind, spec.title.clone(), None, None);
        }
        for effect in effects {
            self.apply_page_text_effect(effect);
        }
        out
    }

    fn apply_page_text_effect(&mut self, effect: PageTextEditEffect) {
        match effect {
            PageTextEditEffect::PostCommand { frame_id, command } => {
                if let Some(payload) = format_design_bridge_command(&command) {
                    self.ipc().borrow_mut().post_frame_command(&frame_id, payload, None);
                }
            }
            PageTextEditEffect::Reload { path, keep } => {
                let chat_id = self.chat_id.clone();
                self.on_files_changed(&chat_id, &[path], keep.as_deref());
            }
            PageTextEditEffect::QueuedComment { .. } => self.sync_effects(),
        }
    }

    /// The page's bridge started or ended an edit.
    pub(super) fn on_page_text_message(&mut self, frame_id: &str, message: DesignBridgeMessage) {
        self.note_canvas_changes();
        if let DesignBridgeMessage::EditStart { element } = &message {
            self.page_text.style = element.tag.to_lowercase();
            self.close_page_text_menus();
        }
        self.with_page_edits(|edits, queue, toasts, now, effects| {
            effects.extend(edits.receive(frame_id, message, queue, toasts, now));
        });
        self.run_page_text_queue();
    }

    fn run_page_text_queue(&mut self) {
        if self.with_page_edits(|edits, _, _, _, _| edits.start_next()) {
            self.run_after_flush(FlushWork::PageText { chat_id: self.chat_id.clone() }, None);
        }
    }

    /// The canvas save a page's write waited for has settled.
    pub(super) fn send_page_text(&mut self, chat_id: &str, saved: bool) {
        if chat_id != self.chat_id {
            return;
        }
        let write = self.with_page_edits(|edits, queue, toasts, now, effects| {
            edits.canvas_saved(saved, queue, toasts, now, effects)
        });
        let Some(write) = write else {
            self.run_page_text_queue();
            return;
        };
        let req_id = self.alloc_ipc_req_id();
        let dispatch = self.ipc().borrow_mut().edit_page_text_dispatch(
            req_id,
            chat_id,
            &write.frame_id,
            &write.changes,
            write.stamp.as_deref(),
        );
        match dispatch {
            IpcDispatch::Ready(reply) => self.page_text_written(reply),
            IpcDispatch::Pending => {
                self.pending_text_edits.insert(req_id, chat_id.to_owned());
            }
        }
    }

    /// Delivers an asynchronous `designCanvas:editText` reply.
    pub fn deliver_text_edit_reply(&mut self, req_id: u64, reply: Result<(), String>) {
        if self.pending_text_edits.remove(&req_id).is_some_and(|chat_id| chat_id == self.chat_id) {
            self.page_text_written(reply);
        }
    }

    fn page_text_written(&mut self, reply: Result<(), String>) {
        let doc = self.shown_doc().unwrap_or_else(empty_design_canvas);
        self.with_page_edits(|edits, queue, toasts, now, effects| {
            edits.written(edit_reply(reply), &doc, queue, toasts, now, effects);
        });
        self.run_page_text_queue();
    }

    /// A change on the canvas comes after the words written into files, so ⌘Z goes to it first.
    pub(super) fn note_canvas_changes(&mut self) {
        let now = self.canvas_history_mark();
        let (seen, count) = self.page_text.history_seen;
        if now.0.is_some() && now.0 != seen && now.1 >= count {
            self.page_text.edits.forget();
        }
        self.page_text.history_seen = now;
    }

    fn canvas_history_mark(&self) -> (Option<HistoryEntryId>, usize) {
        self.sync.active_history().map_or((None, 0), |(history, _)| (history.top_id(), history.past.len()))
    }

    /// ⌘Z: the last words written into a page's file, else the canvas's last change.
    pub(super) fn undo_page_text_or_canvas(&mut self) {
        self.note_canvas_changes();
        if self.page_text.edits.undo() {
            self.run_page_text_queue();
            return;
        }
        self.sync.undo();
        self.page_text.history_seen = self.canvas_history_mark();
        self.sync_effects();
    }

    /// Redo, the same way round.
    pub(super) fn redo_page_text_or_canvas(&mut self) {
        self.note_canvas_changes();
        if self.page_text.edits.redo() {
            self.run_page_text_queue();
            return;
        }
        self.sync.redo();
        self.page_text.history_seen = self.canvas_history_mark();
        self.sync_effects();
    }

    fn close_page_text_menus(&mut self) {
        self.page_text.menus.close();
        self.page_text.link_open = false;
    }

    /// Runs a command on the words being edited and gives the page its keyboard back.
    fn page_text_command(&mut self, command: DesignTextCommand, value: Option<&str>, tx: &mut Tx) {
        if let Some(effect) = self.page_text.edits.command(command, value.map(str::to_owned)) {
            self.apply_page_text_effect(effect);
        }
        self.refocus_page(tx);
    }

    fn refocus_page(&self, tx: &mut Tx) {
        if let Some(frame_id) = self.page_text.editing_frame() {
            tx.focus(page_key(frame_id), false);
        }
    }

    fn finish_page_text(&mut self, tx: &mut Tx) {
        self.refocus_page(tx);
        if let Some(effect) = self.page_text.edits.finish(false) {
            self.apply_page_text_effect(effect);
        }
    }

    fn comment_on_page_text(&mut self, tx: &mut Tx) {
        let Some(editing) = self.page_text.edits.editing().cloned() else {
            return;
        };
        self.finish_page_text(tx);
        self.comment_on_element(&editing.frame_id, &editing.element, Some(tx));
    }

    fn submit_page_link(&mut self, tx: &mut Tx) {
        let Some(href) = link_from_input(&self.page_text.link_edit.text) else {
            self.page_text.link_invalid = true;
            return;
        };
        self.page_text.link_open = false;
        self.page_text_command(DesignTextCommand::Link, Some(&href), tx);
    }

    fn close_page_link(&mut self, tx: &mut Tx) {
        self.page_text.link_open = false;
        self.refocus_page(tx);
    }
}

fn menus_mut<S: HasDesignCanvasShell>(s: &mut S) -> &mut ButtonMenus {
    &mut s.shell_mut().page_text.menus
}

fn tool<S: HasDesignCanvasShell>(key: &str, label: &str, glyph: &'static aiden_icons::Icon) -> Button<S> {
    Button::<S>::new(format!("{BAR_KEY}-{key}"), label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
}

/// The bar above the page whose words are being edited.
pub(crate) fn page_text_bar<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    motion: &Motion,
    pal: &Pal,
    ty: &Type,
) -> Option<El> {
    let id = state.page_text.editing_frame()?;
    let frame = state.shown_doc()?.frames.into_iter().find(|frame| frame.id == id)?;
    let zoom = state.zoom();
    let x = (frame.x * zoom + state.viewport.x) as f32;
    let y = (frame.y * zoom + state.viewport.y) as f32;
    let separator = || el().w(1.0).h(20.0).mx(4.0).fill(pal.separator).a11y_hidden();
    let press = |key: &str, label: &str, glyph, command: DesignTextCommand, value: Option<&'static str>| {
        tool::<S>(key, label, glyph)
            .on_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().page_text_command(command, value, tx))
            .build(pal, ty)
    };

    let shown = STYLES.iter().find(|(value, _)| *value == state.page_text.style).map_or("Text", |(_, name)| *name);
    let entries = STYLES
        .iter()
        .map(|(value, name)| MenuEntry::Radio {
            item: MenuItem::new(value, name),
            checked: *value == state.page_text.style,
        })
        .collect();
    let choose: MenuChoose<S> = Rc::new(|s: &mut S, value: &str, tx: &mut Tx| {
        let shell = s.shell_mut();
        value.clone_into(&mut shell.page_text.style);
        shell.page_text_command(DesignTextCommand::Block, Some(value), tx);
    });
    let style = Button::<S>::new(STYLE_KEY, shown)
        .aria_label(format!("Text style: {shown}"))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .trailing_icon(&lucide::CHEVRON_DOWN)
        .on_press(|s: &mut S, _: &mut Tx| menus_mut(s).toggle(STYLE_KEY))
        .build(pal, ty);
    let style = menu_button(
        STYLE_KEY,
        style,
        "Text style",
        entries,
        &state.page_text.menus,
        Rc::new(menus_mut::<S>),
        choose,
        motion,
        pal,
        ty,
    );

    let mut link = el().key("page-text-link-root").child(
        Button::<S>::new(LINK_KEY, "Link")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::LINK)
            .icon_only()
            .expanded(state.page_text.link_open)
            .on_press(|s: &mut S, tx: &mut Tx| {
                let text = &mut s.shell_mut().page_text;
                text.link_open = !text.link_open;
                text.link_edit = TextEdit::new("");
                text.link_invalid = false;
                if text.link_open {
                    tx.focus_when_shown(LINK_INPUT_KEY, true);
                }
            })
            .build(pal, ty),
    );
    if state.page_text.link_open {
        link = link.child(link_popover::<S>(state, motion, pal, ty));
    }

    let mut bar = row()
        .key(BAR_KEY)
        .role("toolbar")
        .label("Page text formatting")
        .absolute(x.max(4.0), (y - BAR_GAP - BAR_H).max(4.0))
        .h(BAR_H)
        .items_center()
        .gap(2.0)
        .px(4.0)
        .radius(RADII.button)
        .fill(pal.popover)
        .raise()
        .child(style)
        .child(separator())
        .child(press("bold", "Bold", &lucide::BOLD, DesignTextCommand::Bold, None))
        .child(press("italic", "Italic", &lucide::ITALIC, DesignTextCommand::Italic, None))
        .child(press("underline", "Underline", &lucide::UNDERLINE, DesignTextCommand::Underline, None))
        .child(link)
        .child(press("bullets", "Bulleted list", &lucide::LIST, DesignTextCommand::InsertUnorderedList, None))
        .child(separator());
    for (value, label, glyph) in [
        ("left", "Align left", &lucide::ALIGN_LEFT),
        ("center", "Align centre", &lucide::ALIGN_CENTER),
        ("right", "Align right", &lucide::ALIGN_RIGHT),
    ] {
        bar = bar.child(press(value, label, glyph, DesignTextCommand::Align, Some(value)));
    }
    bar = bar
        .child(separator())
        .child(
            tool::<S>("comment", "Comment on this text", &lucide::MESSAGE_CIRCLE)
                .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().comment_on_page_text(tx))
                .build(pal, ty),
        )
        .child(
            Button::<S>::new("page-text-bar-done", "Done")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::CHECK)
                .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().finish_page_text(tx))
                .build(pal, ty),
        );
    Some(with_shadows(bar, pal.elevation.control))
}

fn link_popover<S: HasDesignCanvasShell>(state: &DesignCanvasShell, m: &Motion, p: &Pal, t: &Type) -> El {
    let field = styled_input_with_key::<S>(
        LINK_INPUT_KEY,
        "Link address",
        None,
        &state.page_text.link_edit,
        "https://example.com",
        true,
        false,
        |s: &mut S| {
            let text = &mut s.shell_mut().page_text;
            text.link_invalid = false;
            &mut text.link_edit
        },
        |_: &mut S, _: bool, _: &mut Tx| {},
        |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            match ev.key {
                Key::Enter => s.shell_mut().submit_page_link(tx),
                Key::Escape => s.shell_mut().close_page_link(tx),
                _ => return false,
            }
            true
        },
        p,
        t,
    )
    .w(272.0);
    let mut body = col().gap(8.0).child(field);
    if state.page_text.link_invalid {
        body = body.child(text("Use a web or email address.").role("alert").font(t.small).color(p.text2));
    }
    let actions = row()
        .gap(4.0)
        .justify_end()
        .w_full()
        .child(
            Button::<S>::new("page-text-link-remove", "Remove link")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(|s: &mut S, tx: &mut Tx| {
                    let shell = s.shell_mut();
                    shell.page_text.link_open = false;
                    shell.page_text_command(DesignTextCommand::Unlink, None, tx);
                })
                .build(p, t),
        )
        .child(
            Button::<S>::new("page-text-link-save", "Add link")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|s: &mut S, tx: &mut Tx| s.shell_mut().submit_page_link(tx))
                .build(p, t),
        );
    popover::<S>(
        "page-text-link-popover",
        LINK_KEY,
        body.child(actions),
        8.0,
        |s: &mut S, tx: &mut Tx| s.shell_mut().close_page_link(tx),
        m,
        p,
    )
    .label("Link")
    .raise()
}
