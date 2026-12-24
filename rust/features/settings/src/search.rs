//! The setting rows under the sidebar's filtered pages: every row the search matches, grouped by
//! where it lives, unified into the sidebar's search keyboard navigation and deduped against
//! matched page/tab/anchor options.

use std::collections::HashSet;

use aiden_settings_core::search_rows::settings_row;
use aiden_settings_core::{
    NARROW_YOUR_SEARCH, SettingsPage, SettingsSearchEntry, SettingsSearchIndex, SettingsSearchResults, SettingsSection,
};
use aiden_ui::ShapeExt;
use rune::{El, Key, KeyEvent, Tx, col, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::shell::{SEARCH_KEY, SidebarSearchOption, search_target_label};

/// The list of matching rows.
pub const HITS_KEY: &str = "settings-row-hits";
pub const NARROW_KEY: &str = "settings-row-hits-narrow";

/// A matching row's key.
pub fn hit_key(entry: &SettingsSearchEntry) -> String {
    format!("settings-hit-{}", entry.id)
}

fn input_key() -> String {
    format!("{SEARCH_KEY}-input")
}

/// Every setting row this host can open, with its keyboard shortcuts. The sidebar and the command
/// palette search the same index; open a result with [`crate::reveal::reveal_row`].
pub fn search_index<H: SettingsHost>(host: &H) -> SettingsSearchIndex {
    let mut index = SettingsSearchIndex::new(&host.settings_capabilities(), host.platform());
    for command in crate::shortcuts::visible_commands(host, "") {
        let group = if command.global { crate::shortcuts::copy::GLOBAL } else { crate::shortcuts::copy::IN_APP };
        let row =
            settings_row(SettingsSection::Shortcut, "", command.title, group, command.description, command.keywords);
        index.push_keyed(&row, crate::shortcuts::row_key(command));
    }
    for entry in crate::shortcuts::visible_built_in_keys(host, "") {
        let group = crate::shortcuts::copy::BUILT_IN_KEYS;
        let row = settings_row(SettingsSection::Shortcut, "", entry.title, group, entry.description, &[]);
        index.push_keyed(&row, crate::shortcuts::built_in_row_key(entry));
    }
    index
}

/// Set of `(section, lowercase label)` already presented in the page/tab/anchor section of the
/// sidebar search list, used to omit exact duplicate row entries (`UI-09`, M5).
pub(crate) fn duplicate_row_keys(
    options: &[SidebarSearchOption],
    pages: &[SettingsPage],
) -> HashSet<(SettingsSection, String)> {
    let mut seen = HashSet::new();
    for opt in options {
        if let Some(page) = pages.iter().find(|p| p.id == opt.page_id) {
            seen.insert((opt.target, search_target_label(page, opt.target).to_lowercase()));
            seen.insert((opt.target, page.title.to_lowercase()));
        }
    }
    seen
}

/// Matching row hits in display order with exact `(section, title)` duplicates of `options` removed.
pub(crate) fn deduped_row_hits(
    results: &SettingsSearchResults<'_>,
    options: &[SidebarSearchOption],
    pages: &[SettingsPage],
) -> Vec<SettingsSearchEntry> {
    if results.is_empty() {
        return Vec::new();
    }
    let seen = duplicate_row_keys(options, pages);
    results.entries().filter(|entry| !seen.contains(&(entry.section, entry.title.to_lowercase()))).cloned().collect()
}

/// Keys in the search field once something is typed:
/// - When page/tab/anchor options match (`UI-09`, #1138), ArrowDown/ArrowUp/Home/End walk the
///   unified sequence `[page/tab/anchor options..., deduped row hits...]`, scroll the active option
///   into view (`scroll_into_view`), and Enter opens either the section or the row hit (`M5`/`M6`).
/// - When only row-level hits match (no page/tab/anchor matches), Down moves focus into the row
///   hits list and Enter jumps to the first matching row.
pub(crate) fn search_field_key<H: SettingsHost + 'static>(host: &mut H, event: &KeyEvent, tx: &mut Tx) -> bool {
    let ui = host.settings_ui();
    if !ui.search_focused || ui.search.text.trim().is_empty() || event.mods.cmd || event.mods.ctrl || event.mods.alt {
        return false;
    }
    let query = ui.search.text.clone();
    let trimmed = query.trim().to_owned();
    let pages = aiden_settings_core::section::available_settings_pages(&host.settings_capabilities());
    let options = crate::shell::sidebar_search_options(&pages, &query, host.platform());
    let index = search_index(host);
    let row_results = index.search(&query);
    if !options.is_empty() {
        let deduped = deduped_row_hits(&row_results, &options, &pages);
        let len = options.len() + deduped.len();
        let cur = if host.settings_ui().search_active_query == trimmed {
            host.settings_ui().search_active_index.min(len - 1)
        } else {
            0
        };
        let key_at = |idx: usize| -> String {
            if idx < options.len() { options[idx].key() } else { hit_key(&deduped[idx - options.len()]) }
        };
        match event.key {
            Key::Down => {
                let next = (cur + 1) % len;
                let ui = host.settings_ui_mut();
                ui.search_active_query = trimmed;
                ui.search_active_index = next;
                tx.scroll_into_view(key_at(next));
                return true;
            }
            Key::Up => {
                let next = (cur + len - 1) % len;
                let ui = host.settings_ui_mut();
                ui.search_active_query = trimmed;
                ui.search_active_index = next;
                tx.scroll_into_view(key_at(next));
                return true;
            }
            Key::Home => {
                let ui = host.settings_ui_mut();
                ui.search_active_query = trimmed;
                ui.search_active_index = 0;
                tx.scroll_into_view(key_at(0));
                return true;
            }
            Key::End => {
                let last = len - 1;
                let ui = host.settings_ui_mut();
                ui.search_active_query = trimmed;
                ui.search_active_index = last;
                tx.scroll_into_view(key_at(last));
                return true;
            }
            Key::Enter => {
                if cur < options.len() {
                    let target = options[cur].target;
                    crate::shell::select_from_sidebar(host, target, tx);
                } else {
                    crate::reveal::reveal_row(host, &deduped[cur - options.len()], tx);
                }
                return true;
            }
            _ => return false,
        }
    }
    let first = row_results.first().cloned();
    match (&event.key, first) {
        (Key::Down, Some(entry)) => {
            let key = hit_key(&entry);
            tx.scroll_into_view(key.clone());
            tx.focus(key, true);
        }
        (Key::Enter, Some(entry)) => crate::reveal::reveal_row(host, &entry, tx),
        _ => return false,
    }
    true
}

