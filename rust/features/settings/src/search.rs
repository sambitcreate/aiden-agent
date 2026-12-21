//! The setting rows under the sidebar's filtered pages: every row the search matches, grouped by
//! where it lives, reached with ↓ from the search field.

use aiden_settings_core::search_rows::settings_row;
use aiden_settings_core::{
    NARROW_YOUR_SEARCH, SettingsSearchEntry, SettingsSearchIndex, SettingsSearchResults, SettingsSection,
};
use aiden_ui::ShapeExt;
use rune::{El, Key, KeyEvent, Tx, col, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::shell::SEARCH_KEY;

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

/// Keys in the search field once something is typed: ↓ moves into the rows, Enter opens the best
/// one (or the first page when only pages match).
pub(crate) fn search_field_key<H: SettingsHost + 'static>(host: &mut H, event: &KeyEvent, tx: &mut Tx) -> bool {
    let ui = host.settings_ui();
    if !ui.search_focused || ui.search.text.trim().is_empty() || event.mods.cmd || event.mods.ctrl || event.mods.alt {
        return false;
    }
    let index = search_index(host);
    let first = index.search(&host.settings_ui().search.text).first().cloned();
    match (&event.key, first) {
        (Key::Down, Some(entry)) => tx.focus(hit_key(&entry), true),
        (Key::Enter, Some(entry)) => crate::reveal::reveal_row(host, &entry, tx),
        (Key::Enter, None) => {
            let pages = aiden_settings_core::section::available_settings_pages(&host.settings_capabilities());
            let rows = crate::shell::nav_rows(&pages, &host.settings_ui().search.text, host.platform());
            let Some(page) = rows.first() else { return false };
            crate::shell::open_section(host, page.target, tx);
        }
        _ => return false,
    }
    true
}

/// Clears the search and puts the cursor back in its field.
fn clear_search(host: &mut dyn SettingsHost, tx: &mut Tx) {
    host.settings_ui_mut().search.clear();
    tx.focus(input_key(), false);
}

/// The matching rows, or `None` when no row matches.
pub(crate) fn hits<H: SettingsHost + 'static>(results: &SettingsSearchResults<'_>, look: &Look) -> Option<El> {
    if results.is_empty() {
        return None;
    }
    let (p, t) = (&look.p, &look.t);
    let keys: Vec<String> = results.entries().map(hit_key).collect();
    let mut list = col().key(HITS_KEY).role("region").label("Matching settings").w_full().gap(20.0);
    let mut at = 0_usize;
    for group in &results.groups {
        let mut rows = col().w_full().gap(2.0);
        for entry in &group.entries {
            let above = at.checked_sub(1).map_or_else(input_key, |i| keys[i].clone());
            rows = rows.child(hit_row::<H>(entry, above, keys.get(at + 1).cloned(), look));
            at += 1;
        }
        let heading = text(group.breadcrumb.to_owned()).font(t.small_strong).color(p.text3).wrap().px(12.0).mb(8.0);
        list = list.child(col().role("group").label(group.breadcrumb.to_owned()).w_full().child(heading).child(rows));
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
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let target = entry.clone();
    row()
        .key(hit_key(entry))
        .role("button")
        .label(entry.title)
        .description(entry.description)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .items_center()
        .px(12.0)
        .py(6.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .no_focus_ring()
        .child(text(entry.title).font(t.regular).color(p.text).wrap().min_w(0.0))
        .press_on_return()
        .on_press(move |s: &mut H, tx: &mut Tx| crate::reveal::reveal_row(s, &target, tx))
        .on_key(move |s: &mut H, event: &KeyEvent, tx: &mut Tx| {
            match (&event.key, &below) {
                (Key::Up, _) => tx.focus(above.clone(), true),
                (Key::Down, Some(below)) => tx.focus(below.clone(), true),
                (Key::Down, None) => {}
                (Key::Escape, _) => clear_search(s, tx),
                _ => return false,
            }
            true
        })
}
