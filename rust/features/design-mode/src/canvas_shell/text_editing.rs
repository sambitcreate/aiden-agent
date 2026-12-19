//! Words on the canvas (`renderer/design/design-rich-text.tsx`): the editable text of notes, text
//! items and shape labels, kept in step with the canvas document's Markdown.

use std::collections::HashSet;
use std::rc::Rc;

use aiden_design_core::rich_text::{
    RichBlock, RichLine, RichMarks, RichSpan, link_from_input, parse_rich_text, serialize_rich_text,
};
use aiden_design_core::schema::{
    DesignCanvas, DesignCanvasLimits, DesignColor, DesignFrame, DesignFrameKind, DesignTextSize,
};
use aiden_ui::Pal;
use rune::edit::{Block, Mark, MarkRange};
use rune::{El, Key, KeyEvent, TextEdit, TextStyle, Tx, text_input};

use crate::canvas_shell::design_canvas_state::{DesignCanvasShell, canvas_key_from_rune};
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::panels::menu_button::ButtonMenus;

/// Every key of the formatting bar and its popovers starts with this; focus there keeps the text
/// being edited.
pub const FORMAT_KEY: &str = "design-format";
/// Key of the link popover's address field.
pub const LINK_INPUT_KEY: &str = "design-format-link-input";

/// Who is editing what, and the formatting bar's own popovers.
#[derive(Debug, Clone, Default)]
pub struct TextEditingState {
    /// The item whose words have the caret.
    pub editing: Option<String>,
    /// The edit round already made its undo step.
    recorded: bool,
    /// The Markdown each field in `note_edits` last matched.
    synced: std::collections::BTreeMap<String, String>,
    pub menus: ButtonMenus,
    pub link_open: bool,
    pub link_edit: TextEdit,
    pub link_invalid: bool,
}

/// Key of the editable field of a note, text item or shape label.
#[must_use]
pub fn text_field_key(frame: &DesignFrame) -> String {
    field_key(frame.kind, &frame.id)
}

fn field_key(kind: DesignFrameKind, id: &str) -> String {
    if kind == DesignFrameKind::Note { format!("note-text-{id}") } else { format!("design-text-{id}") }
}

/// Whether an item's words take marks, lists, a size and a colour.
#[must_use]
pub fn has_rich_text(kind: DesignFrameKind) -> bool {
    matches!(kind, DesignFrameKind::Note | DesignFrameKind::Text)
}

/// Whether an item holds words a person can edit on the canvas.
#[must_use]
pub fn has_canvas_text(kind: DesignFrameKind) -> bool {
    has_rich_text(kind) || kind == DesignFrameKind::Shape
}

/// Type size of a note's or text item's words, in canvas units.
#[must_use]
pub fn text_size_px(frame: &DesignFrame) -> f32 {
    let rest = if frame.kind == DesignFrameKind::Note { DesignTextSize::Small } else { DesignTextSize::Medium };
    match frame.size.unwrap_or(rest) {
        DesignTextSize::Small => 14.0,
        DesignTextSize::Medium => 18.0,
        DesignTextSize::Large => 32.0,
    }
}

fn line_spans(line: &RichLine, text: &mut String, marks: &mut Vec<MarkRange>) {
    for span in line {
        let start = text.len();
        text.push_str(&span.text);
        let at = start..text.len();
        let mut mark = |mark| marks.push(MarkRange::new(at.clone(), mark));
        if span.marks.bold == Some(true) {
            mark(Mark::Bold);
        }
        if span.marks.italic == Some(true) {
            mark(Mark::Italic);
        }
        if span.marks.underline == Some(true) {
            mark(Mark::Underline);
        }
        if let Some(href) = &span.marks.href {
            mark(Mark::Link(href.clone()));
        }
    }
}

/// A field holding canvas Markdown, with only the marks and lists the canvas keeps.
#[must_use]
pub fn edit_from_markdown(source: &str) -> TextEdit {
    let (mut text, mut marks, mut blocks) = (String::new(), Vec::new(), Vec::new());
    let mut push = |block: Block, line: &RichLine| {
        if !blocks.is_empty() {
            text.push('\n');
        }
        blocks.push(block);
        line_spans(line, &mut text, &mut marks);
    };
    for block in parse_rich_text(source) {
        match block {
            RichBlock::Paragraph { spans } => push(Block::Paragraph, &spans),
            RichBlock::Bullets { items } => items.iter().for_each(|item| push(Block::Bullet(0), item)),
            RichBlock::Numbers { items } => items.iter().for_each(|item| push(Block::Numbered(0), item)),
        }
    }
    TextEdit::from_parts(text, marks, blocks)
        .allow_marks([Mark::Bold, Mark::Italic, Mark::Underline, Mark::Link(String::new())])
        .allow_blocks([Block::Bullet(0), Block::Numbered(0)])
}

