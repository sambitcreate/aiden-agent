//! The palette's popover: mode header, search field, mode tabs and the result list.

use aiden_shared::text_match::{MatchRange, byte_range};
use aiden_ui::components::overlay::{DialogLayer, PopupMotion, popup_motion};
use rune::{El, KeyEvent, LiveRegion, TextHighlight, Tx, col, el, row, text, text_input};

use super::*;
use crate::hosts::kit;

/// `ProviderIcon` at 16 (`size-4 text-secondary`): the logo the slug names, a custom
/// connection's own picture (`data-provider-icon="custom"`), else the label's initial.
fn item_icon(item: &PaletteItem, p: &aiden_ui::Pal) -> Option<El> {
    let tag = item.icon_tag.as_deref()?;
    let mark = if tag == "custom" { None } else { aiden_ui::components::marks::provider_icon(tag, 16.0, p) };
    let mark = mark.unwrap_or_else(|| {
        let initial: String = item.label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        el().size(16.0, 16.0)
            .radius(16.0 * 0.28)
            .fill(p.control)
            .items_center()
            .justify_center()
            .child(text(initial).font(rune::TextStyle::new(16.0 * 0.62, 600.0)).color(p.text2))
    });
    Some(
        row()
            .key(format!("palette-icon-{}-{tag}", item.id))
            .size(16.0, 16.0)
            .items_center()
            .justify_center()
            .a11y_hidden()
            .child(mark),
    )
}

