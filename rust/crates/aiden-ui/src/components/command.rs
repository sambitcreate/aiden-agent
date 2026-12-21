//! The Command list primitive (`CommandInput`, `CommandList`, `CommandGroup`, `CommandItem`,
//! `CommandEmpty`): cmdk's filter and keyboard model over plain state.

use aiden_theme::generated::RADII;
use std::borrow::Cow;
use std::rc::Rc;

use rune::{El, GrowthSpec, Key, ScrollSpec, col, edit_access, icon, row, text, text_input};

use super::DISABLED_OPACITY;
use crate::pal::Pal;
use crate::typo::Type;

/// One item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandItem {
    pub id: String,
    pub label: String,
    pub group: Option<String>,
    pub keywords: Vec<String>,
    /// `disabled`: dimmed to .45, never selected by keys or pressed.
    pub disabled: bool,
}

impl CommandItem {
    pub fn new(id: &str, label: &str) -> Self {
        Self { id: id.to_owned(), label: label.to_owned(), group: None, keywords: Vec::new(), disabled: false }
    }
}

/// cmdk's default filter, simplified to case-insensitive subsequence matching on the label and
/// keywords; returns the rank (lower is better) or `None`.
pub fn rank(item: &CommandItem, query: &str) -> Option<usize> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let hay = std::iter::once(item.label.to_lowercase()).chain(item.keywords.iter().map(|k| k.to_lowercase()));
    hay.filter_map(|h| {
        if let Some(i) = h.find(&q) {
            return Some(i);
        }
        let mut chars = h.chars();
        q.chars().all(|c| chars.any(|h| h == c)).then_some(100)
    })
    .min()
}

/// The list's selection over the filtered items.
#[derive(Clone, Debug, Default)]
pub struct CommandState {
    pub query: rune::TextEdit,
    pub selected: usize,
    /// cmdk's `loop`: arrows wrap at the ends (off unless a picker asks for it).
    pub loop_: bool,
}

impl CommandState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The visible items in cmdk's order: items rank within their group, and groups (ungrouped
    /// items count as one) order by their best item, ties in first-appearance order. So each
    /// group heading shows once.
    pub fn visible<'a>(&self, items: &'a [CommandItem]) -> Vec<&'a CommandItem> {
        let ranked: Vec<(usize, usize, &CommandItem)> =
            items.iter().enumerate().filter_map(|(i, it)| rank(it, &self.query.text).map(|r| (r, i, it))).collect();
        // (best rank, first index, group).
        let mut groups: Vec<(usize, usize, Option<&str>)> = Vec::new();
        for (r, i, it) in &ranked {
            let g = it.group.as_deref();
            match groups.iter_mut().find(|(_, _, k)| *k == g) {
                Some(entry) => entry.0 = entry.0.min(*r),
                None => groups.push((*r, *i, g)),
            }
        }
        groups.sort_by_key(|(r, i, _)| (*r, *i));
        let mut out = Vec::with_capacity(ranked.len());
        for (_, _, g) in groups {
            let mut members: Vec<&(usize, usize, &CommandItem)> =
                ranked.iter().filter(|(_, _, it)| it.group.as_deref() == g).collect();
            members.sort_by_key(|(r, i, _)| (*r, *i));
            out.extend(members.into_iter().map(|(_, _, it)| *it));
        }
        out
    }

    /// The search changed: cmdk moves the selection to the top match, so Enter after typing
    /// picks the best-ranked item rather than whatever now sits at the old index.
    pub fn query_changed(&mut self) {
        self.selected = 0;
    }

    /// The row that shows as selected: `selected` when it is enabled, else the first enabled
    /// visible item (cmdk never rests on a disabled item).
    pub fn effective_selected(&self, visible: &[&CommandItem]) -> Option<usize> {
        let enabled = |i: usize| visible.get(i).is_some_and(|it| !it.disabled);
        if enabled(self.selected) { Some(self.selected) } else { (0..visible.len()).find(|i| enabled(*i)) }
    }

    /// The key of the selected row in the list keyed `list_key`, for
    /// [`rune::Tx::scroll_into_view`] after a key moves the selection: the list is virtual, so
    /// `reveal_selected` cannot reach rows that are not built.
    pub fn selected_row_key(&self, list_key: &str, items: &[CommandItem]) -> Option<String> {
        let visible = self.visible(items);
        self.effective_selected(&visible).map(|i| format!("{list_key}-{}", visible[i].id))
    }

    /// Arrow keys move the selection over enabled items (stopping at the ends unless `loop_`);
    /// Enter returns the selected id.
    pub fn key(&mut self, key: &Key, items: &[CommandItem]) -> Option<String> {
        let visible = self.visible(items);
        let n = visible.len();
        let enabled = |i: usize| visible.get(i).is_some_and(|it| !it.disabled);
        let Some(start) = self.effective_selected(&visible) else {
            self.selected = 0;
            return None;
        };
        self.selected = start;
        if let Key::Enter = key {
            return Some(visible[start].id.clone());
        }
        let step = |from: usize, forward: bool| -> usize {
            let mut i = from;
            for _ in 0..n {
                i = if forward && i + 1 < n {
                    i + 1
                } else if !forward && i > 0 {
                    i - 1
                } else if self.loop_ {
                    if forward { 0 } else { n - 1 }
                } else {
                    return from;
                };
                if enabled(i) {
                    return i;
                }
            }
            from
        };
        match key {
            Key::Down => self.selected = step(self.selected, true),
            Key::Up => self.selected = step(self.selected, false),
            Key::Home => self.selected = (0..n).find(|i| enabled(*i)).unwrap_or(0),
            Key::End => self.selected = (0..n).rev().find(|i| enabled(*i)).unwrap_or(0),
            _ => {}
        }
        None
    }
}