/// A field's words as canvas Markdown.
#[must_use]
pub fn markdown_from_edit(edit: &TextEdit) -> String {
    let mut out: Vec<RichBlock> = Vec::new();
    let mut start = 0;
    for (index, line) in edit.text.split('\n').enumerate() {
        let end = start + line.len();
        let mut cuts: Vec<usize> = vec![start, end];
        for mark in edit.marks() {
            cuts.extend([mark.start, mark.end].into_iter().filter(|at| (start..end).contains(at)));
        }
        cuts.sort_unstable();
        cuts.dedup();
        let spans: RichLine = cuts
            .windows(2)
            .map(|cut| {
                let on = |want: fn(&Mark) -> bool| {
                    edit.marks().iter().any(|m| want(&m.mark) && m.start <= cut[0] && cut[1] <= m.end)
                };
                let flag = |want| on(want).then_some(true);
                RichSpan {
                    text: edit.text[cut[0]..cut[1]].to_owned(),
                    marks: RichMarks {
                        bold: flag(|m| *m == Mark::Bold),
                        italic: flag(|m| *m == Mark::Italic),
                        underline: flag(|m| *m == Mark::Underline),
                        href: edit.marks().iter().find_map(|m| {
                            m.mark.link_url().filter(|_| m.start <= cut[0] && cut[1] <= m.end).map(str::to_owned)
                        }),
                    },
                }
            })
            .collect();
        match (edit.blocks().get(index), out.last_mut()) {
            (Some(Block::Bullet(_)), Some(RichBlock::Bullets { items })) => items.push(spans),
            (Some(Block::Bullet(_)), _) => out.push(RichBlock::Bullets { items: vec![spans] }),
            (Some(Block::Numbered(_)), Some(RichBlock::Numbers { items })) => items.push(spans),
            (Some(Block::Numbered(_)), _) => out.push(RichBlock::Numbers { items: vec![spans] }),
            _ => out.push(RichBlock::Paragraph { spans }),
        }
        start = end + 1;
    }
    serialize_rich_text(&out)
}

fn edit_of(frame: &DesignFrame) -> TextEdit {
    let source = frame.text.as_deref().unwrap_or("");
    if has_rich_text(frame.kind) { edit_from_markdown(source) } else { TextEdit::new(source) }
}

fn source_of(kind: DesignFrameKind, edit: &TextEdit) -> String {
    if has_rich_text(kind) { markdown_from_edit(edit) } else { edit.text.clone() }
}

impl DesignCanvasShell {
    /// The one item the formatting bar is for: the one being edited, or the only selected one.
    #[must_use]
    pub fn formatted_frame(&self) -> Option<DesignFrame> {
        if self.presentation.is_some() || self.draw_tool.is_some() || self.hidden {
            return None;
        }
        let id = match (&self.text.editing, self.selection.len()) {
            (Some(id), _) => id.clone(),
            (None, 1) => self.selection.iter().next().cloned()?,
            _ => return None,
        };
        self.shown_doc()?.frames.into_iter().find(|f| f.id == id && has_rich_text(f.kind) && f.locked != Some(true))
    }

    /// Brings the fields in line with the document: after an undo, a reload or Aiden's edit.
    pub(crate) fn sync_text_edits(&mut self, doc: &DesignCanvas) {
        let held: HashSet<&str> =
            doc.frames.iter().filter(|f| has_canvas_text(f.kind)).map(|f| f.id.as_str()).collect();
        self.note_edits.retain(|id, _| held.contains(id.as_str()));
        self.text.synced.retain(|id, _| held.contains(id.as_str()));
        if self.text.editing.as_ref().is_some_and(|id| !held.contains(id.as_str())) {
            self.text.editing = None;
            self.text.link_open = false;
        }
        for frame in doc.frames.iter().filter(|f| has_canvas_text(f.kind)) {
            let source = frame.text.clone().unwrap_or_default();
            if self.text.synced.get(&frame.id) == Some(&source) && self.note_edits.contains_key(&frame.id) {
                continue;
            }
            let mut edit = edit_of(frame);
            if let Some(old) = self.note_edits.get(&frame.id) {
                edit.set_selection(old.anchor, old.focus);
            }
            self.note_edits.insert(frame.id.clone(), edit);
            self.text.synced.insert(frame.id.clone(), source);
        }
    }

