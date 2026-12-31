//! `DesignFindButton` (`renderer/design/design-find.tsx`): the Find button (`⌘F`) and its
//! combobox/listbox popover, backed by [`crate::frame_helpers::frame_search`].

use aiden_design_core::schema::DesignCanvas;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::popover;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Key, KeyEvent, LiveRegion, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

pub use crate::frame_helpers::frame_search::{
    FRAME_SEARCH_LIMIT, FrameSearchItem, FrameSearchMatch, frame_search_items, search_frames,
};

use super::match_text_el_utf16;

/// Debounce interval for polite result count announcement (`400ms`).
pub const FIND_ANNOUNCE_DEBOUNCE_MS: f64 = 400.0;

/// Key of the Find trigger button.
pub const FIND_BUTTON_KEY: &str = "design-find-button";
/// Key of the Find popover dialog.
pub const FIND_DIALOG_KEY: &str = "design-find-dialog";
/// Key of the Find combobox text input.
pub const FIND_INPUT_KEY: &str = "design-find-input";
/// Key of the Frames listbox.
pub const FIND_LISTBOX_KEY: &str = "design-find-frames";
/// Key of the polite status announcer.
pub const FIND_STATUS_KEY: &str = "design-find-status";

/// Key of option `index` in the Find listbox.
#[must_use]
pub fn find_option_key(index: usize) -> String {
    format!("{FIND_LISTBOX_KEY}-option-{index}")
}

/// Format the polite result-count announcement (`resultCountMessage`).
#[must_use]
pub fn result_count_message(count: usize, query: &str) -> String {
    if query.trim().is_empty() {
        return String::new();
    }
    match count {
        0 => "No results".to_owned(),
        1 => "1 result".to_owned(),
        n => format!("{n} results"),
    }
}

/// State owned by the host for [`design_find_view`].
#[derive(Debug, Clone, Default)]
pub struct DesignFindState {
    pub open: bool,
    pub focus_request: u64,
    pub query: TextEdit,
    pub query_focused: bool,
    pub active_index: usize,
    pub announcement: String,
    pending_announcement: Option<(String, f64)>,
}

impl DesignFindState {
    /// Open the popover, preserving the previous query and selecting all of its text (S300).
    pub fn open_popover(&mut self, tx: &mut Tx) {
        self.open = true;
        self.active_index = 0;
        self.select_all_and_focus(tx);
    }

    /// Increment `focus_request` while open: re-focuses the field and selects all text (S204).
    pub fn request_focus(&mut self, tx: &mut Tx) {
        self.focus_request = self.focus_request.saturating_add(1);
        if self.open {
            self.select_all_and_focus(tx);
        }
    }

    /// Focus the combobox input and select its entire query.
    pub fn select_all_and_focus(&mut self, tx: &mut Tx) {
        let len = self.query.text.len();
        self.query.anchor = 0;
        self.query.focus = len;
        tx.focus(FIND_INPUT_KEY, true);
    }

    /// Update query text, reset active index, and schedule the debounced count announcement.
    pub fn set_query(&mut self, value: &str, doc: &DesignCanvas, page_id: &str) {
        self.query.text = value.to_owned();
        self.query.anchor = self.query.text.len();
        self.query.focus = self.query.text.len();
        self.active_index = 0;
        self.schedule_announcement(doc, page_id);
    }

    /// Schedule the 400ms debounced count announcement for the current query.
    pub fn schedule_announcement(&mut self, doc: &DesignCanvas, page_id: &str) {
        let items = frame_search_items(doc, page_id);
        let results = search_frames(&items, &self.query.text);
        let next = result_count_message(results.len(), &self.query.text);
        if next.is_empty() {
            self.announcement.clear();
            self.pending_announcement = None;
        } else {
            self.pending_announcement = Some((next, FIND_ANNOUNCE_DEBOUNCE_MS));
        }
    }

    /// Advance the debounce timer by `ms` milliseconds.
    pub fn advance_ms(&mut self, ms: f64) {
        if let Some((msg, remaining)) = self.pending_announcement.take() {
            let left = remaining - ms;
            if left <= 0.0 {
                self.announcement = msg;
            } else {
                self.pending_announcement = Some((msg, left));
            }
        }
    }

    /// Active index clamped to `[0, count - 1]`.
    #[must_use]
    pub fn clamped_active(&self, count: usize) -> usize {
        if count == 0 { 0 } else { self.active_index.min(count - 1) }
    }

    /// Currently active option key (equivalent to `aria-activedescendant`).
    #[must_use]
    pub fn active_option_key(&self, count: usize) -> Option<String> {
        (count > 0).then(|| find_option_key(self.clamped_active(count)))
    }

    /// Close the popover (preserving `query` for S300).
    pub fn close(&mut self) {
        self.open = false;
        self.query_focused = false;
        self.pending_announcement = None;
    }
}

/// Host hooks for [`design_find_view`].
pub struct DesignFindHooks<S> {
    pub state: fn(&S) -> &DesignFindState,
    pub state_mut: fn(&mut S) -> &mut DesignFindState,
    pub doc: fn(&S) -> &DesignCanvas,
    pub page_id: fn(&S) -> &str,
    pub on_show: fn(&mut S, String, &mut Tx),
    pub on_closed: fn(&mut S, &mut Tx),
}