/// Renders the Command+K palette (`AppCommandPalette`) when open: a `min(92vw, 640)` popover
/// at 16 % of the window height with the modal shadow, a 40 pt mode header, the 44 pt search,
/// and a 320 pt list (`p 8`) of 44 pt rows whose selection fills with `control`.
pub fn view(s: &App) -> Option<El> {
    use aiden_theme::generated::RADII;
    let state = s.command_palette.as_ref()?;
    let (p, t, m) = kit(s);
    let viewport = s.viewport();
    let look = aiden_shell::look::Look::of(
        s.shell.appearance.as_ref(),
        s.shell.dark,
        s.shell.host,
        s.shell.translucent_sidebar,
        m.reduced,
    );
    let listing = items_listing(s, state);
    let items = listing.items;
    let status_message = listing.status_message;
    let item_ranges = listing.ranges;
    let item_aria_labels = listing.aria_labels;
    let selected_id = resolved_selected_id(&items, state.selected_id.as_deref());
    let option_key = |id: &str| format!("palette-opt-{id}");

    let mut header = row().h(40.0).px(12.0).items_center();
    header = if state.mode == PaletteMode::Root {
        header.child(
            row()
                .mr(8.0)
                .size(24.0, 24.0)
                .radius(RADII.menu)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(rune::icon(&aiden_icons::lucide::KEYBOARD, 14.0).color(p.text2)),
        )
    } else {
        header.child(
            aiden_ui::components::button::Button::new("command-palette-back", "")
                .aria_label("Back to commands")
                .icon(&aiden_icons::lucide::ARROW_LEFT)
                .icon_only()
                .variant(aiden_ui::components::button::Variant::Transparent)
                .size(aiden_ui::components::button::Size::Small)
                .tint(p.text2)
                .on_press(|app: &mut App, tx: &mut Tx| back_to_root(app, tx))
                .build(&p, &t),
        )
    };
    let workspace_label = if state.mode == PaletteMode::Chats {
        "All workspaces"
    } else if crate::workspaces::effective_composer_workspace_id(s).is_some() {
        "Active workspace"
    } else {
        "Aiden"
    };
    header = header
        .child(text(mode_label(state.mode)).font(t.small_strong_plain).color(p.text2))
        .child(text("/").font(t.regular).color(p.text3).mx(8.0))
        .child(text(workspace_label).font(t.small).color(p.text3).truncate())
        .child(row().grow(1.0))
        .child(aiden_ui::components::text::kbd("Esc", &p, &t));

    let mut input = text_input(&state.query, t.regular)
        .key(PALETTE_INPUT_KEY)
        .role("combobox")
        .label(state.mode.combobox_label())
        .single_line()
        .placeholder(state.mode.placeholder(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(|app: &mut App| &mut app.command_palette.get_or_insert_with(PaletteState::default).query)
        .on_input_change(|app: &mut App, _tx: &mut Tx| {
            // cmdk moves the selection to the top match when the search changes.
            // A new query starts from one chat page again (`useListLimit`'s reset key).
            if let Some(pal) = &mut app.command_palette {
                pal.selected_id = None;
                pal.chats_page_limit = CHAT_PAGE_SIZE;
            }
        })
        .on_focus_change(|app: &mut App, on: bool, _tx: &mut Tx| {
            if let Some(pal) = &mut app.command_palette {
                pal.query_focused = on;
            }
        })
        // cmdk listens on the input: arrows, Enter and Escape act on the list.
        .on_input_key(|app: &mut App, ev: &KeyEvent, tx: &mut Tx| handle_key(app, ev, tx));
    if let Some(id) = &selected_id {
        input = input.active_descendant(option_key(id));
    }
    let search = row()
        .h(44.0)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .child(rune::icon(&aiden_icons::lucide::SEARCH, 16.0).color(p.text3))
        .child(input);

    let mut list = col()
        .key(PALETTE_LIST_KEY)
        .role("listbox")
        .w_full()
        .h(320.0_f32.min(viewport.1 - 192.0 - tabs::STRIP_HEIGHT).max(0.0))
        .padding(8.0)
        .scroll(rune::ScrollSpec::default());
    if items.is_empty() && status_message.is_none() && !snippets::pending(state) {
        let what = if state.mode == PaletteMode::Workspaces { "workspaces" } else { mode_label(state.mode) };
        list = list.child(
            col()
                .w_full()
                .items_center()
                .px(12.0)
                .py(24.0)
                .child(rune::icon(&aiden_icons::lucide::SEARCH, 20.0).color(p.text3).mb(8.0))
                .child(
                    text(format!("No {} match “{}”.", what.to_lowercase(), aiden_shared::js::trim(&state.query.text)))
                        .font(t.small)
                        .color(p.text3),
                ),
        );
    }
    if let Some(msg) = status_message {
        if state.mode == PaletteMode::Chats
            && aiden_shared::deep_link::parse_chat_deep_link(state.query.text.trim()).is_some()
        {
            list = list.child(
                row()
                    .key("chat-deep-link-missing")
                    .role("status")
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .px(12.0)
                    .py(12.0)
                    .child(rune::icon(&aiden_icons::lucide::CIRCLE_ALERT, 16.0).color(p.text3).a11y_hidden())
                    .child(text(msg).font(t.small).color(p.text2).min_w(0.0).wrap()),
            );
        } else {
            list = list.child(text(msg).role("status").font(t.small).color(p.text2).px(12.0).py(12.0).wrap());
        }
    }
    for item in &items {
        let is_selected = selected_id.as_deref() == Some(item.id.as_str());
        let id = item.id.clone();
        let status = item.chat_mark.and_then(|mark| {
            let key = format!("palette-{}", item.id);
            let time = s.shell.mark_time;
            aiden_shell::status::chat_row_status(&key, mark.state, mark.unread, mark.failed, time, &look)
        });
        let (status, status_labels) = status.unzip();
        let accessible_label = item_aria_labels.get(&item.id).cloned().unwrap_or_else(|| {
            let mut name = item.label.clone();
            for part in
                item.workspace_name.iter().chain(item.secondary.iter()).chain(item.detail.as_ref().map(|d| &d.text))
            {
                name = format!("{name} {part}");
            }
            for part in status_labels.iter().flatten() {
                name = format!("{name}, {part}");
            }
            name
        });
        let mut r = row()
            .key(option_key(&item.id))
            .role("option")
            .label(accessible_label)
            .focus_selected(is_selected)
            .w_full()
            .min_h(44.0)
            .items_center()
            .gap(8.0)
            .px(12.0)
            .radius(RADII.menu)
            .fill(if is_selected { p.control } else { aiden_ui::pal::CLEAR });
        if item.disabled {
            r = r.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
        } else {
            let hover_id = id.clone();
            // cmdk selects on pointer move, so rows scrolling under a resting pointer don't steal
            // the keyboard selection.
            r = r.on_press(move |app: &mut App, tx: &mut Tx| activate_id(app, &id, tx)).on_pointer_move(
                move |app: &mut App, _| {
                    if let Some(pal) = &mut app.command_palette
                        && pal.selected_id.as_deref() != Some(hover_id.as_str())
                    {
                        pal.selected_id = Some(hover_id.clone());
                    }
                },
            );
        }
        if item.current {
            r = r.current(rune::Current::True);
        }
        if item.gap_before {
            r = r.mt(4.0);
        }
        if item.gap_after {
            r = r.mb(4.0);
        }
        if let Some(icon) = item_icon(item, &p) {
            r = r.child(icon);
        } else if let Some(glyph) = item.glyph {
            r = r.child(rune::icon(glyph, 16.0).color(p.text2).a11y_hidden());
        }
        let marked = |shown: &str, font: rune::TextStyle, ink: rune::Color, ranges: &[MatchRange]| {
            ranges.iter().fold(text(shown.to_owned()).font(font).color(ink).min_w(0.0).truncate(), |line, range| {
                line.text_highlight(
                    TextHighlight::new(byte_range(shown, range), aiden_ui::pal::CLEAR).color(p.match_text),
                )
            })
        };
        let title_ranges = item_ranges.get(&item.id).map(Vec::as_slice).unwrap_or_default();
        let label_el = marked(&item.label, t.regular, p.text, title_ranges);
        let title_row = match &item.workspace_name {
            Some(ws_name) => row()
                .items_baseline()
                .gap(8.0)
                .min_w(0.0)
                .child(label_el)
                .child(text(ws_name.clone()).font(t.small).color(p.text3).min_w(0.0).truncate()),
            None => label_el,
        };
        r = r.child(match &item.detail {
            None => title_row.grow(1.0),
            Some(detail) => col().grow(1.0).min_w(0.0).py(6.0).child(title_row).child(
                marked(&detail.text, t.small, p.text3, &detail.ranges).key(format!("palette-snippet-{}", item.id)),
            ),
        });
        if let Some(sec) = &item.secondary {
            r = r.child(text(sec.clone()).font(t.small).color(p.text3).min_w(0.0).truncate());
        }
        if let Some(status) = status {
            r = r.child(status);
        }
        if let Some(key) = &item.shortcut {
            r = r.child(aiden_ui::components::text::kbd(key.clone(), &p, &t));
        }
        if item.chevron {
            r = r.child(rune::icon(&aiden_icons::lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden());
        }
        // The current workspace says "current" in words.
        if item.current && state.mode != PaletteMode::Workspaces {
            r = r.child(rune::icon(&aiden_icons::lucide::CHECK, 16.0).color(p.accent_text).a11y_hidden());
        }
        list = list.child(r);
    }

    let live_region = text(state.announcement.clone())
        .key(PALETTE_LIVE_KEY)
        .live_region(LiveRegion::Polite)
        .size(0.0, 0.0)
        .opacity(0.0);

    let mut content = col()
        .key(PALETTE_CONTENT_KEY)
        .role("dialog")
        .label(mode_label(state.mode))
        .w((viewport.0 * 0.92).min(640.0))
        .min_h(420.0)
        .radius(RADII.dialog)
        .fill(p.popover)
        .modal_tx(true, |app: &mut App, tx: &mut Tx| close(app, tx));
    for shadow in DialogLayer::Modal.elevation(&p) {
        content = content.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    // The corners clip inside the surface: Rune clips an element's own shadow with it.
    let mut body = col()
        .w_full()
        .clip_rounded(RADII.dialog)
        .child(live_region)
        .child(header)
        .child(search)
        .child(tabs::strip(s, state.mode, &p, &t))
        .child(list);
    if state.mode == PaletteMode::Workspaces {
        body = body.child(
            text("⌥↵ in a new worktree")
                .key(NEW_CHAT_IN_FOOTER_KEY)
                .font(t.mini)
                .color(p.text3)
                .px(20.0)
                .pt(4.0)
                .pb(12.0),
        );
    }
    Some(
        popup_motion(
            col()
                .key("command-palette-overlay")
                .absolute(0.0, 0.0)
                .size(viewport.0, viewport.1)
                .fill(aiden_ui::pal::CLEAR)
                .items_center()
                .pt(viewport.1 * 0.16),
            PopupMotion::Dialog,
            &m,
        )
        .child(content.child(body)),
    )
}