    /// Puts the caret at the end of an item's words.
    pub fn start_text_edit(&mut self, id: &str, tx: Option<&mut Tx>) {
        let Some(frame) = self.shown_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == id)) else {
            return;
        };
        if !has_canvas_text(frame.kind) || frame.locked == Some(true) || self.presentation.is_some() {
            return;
        }
        if self.text.editing.as_deref() != Some(id) {
            self.finish_text_edit();
            self.text.recorded = false;
        }
        self.selection = HashSet::from([id.to_owned()]);
        self.text.editing = Some(id.to_owned());
        self.auto_focus_note_id = Some(id.to_owned());
        self.sync_effects();
        if let Some(edit) = self.note_edits.get_mut(id) {
            let end = edit.text.len();
            edit.set_selection(end, end);
        }
        if let Some(tx) = tx {
            tx.focus_when_shown(text_field_key(&frame), true);
        }
    }

    /// The caret left the words. A text item left empty goes away with it.
    pub fn finish_text_edit(&mut self) {
        let Some(id) = self.text.editing.take() else {
            return;
        };
        self.commit_text(&id);
        self.text.recorded = false;
        self.text.link_open = false;
        let empty = self.shown_doc().is_some_and(|doc| {
            doc.frames.iter().any(|f| {
                f.id == id && f.kind == DesignFrameKind::Text && f.text.as_deref().unwrap_or("").trim().is_empty()
            })
        });
        if empty {
            self.remove_frames(std::slice::from_ref(&id));
        }
        self.sync_effects();
    }

    /// Saves a field's words to the canvas. A round of typing is one undo step.
    pub(crate) fn commit_text(&mut self, id: &str) {
        let Some(frame) = self.raw_doc().and_then(|doc| doc.frames.into_iter().find(|f| f.id == id)) else {
            return;
        };
        let Some(edit) = self.note_edits.get(id) else {
            return;
        };
        let source = source_of(frame.kind, edit);
        if frame.text.as_deref().unwrap_or("") == source {
            return;
        }
        if source.encode_utf16().count() > DesignCanvasLimits::NOTE_CHARS {
            // Past what the canvas keeps: the last words that fit stay.
            let mut kept = edit_of(&frame);
            kept.set_selection(edit.anchor, edit.focus);
            self.note_edits.insert(id.to_owned(), kept);
            return;
        }
        let record = !self.text.recorded;
        self.text.recorded = true;
        self.text.synced.insert(id.to_owned(), source.clone());
        self.update_frame(id, record, move |frame| frame.text = Some(source.clone()));
    }

    /// A text item is as tall as its words, whatever its size or width.
    pub(crate) fn fit_text_height(&mut self, id: &str, pane_h: f64) {
        let height = (pane_h / self.zoom()).ceil();
        let now = self.raw_doc().and_then(|doc| doc.frames.iter().find(|f| f.id == id).map(|f| f.h));
        if height >= 1.0 && now.is_some_and(|now| (now - height).abs() > 1.0) {
            self.update_frame(id, false, move |frame| frame.h = height);
        }
    }

    /// Changes one unlocked frame in place.
    pub fn update_frame(&mut self, id: &str, record: bool, change: impl Fn(&mut DesignFrame) + 'static) {
        let id = id.to_owned();
        self.sync.change(
            Rc::new(move |doc: &DesignCanvas| {
                let mut next = doc.clone();
                if let Some(frame) = next.frames.iter_mut().find(|f| f.id == id) {
                    change(frame);
                }
                next
            }),
            record,
        );
        self.sync_effects();
    }

    /// Whether the keyboard is in the words of an item.
    #[must_use]
    pub fn typing_in_item(&self, tx: &Tx) -> bool {
        let doc = self.shown_doc();
        let frame = self.text.editing.as_ref().and_then(|id| doc.as_ref()?.frames.iter().find(|f| f.id == *id));
        frame.is_some_and(|f| tx.focus_within(&text_field_key(f)))
    }

    /// ⌘B, ⌘I and ⌘U in the words of an item. The window offers them here before its own
    /// shortcuts (`formatKey` in `rich-text-editor.tsx`).
    pub fn format_key(&mut self, ev: &KeyEvent, tx: &Tx) -> bool {
        if !self.typing_in_item(tx) {
            return false;
        }
        let Some(id) = self.text.editing.clone() else {
            return false;
        };
        let Some(edit) = self.note_edits.get_mut(&id) else {
            return false;
        };
        let Some(mark) = edit.format_chord(ev) else {
            return false;
        };
        edit.toggle_mark(mark);
        self.commit_text(&id);
        true
    }

    /// Runs a formatting command on the item the bar is for. With nobody editing, it applies to
    /// all of its words.
    fn format_text(&mut self, tx: &mut Tx, run: impl FnOnce(&mut TextEdit)) {
        let Some(frame) = self.formatted_frame() else {
            return;
        };
        if self.text.editing.is_none() {
            self.start_text_edit(&frame.id, Some(tx));
            if let Some(edit) = self.note_edits.get_mut(&frame.id) {
                let end = edit.text.len();
                edit.set_selection(0, end);
            }
        }
        if let Some(edit) = self.note_edits.get_mut(&frame.id) {
            run(edit);
        }
        self.commit_text(&frame.id);
        tx.focus_when_shown(text_field_key(&frame), false);
    }

    /// Bold, italic or underline.
    pub fn format_mark(&mut self, mark: Mark, tx: &mut Tx) {
        self.format_text(tx, |edit| edit.toggle_mark(mark));
    }

    /// A bulleted or numbered list, or back to paragraphs.
    pub fn format_list(&mut self, block: Block, tx: &mut Tx) {
        self.format_text(tx, |edit| edit.toggle_block(block));
    }

    /// Opens the link field, holding the link under the caret.
    pub fn open_link_field(&mut self, tx: &mut Tx) {
        let Some(frame) = self.formatted_frame() else {
            return;
        };
        if self.text.editing.is_none() {
            self.format_text(tx, |_| {});
        }
        let held = self.note_edits.get(&frame.id).and_then(|edit| edit.active_link()).unwrap_or("").to_owned();
        self.text.link_edit = TextEdit::new(held.clone());
        self.text.link_edit.set_selection(0, held.len());
        self.text.link_invalid = false;
        self.text.link_open = true;
        tx.focus_when_shown(LINK_INPUT_KEY, true);
    }

    /// Links the selected words to the typed address; an empty one takes the link off.
    pub fn submit_link(&mut self, tx: &mut Tx) {
        let typed = self.text.link_edit.text.clone();
        let href = link_from_input(&typed);
        if href.is_none() && !typed.trim().is_empty() {
            self.text.link_invalid = true;
            return;
        }
        self.apply_link(href.as_deref(), tx);
    }

    /// Puts `href` on the selected words, or takes their link off.
    pub fn apply_link(&mut self, href: Option<&str>, tx: &mut Tx) {
        self.text.link_open = false;
        self.format_text(tx, |edit| {
            let (start, end) = edit.range();
            if let Some(href) = href
                && start == end
                && edit.active_link().is_none()
            {
                edit.insert(href);
                edit.set_selection(start, start + href.len());
            }
            edit.set_link(href);
            let (_, end) = edit.range();
            edit.set_selection(if start == end { start } else { edit.anchor }, edit.focus);
        });
    }

    /// Closes the link field without changing the link.
    pub fn cancel_link(&mut self, tx: &mut Tx) {
        self.text.link_open = false;
        self.refocus_text(tx);
    }

    /// Gives the caret back to the words being edited.
    pub fn refocus_text(&mut self, tx: &mut Tx) {
        if self.text.editing.is_some()
            && let Some(frame) = self.formatted_frame()
        {
            tx.focus_when_shown(text_field_key(&frame), false);
        }
    }

    /// Sets the type size of the whole item.
    pub fn format_size(&mut self, id: &str, size: DesignTextSize, tx: &mut Tx) {
        self.update_frame(id, true, move |frame| frame.size = Some(size));
        self.refocus_text(tx);
    }

    /// Sets the text colour of the whole item; `None` is the theme's ink.
    pub fn format_color(&mut self, id: &str, color: Option<DesignColor>, tx: &mut Tx) {
        self.update_frame(id, true, move |frame| frame.color = color);
        self.refocus_text(tx);
    }

    /// Sets a note's paper colour; `None` is the plain one.
    pub fn format_fill(&mut self, id: &str, fill: Option<DesignColor>, tx: &mut Tx) {
        self.update_frame(id, true, move |frame| frame.fill = fill);
        self.refocus_text(tx);
    }

    fn on_text_focus(&mut self, id: &str, on: bool, tx: &mut Tx) {
        if on {
            if self.text.editing.as_deref() != Some(id) {
                self.finish_text_edit();
                self.text.recorded = false;
                self.text.editing = Some(id.to_owned());
                // A field that takes the caret by itself leaves the selection as it is by then.
                if self.auto_focus_note_id.as_deref() != Some(id) {
                    self.selection = HashSet::from([id.to_owned()]);
                }
                self.sync_effects();
            }
            if self.auto_focus_note_id.as_deref() == Some(id) {
                self.auto_focus_note_id = None;
            }
        } else if self.text.editing.as_deref() == Some(id)
            && !self.text.link_open
            && !self.text.menus.any_open()
            && !tx.focused().is_some_and(|key| key.starts_with(FORMAT_KEY))
        {
            self.finish_text_edit();
        }
    }

    /// Text keys the field leaves to the canvas. Returns whether it took the key.
    fn on_text_key(&mut self, id: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let kev = canvas_key_from_rune(ev);
        let command = kev.meta_key || kev.ctrl_key;
        // Esc or ⌘↩ hands the keyboard back to the canvas, with the item still selected.
        if ev.key == Key::Escape || (ev.key == Key::Enter && command) {
            self.finish_text_edit();
            self.focus_canvas(Some(tx), false);
            return true;
        }
        if self.format_key(ev, tx) {
            return true;
        }
        let Some(edit) = self.note_edits.get_mut(id) else {
            return false;
        };
        if ev.key == Key::Enter && !kev.shift_key && !kev.alt_key && edit.active_block() == Block::Paragraph {
            edit.insert("\n");
            self.commit_text(id);
            return true;
        }
        false
    }
}

