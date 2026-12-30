//! Find in a paired Bot's chat: the matches, their highlights and the floating bar
//! (`renderer/components/chat-find-bar.tsx`).

use std::cell::Cell;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{Align, El, Key, KeyEvent, TextHighlight, Tx, edit_access, row, text_input};

use super::view::Cb;
use super::{
    REMOTE_FIND_MATCH_LIMIT, RemoteBotChatAction, RemoteBotChatViewState, RemoteFindRowMatches,
    find_remote_text_matches, format_remote_find_status, rb_match_highlight_key,
};
use crate::chat_pane::{BotChatPaneEdits, BotPaneText};
use crate::look::words;

/// ⌘G or ⇧⌘G.
pub(super) fn is_step_key(ev: &KeyEvent) -> bool {
    (matches!(ev.key, Key::Command('g' | 'G')) || matches!(&ev.key, Key::Text(c) if c.eq_ignore_ascii_case("g")))
        && (ev.mods.cmd || ev.mods.ctrl)
        && !ev.mods.alt
}

/// The rows that hold what is looked for, and the match on show.
#[derive(Clone, Default)]
pub(super) struct Find {
    /// Empty while nothing is looked for.
    query: String,
    rows: Rc<Vec<RemoteFindRowMatches>>,
    total: usize,
    active: usize,
}

impl Find {
    pub(super) fn of(state: &RemoteBotChatViewState) -> Self {
        if !state.find_open {
            return Self::default();
        }
        let (rows, total) = state.find_row_matches();
        let query = if state.find_query.trim().is_empty() { String::new() } else { state.find_query.clone() };
        let active = if total == 0 { 0 } else { state.find_match_index.min(total - 1) };
        Self { query, rows: Rc::new(rows), total, active }
    }

    /// Paints the row's matches, the one on show in full colour.
    pub(super) fn paint(&self, row_key: &str, content: El, p: &Pal) -> El {
        let start = self.rows.iter().find(|row| row.row_key == row_key && row.count > 0).map(|row| row.start);
        let Some(start) = start.filter(|_| !self.query.is_empty()) else { return content };
        let (query, active) = (self.query.clone(), self.active);
        let warning = p.support[2];
        let quiet = warning.fill.alpha(warning.fill.a * 0.28);
        let cursor = Cell::new(start);
        content.highlight_texts(move |text| {
            let remaining = REMOTE_FIND_MATCH_LIMIT.saturating_sub(cursor.get());
            if remaining == 0 {
                return Vec::new();
            }
            let mut out = Vec::new();
            for range in find_remote_text_matches(text, &query, remaining) {
                let index = cursor.get();
                cursor.set(index + 1);
                let highlight = if index == active {
                    TextHighlight::new(range, warning.fill).color(warning.foreground)
                } else {
                    TextHighlight::new(range, quiet)
                };
                out.push(highlight.radius(0.0).pad(0.0).vpad(0.0).key(rb_match_highlight_key(index)));
            }
            out
        })
    }

    /// Scrolls to the match a step goes to.
    pub(super) fn reveal_next(&self, forward: bool, tx: &mut Tx) {
        if self.total == 0 {
            return;
        }
        let step = if forward { 1 } else { self.total - 1 };
        let index = (self.active + step) % self.total;
        if let Some(row) = self.rows.iter().find(|row| index >= row.start && index < row.start + row.count) {
            tx.scroll_center_in_instant("remote-bot-transcript", format!("rb-{}", row.row_key));
            tx.scroll_center_in_instant("remote-bot-transcript", rb_match_highlight_key(index));
        }
    }
}

/// The bar that floats over the end of the header.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub(super) fn find_bar<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    find: &Find,
    on_action: &Cb<S>,
    on_text: &crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    let close = {
        let (cb, back) = (on_action.clone(), state.find_return_focus.clone());
        Rc::new(move |s: &mut S, tx: &mut Tx| {
            cb(s, RemoteBotChatAction::CloseFind);
            if let Some(target) = &back {
                tx.return_focus(target.clone(), tx.focus_visible());
            }
        })
    };
    let step = {
        let (cb, find) = (on_action.clone(), find.clone());
        Rc::new(move |s: &mut S, forward: bool, tx: &mut Tx| {
            cb(s, if forward { RemoteBotChatAction::FindNext } else { RemoteBotChatAction::FindPrevious });
            find.reveal_next(forward, tx);
        })
    };
    let (cb_text, close_by_key, step_by_key) = (on_text.clone(), close.clone(), step.clone());
    let input = text_input(&edits.find_query, t.regular)
        .key("rb-find-input")
        .role("searchbox")
        .label("Find in chat")
        .single_line()
        .placeholder("Find in chat".to_owned(), p.text3)
        .color(p.text)
        .w(192.0)
        .h(28.0)
        .px(10.0)
        .py(((28.0 - t.regular.line_height) / 2.0).max(0.0))
        .radius(RADII.control)
        .fill(p.input)
        .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).find_query))
        .on_input_change(move |s: &mut S, _tx| {
            let value = edits_access(s).find_query.text.clone();
            cb_text(s, BotPaneText::FindQuery(value));
        })
        .on_input_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                close_by_key(s, tx);
                return true;
            }
            if ev.key == Key::Enter || is_step_key(ev) {
                step_by_key(s, !ev.mods.shift, tx);
                return true;
            }
            false
        });
    let count = if find.query.is_empty() { String::new() } else { format_remote_find_status(find.total, find.active) };
    let status = words(count, t.small, p.text2).align(Align::Center).key("rb-find-count").role("status");
    let icon = |key: &str, label: &str, glyph| {
        Button::<S>::new(key, label).icon(glyph).icon_only().size(Size::Small).variant(Variant::Transparent)
    };
    let (back, on) = (step.clone(), step);
    let previous = icon("rb-find-prev", "Previous match", &lucide::CHEVRON_UP)
        .disabled(find.total == 0)
        .on_press(move |s: &mut S, tx: &mut Tx| back(s, false, tx));
    let next = icon("rb-find-next", "Next match", &lucide::CHEVRON_DOWN)
        .disabled(find.total == 0)
        .on_press(move |s: &mut S, tx: &mut Tx| on(s, true, tx));
    let shut = icon("rb-find-close", "Close find", &lucide::X).on_press(move |s: &mut S, tx: &mut Tx| close(s, tx));
    let mut bar = row()
        .key("rb-find-bar")
        .role("search")
        .label("Find in chat")
        .items_center()
        .gap(4.0)
        .padding(4.0)
        .radius(RADII.card)
        .fill(p.popover)
        .child(input)
        .child(status.min_w(64.0).px(4.0))
        .child(previous.build(p, t))
        .child(next.build(p, t))
        .child(shut.build(p, t));
    for shadow in p.elevation.popover {
        bar = bar.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    bar
}