/// Clears the search and puts the cursor back in its field.
fn clear_search(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = host.settings_ui_mut();
    ui.search.clear();
    ui.search_active_index = 0;
    ui.search_active_query.clear();
    tx.focus(input_key(), false);
}

/// The matching rows, or `None` when no row remains after deduplication.
///
/// When `unified_listbox` is `Some((base_index, active_index))`, row hits are rendered as
/// `role="option"` entries inside the unified sidebar search listbox so keyboard navigation,
/// `aria-activedescendant`, and hover synchronization span pages, tabs, anchors, and rows.
pub(crate) fn hits<H: SettingsHost + 'static>(
    results: &SettingsSearchResults<'_>,
    skip: &HashSet<(SettingsSection, String)>,
    unified_listbox: Option<(usize, Option<usize>)>,
    look: &Look,
) -> Option<El> {
    if results.is_empty() {
        return None;
    }
    let (p, t) = (&look.p, &look.t);
    let visible_groups: Vec<(&str, Vec<&SettingsSearchEntry>)> = results
        .groups
        .iter()
        .filter_map(|group| {
            let entries: Vec<&SettingsSearchEntry> = group
                .entries
                .iter()
                .copied()
                .filter(|entry| !skip.contains(&(entry.section, entry.title.to_lowercase())))
                .collect();
            (!entries.is_empty()).then_some((group.breadcrumb, entries))
        })
        .collect();
    if visible_groups.is_empty() {
        return None;
    }

    let keys: Vec<String> = visible_groups.iter().flat_map(|(_, es)| es.iter().map(|e| hit_key(e))).collect();
    let mut list = col().key(HITS_KEY).w_full().gap(20.0);
    if unified_listbox.is_none() {
        list = list.role("region").label("Matching settings");
    }
    let mut at = 0_usize;
    for (breadcrumb, entries) in visible_groups {
        let mut rows = col().w_full().gap(2.0);
        for entry in entries {
            let above = at.checked_sub(1).map_or_else(input_key, |i| keys[i].clone());
            let unified_entry = unified_listbox.map(|(base, active)| (base + at, active == Some(base + at)));
            rows = rows.child(hit_row::<H>(entry, above, keys.get(at + 1).cloned(), unified_entry, look));
            at += 1;
        }
        let heading = text(breadcrumb.to_owned()).font(t.small_strong).color(p.text3).wrap().px(12.0).mb(8.0);
        list = list.child(col().role("group").label(breadcrumb.to_owned()).w_full().child(heading).child(rows));
    }
    if results.is_truncated() {
        let hint = text(NARROW_YOUR_SEARCH).font(t.small).color(p.text3).wrap();
        list = list.child(col().key(NARROW_KEY).role("status").w_full().px(12.0).child(hint));
    }
    Some(list)
}

fn hit_row<H: SettingsHost + 'static>(
    entry: &SettingsSearchEntry,
    above: String,
    below: Option<String>,
    unified_entry: Option<(usize, bool)>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let target = entry.clone();
    let is_keyboard_active = unified_entry.is_some_and(|(_, active)| active);
    let mut r = row()
        .key(hit_key(entry))
        .role(if unified_entry.is_some() { "option" } else { "button" })
        .label(entry.title)
        .description(entry.description)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .items_center()
        .px(12.0)
        .py(6.0)
        .button_shape()
        .fill(if is_keyboard_active { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(if is_keyboard_active { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .child(text(entry.title).font(t.regular).color(p.text).wrap().min_w(0.0))
        .press_on_return()
        .on_press(move |s: &mut H, tx: &mut Tx| crate::reveal::reveal_row(s, &target, tx));
    if let Some((unified_idx, active)) = unified_entry {
        r = r.a11y_selected(active).on_hover(move |s: &mut H| {
            let ui = s.settings_ui_mut();
            ui.search_active_query = ui.search.text.trim().to_owned();
            ui.search_active_index = unified_idx;
        });
    } else {
        r = r.on_key(move |s: &mut H, event: &KeyEvent, tx: &mut Tx| {
            match (&event.key, &below) {
                (Key::Up, _) => {
                    tx.scroll_into_view(above.clone());
                    tx.focus(above.clone(), true);
                }
                (Key::Down, Some(below)) => {
                    tx.scroll_into_view(below.clone());
                    tx.focus(below.clone(), true);
                }
                (Key::Down, None) => {}
                (Key::Escape, _) => clear_search(s, tx),
                _ => return false,
            }
            true
        });
    }
    r
}