/// How an item's words look in its field.
pub(crate) struct TextFieldLook {
    pub label: String,
    pub placeholder: &'static str,
    pub font: TextStyle,
    pub color: rune::Color,
}

/// The field a person types an item's words into.
pub(crate) fn canvas_text_field<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    look: TextFieldLook,
    pal: &Pal,
) -> El {
    let edit = state.note_edits.get(&frame.id).cloned().unwrap_or_else(|| edit_of(frame));
    let key = text_field_key(frame);
    let [on_mount, on_focus, on_change, on_key, on_edit] = std::array::from_fn(|_| frame.id.clone());
    let mount_key = key.clone();
    let mut field = text_input(&edit, look.font)
        .key(key)
        .label(look.label)
        .caret(pal.text, pal.list_selection)
        .color(look.color)
        .placeholder(look.placeholder, pal.text3)
        .rich_style(crate::canvas_shell::drawn_nodes::rich_style(pal))
        .w_full()
        .no_focus_ring()
        .on_mount(move |s: &mut S, tx: &mut Tx| {
            if s.shell().auto_focus_note_id.as_deref() == Some(on_mount.as_str()) {
                tx.focus(mount_key.clone(), true);
            }
        })
        .on_focus_change(move |s: &mut S, on: bool, tx: &mut Tx| s.shell_mut().on_text_focus(&on_focus, on, tx))
        .on_input_change(move |s: &mut S, _: &mut Tx| s.shell_mut().commit_text(&on_change))
        .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| s.shell_mut().on_text_key(&on_key, ev, tx))
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let kev = canvas_key_from_rune(ev);
            s.shell_mut().handle_key(&kev, true, false, false, Some(tx))
        })
        .on_edit(move |s: &mut S| s.shell_mut().note_edits.entry(on_edit.clone()).or_default());
    if state.auto_focus_note_id.as_deref() == Some(frame.id.as_str()) {
        field = field.autofocus();
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_markdown_survives_the_field() {
        for source in [
            "",
            "Launch plan",
            "**Launch plan**\n- Draft pricing\n- Check [brief](https://example.com/brief)",
            "1. One\n2. *Two* and <u>three</u>\n\nLast",
            "***both*** plain",
        ] {
            assert_eq!(markdown_from_edit(&edit_from_markdown(source)), source);
        }
    }
}