/// `CommandInput`: an `h 36 px 12 gap 8` search row with a bottom separator. Editing the search
/// moves the selection to the top match ([`CommandState::query_changed`]).
pub fn command_input<S: 'static>(
    key: &str,
    placeholder: &str,
    state: &CommandState,
    access: fn(&mut S) -> &mut CommandState,
    p: &Pal,
    t: &Type,
) -> El {
    row()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .h(36.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(icon(&aiden_icons::lucide::SEARCH, 16.0).color(p.text3))
        .child(
            text_input(&state.query, t.regular)
                .key(key.to_owned())
                .role("combobox")
                .label(placeholder.to_owned())
                .single_line()
                .placeholder(placeholder.to_owned(), p.text2)
                .caret(p.text, p.list_selection)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .on_edit(edit_access(move |s: &mut S| &mut access(s).query))
                .on_input_change(move |s: &mut S, _| access(s).query_changed()),
        )
}

/// `CommandList`'s height: `min(300px, 100vh - 9rem)`.
pub fn command_list_height(viewport_h: f32) -> f32 {
    300.0_f32.min(viewport_h - 144.0).max(0.0)
}

/// What a command row does: `select(id)` on press, `hover(index)` as the pointer moves over it
/// (cmdk selects the item under the pointer).
pub struct CommandHandlers<S> {
    pub select: super::SelectHandler<S>,
    pub hover: super::IndexHandler<S>,
}

/// The estimated height of a command row (`py 6` around a 20 pt line) before it is measured.
pub const COMMAND_ROW_ESTIMATE: f32 = 32.0;

/// Pins a closure to the key signature [`El::virtual_rows`] needs (the borrow tied to the state).
pub fn row_key_fn<S, F: for<'a> Fn(&'a S, usize) -> Cow<'a, str>>(f: F) -> F {
    f
}

/// One built row of a command list: a group heading or an item.
enum ListRow {
    Heading(String),
    Item { index: usize, id: String, label: String, disabled: bool, on: bool },
}

/// `CommandList` with `CommandEmpty`: a `p 4` list of fixed height ([`command_list_height`])
/// that scrolls; group headings `px 8 pt 8 pb 4 small-strong tertiary`; items `px 8 py 6
/// radius 8 gap 8`, selected → `list-selection` with primary ink, disabled .45; the empty state
/// `px 12 py 24` centred small tertiary. Rows are virtual (palettes and pickers hold thousands):
/// only the mounted window is built, so a selection-moving key handler reveals its row with
/// [`rune::Tx::scroll_into_view`] on [`CommandState::selected_row_key`].
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn command_list<S: 'static>(
    key: &str,
    state: &CommandState,
    items: &[CommandItem],
    empty: &str,
    viewport_h: f32,
    handlers: &CommandHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let visible = state.visible(items);
    let list = col()
        .key(key.to_owned())
        .role("listbox")
        .h(command_list_height(viewport_h))
        .padding(4.0)
        .scroll(ScrollSpec::default());
    if visible.is_empty() {
        return list.child(
            row()
                .w_full()
                .justify_center()
                .px(12.0)
                .py(24.0)
                .child(text(empty.to_owned()).font(t.small).color(p.text3)),
        );
    }
    let selected = state.effective_selected(&visible);
    let mut rows = Vec::with_capacity(visible.len() + 4);
    let mut group: Option<&str> = None;
    for (i, it) in visible.iter().enumerate() {
        if it.group.as_deref() != group {
            group = it.group.as_deref();
            if let Some(g) = group {
                rows.push(ListRow::Heading(g.to_owned()));
            }
        }
        rows.push(ListRow::Item {
            index: i,
            id: it.id.clone(),
            label: it.label.clone(),
            disabled: it.disabled,
            on: selected == Some(i),
        });
    }
    let count = rows.len();
    let rows = Rc::new(rows);
    let (key_rows, prefix) = (rows.clone(), key.to_owned());
    let row_key = row_key_fn(move |_: &S, i: usize| {
        Cow::Owned(match &key_rows[i] {
            ListRow::Heading(g) => format!("{prefix}-group-{g}"),
            ListRow::Item { id, .. } => format!("{prefix}-{id}"),
        })
    });
    let (select, hover, prefix, p, t) = (handlers.select.clone(), handlers.hover.clone(), key.to_owned(), *p, *t);
    let build = move |_: &S, i: usize| -> El {
        match &rows[i] {
            ListRow::Heading(g) => text(g.clone()).font(t.small_strong).color(p.text3).px(8.0).pt(8.0).pb(4.0),
            ListRow::Item { index, id, label, disabled, on } => {
                let mut item = row()
                    .key(format!("{prefix}-{id}"))
                    .role("option")
                    .label(label.clone())
                    .focus_selected(*on)
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.menu)
                    .fill(if *on { p.list_selection } else { crate::pal::CLEAR })
                    .child(text(label.clone()).font(t.regular).color(p.text));
                if *disabled {
                    item = item.opacity(DISABLED_OPACITY).disabled(true);
                } else {
                    let (select, hover, id, index) = (select.clone(), hover.clone(), id.clone(), *index);
                    item = item
                        .on_press(move |s: &mut S, tx: &mut rune::Tx| select(s, &id, tx))
                        .on_hover(move |s: &mut S| hover(s, index));
                }
                item
            }
        }
    };
    list.child(col().key(format!("{key}-rows")).w_full().growth(GrowthSpec::default()).virtual_rows(
        count,
        COMMAND_ROW_ESTIMATE,
        row_key,
        build,
    ))
}