/// Build the Rune `El` for `DesignFindButton` and its Find popover.
pub fn design_find_view<S: 'static>(host: &S, hooks: DesignFindHooks<S>, m: &Motion, p: &Pal, t: &Type) -> El {
    let st = (hooks.state)(host);
    let state_mut = hooks.state_mut;
    let doc_fn = hooks.doc;
    let page_id_fn = hooks.page_id;
    let on_show = hooks.on_show;
    let on_closed = hooks.on_closed;

    let trigger = Button::<S>::new(FIND_BUTTON_KEY, "Find a frame")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::SEARCH)
        .icon_only()
        .expanded(st.open)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let currently_open = state_mut(s).open;
            if currently_open {
                state_mut(s).close();
            } else {
                state_mut(s).open_popover(tx);
            }
        })
        .build(p, t);

    let mut wrap = row().key("design-find-root").items_center().child(trigger);

    if !st.open {
        return wrap;
    }

    let doc = doc_fn(host);
    let page_id = page_id_fn(host);
    let items = frame_search_items(doc, page_id);
    let results = search_frames(&items, &st.query.text);
    let count = results.len();
    let active = st.clamped_active(count);

    let field_fill = if st.query_focused { p.control } else { p.input };
    let field_input = text_input(&st.query, t.regular)
        .key(FIND_INPUT_KEY)
        .role("combobox")
        .label("Find a frame")
        .expanded(true)
        .single_line()
        .placeholder("Title, route or file", p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .no_focus_ring()
        .on_focus_change(move |s: &mut S, focused: bool, _tx: &mut Tx| {
            state_mut(s).query_focused = focused;
        })
        .on_edit(move |s: &mut S| &mut state_mut(s).query)
        .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let doc_copy = doc_fn(s).clone();
            let pid = page_id_fn(s).to_owned();
            let current_items = frame_search_items(&doc_copy, &pid);
            let current_results = search_frames(&current_items, &state_mut(s).query.text);
            let n = current_results.len();
            let last = n.saturating_sub(1);
            let cur = state_mut(s).clamped_active(n);
            match ev.key {
                Key::Down => {
                    if n > 0 {
                        state_mut(s).active_index = (cur + 1).min(last);
                    }
                    true
                }
                Key::Up => {
                    state_mut(s).active_index = cur.saturating_sub(1);
                    true
                }
                Key::Home => {
                    state_mut(s).active_index = 0;
                    true
                }
                Key::End => {
                    state_mut(s).active_index = last;
                    true
                }
                Key::Enter => {
                    if let Some(chosen) = current_results.get(cur) {
                        let frame_id = chosen.item.frame_id.clone();
                        state_mut(s).close();
                        on_show(s, frame_id, tx);
                        on_closed(s, tx);
                    }
                    true
                }
                Key::Escape => {
                    state_mut(s).close();
                    tx.blur();
                    on_closed(s, tx);
                    true
                }
                _ => {
                    state_mut(s).schedule_announcement(&doc_copy, &pid);
                    false
                }
            }
        });

    let input_box = row()
        .w_full()
        .h(32.0)
        .items_center()
        .gap(8.0)
        .px(10.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .fill(field_fill)
        .child(icon(&lucide::SEARCH, 16.0).color(p.text3).a11y_hidden())
        .child(field_input);

    let mut listbox = col()
        .key(FIND_LISTBOX_KEY)
        .role("listbox")
        .label("Frames")
        .w_full()
        .max_h(320.0)
        .px(4.0)
        .pb(4.0)
        .scroll(ScrollSpec::default());

    if count == 0 {
        let empty_msg = if items.is_empty() { "There are no frames yet." } else { "No frames match." };
        listbox = listbox.child(el().min_h(36.0).px(10.0).py(8.0).child(text(empty_msg).font(t.small).color(p.text2)));
    } else {
        for (index, entry) in results.iter().enumerate() {
            let selected = index == active;
            let frame_id = entry.item.frame_id.clone();
            let option_label = format!("{} {}", entry.item.title, entry.item.detail);
            let opt = col()
                .key(find_option_key(index))
                .role("option")
                .label(option_label)
                .focus_selected(selected)
                .w_full()
                .min_h(36.0)
                .px(10.0)
                .py(4.0)
                .radius(RADII.menu)
                .fill(if selected { p.control } else { aiden_ui::pal::CLEAR })
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    state_mut(s).close();
                    on_show(s, frame_id.clone(), tx);
                    on_closed(s, tx);
                })
                .child(match_text_el_utf16(&entry.item.title, &entry.ranges, t.regular, p))
                .child(text(entry.item.detail.clone()).font(t.small).color(p.text3).truncate().min_w(0.0));
            listbox = listbox.child(opt);
        }
    }

    let status = text(st.announcement.clone())
        .key(FIND_STATUS_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
        .font(t.small)
        .color(p.text2);

    let body = col().w(320.0).child(el().w_full().padding(8.0).child(input_box)).child(listbox).child(status);

    let pop = popover::<S>(
        FIND_DIALOG_KEY,
        FIND_BUTTON_KEY,
        body,
        0.0,
        move |s: &mut S, tx: &mut Tx| {
            state_mut(s).close();
            tx.blur();
            on_closed(s, tx);
        },
        m,
        p,
    )
    .label("Find a frame")
    .anchored(FIND_BUTTON_KEY, rune::Side::Bottom, rune::Align::End, 8.0);

    wrap = wrap.child(pop);
    wrap
}
