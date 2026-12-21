//! All Images: every workflow's images in day sections, with search, filters, a sort and Save All
//! for what is shown (`image-library.tsx`, `library-grid.tsx`, `library-toolbar.tsx`).

use aiden_create_images::ipc_types::{GALLERY_MAX_ITEMS, SAVE_ALL_MAX_IMAGES};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::Variant;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::text::empty_state;
use rune::{El, Key, KeyEvent, LiveRegion, ScrollSpec, Tx, col, el, row, text};

use super::home::saved_footer;
use super::picture::{Thumb, with_menu};
use super::{Field, FieldKind, Finish as _, date, secondary, small};
use crate::core::gallery::{grouped, image_count_label};
use crate::core::library::{GridKey, LibraryDaySection, save_all_selection, section_by_day, tile_label};
use crate::host::{ImagesHost, Look, act};
use crate::state::ImagesUi;
use crate::state::gallery::GalleryStatus;
use crate::state::home::{Home, LIBRARY_PAGE_SIZE, LIBRARY_TILE_GAP, LIBRARY_TILE_MIN, list_signature, tile_key};
use crate::state::menu::{FilterKind, MenuKind};

pub const SEARCH_KEY: &str = "images-search";
pub const SAVE_ALL_KEY: &str = "images-save-all";

pub const fn filter_key(kind: FilterKind) -> &'static str {
    match kind {
        FilterKind::Workflow => "images-filter-workflow",
        FilterKind::Model => "images-filter-model",
        FilterKind::Sort => "images-filter-sort",
    }
}

fn search_text(ui: &mut ImagesUi) -> &mut rune::TextEdit {
    let ImagesUi { home, spare, .. } = ui;
    home.as_mut().map_or(spare, |home| &mut home.library.search)
}

/// Squares where the first images will be.
pub(crate) fn placeholders(look: &Look, grid: El) -> El {
    let square = || el().aspect_ratio(1.0).radius(RADII.control).fill(look.p.control);
    grid.a11y_hidden().children((0..6).map(|_| square()))
}

fn tiles() -> El {
    el().w_full().auto_fill_columns(LIBRARY_TILE_MIN).gap(LIBRARY_TILE_GAP)
}

pub fn view<H: ImagesHost>(h: &H, home: &Home) -> El {
    let look = h.images_look();
    let Look { p, t, .. } = look;
    let items = &home.gallery.items;
    let folder = &home.gallery.save_folder_label;
    let mut page = col().w_full().grow(1.0).min_h(0.0);
    if items.is_empty() {
        let body = match home.gallery.status {
            GalleryStatus::Loading => col()
                .w_full()
                .gap(12.0)
                .padding(16.0)
                .child(secondary("Loading images…", &p, &t))
                .child(placeholders(&look, tiles())),
            GalleryStatus::Error => empty_state(
                "Images couldn't be loaded",
                Some("Your images are still saved. Try again in a moment.".to_owned()),
                Some(
                    small::<H>("images-try-again", "Try Again", Variant::Muted, |ui, _| ui.refresh_gallery()).finish(h),
                ),
                false,
                &p,
                &t,
            )
            .role("alert"),
            GalleryStatus::Ready => {
                let saved =
                    if folder.is_empty() { String::new() } else { format!(", and is saved to {folder} automatically") };
                let description = format!("Run any workflow and every image it makes lands here{saved}.");
                empty_state("No images yet", Some(description), None, false, &p, &t)
            }
        };
        let scroll = col().key("images-library-empty").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default());
        page = page.child(scroll.child(body));
    } else {
        page = page.children([toolbar(h, home), results(h, home)]);
    }
    if !folder.is_empty() {
        let newest = if items.len() >= GALLERY_MAX_ITEMS {
            format!(" · Showing the newest {} images", grouped(GALLERY_MAX_ITEMS))
        } else {
            String::new()
        };
        page = page.child(saved_footer(h, format!("Saved to {folder}{newest}"), 16.0, 112.0));
    }
    page
}

fn toolbar<H: ImagesHost>(h: &H, home: &Home) -> El {
    let Look { p, t, .. } = h.images_look();
    let search = Field {
        key: SEARCH_KEY,
        label: "Search images",
        placeholder: "Search prompts, models and workflows",
        kind: FieldKind::Line,
        edit: &home.library.search,
        icon: Some(&lucide::SEARCH),
    }
    .build(
        h,
        search_text,
        |ui, _| ui.search_edited(),
        |field| {
            field.role("searchbox").on_input_key(|h: &mut H, event: &KeyEvent, tx: &mut Tx| {
                event.key == Key::Escape && act(h, tx, |ui, _| ui.clear_search())
            })
        },
    );
    let mut filters =
        row().w_full().flex_wrap().items_center().gap(8.0).child(el().grow(1.0).min_w(192.0).child(search.w_full()));
    for (kind, width) in [(FilterKind::Workflow, 176.0), (FilterKind::Model, 176.0), (FilterKind::Sort, 144.0)] {
        let key = filter_key(kind);
        let value = h.images().filter_options(kind).map(|filter| filter.text().to_owned()).unwrap_or_default();
        let open = h.images().menu.as_ref().is_some_and(|menu| menu.kind == MenuKind::Filter(kind));
        let trigger =
            select_trigger::<H>(key, kind.label(), &value, open, (SelectSize::Default, false), |_| {}, &p, &t)
                .a11y_value(value.clone())
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    act(h, tx, |ui, cx| ui.open_menu(MenuKind::Filter(kind), key, None, cx));
                })
                .role("combobox")
                .on_key(move |h: &mut H, event: &KeyEvent, tx: &mut Tx| {
                    let opens = matches!(event.key, Key::Down | Key::Up);
                    if opens {
                        act(h, tx, |ui, cx| ui.open_menu(MenuKind::Filter(kind), key, None, cx));
                    }
                    opens
                });
        filters = filters.child(trigger.w(width));
    }

    let shown = home.shown();
    let total = home.gallery.items.len();
    let count = if shown.len() == total {
        image_count_label(total)
    } else {
        format!("{} of {}", grouped(shown.len()), image_count_label(total))
    };
    let selection = save_all_selection(&shown);
    let mut status = row().w_full().min_h(28.0).items_center().gap(8.0).child(
        secondary(count, &p, &t)
            .key("images-count")
            .role("status")
            .live_region(LiveRegion::Polite)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );
    if selection.capped {
        let note = format!("Saves the first {SAVE_ALL_MAX_IMAGES} of {}", grouped(selection.total));
        status = status.child(secondary(note, &p, &t).nowrap());
    }
    if !shown.is_empty() {
        let label = if selection.capped {
            format!("Save the first {SAVE_ALL_MAX_IMAGES} of {} images…", selection.total)
        } else {
            format!("Save all {}…", image_count_label(selection.total))
        };
        status = status.child(
            small::<H>(SAVE_ALL_KEY, "Save All…", Variant::Muted, |ui, _| ui.save_shown()).aria_label(label).finish(h),
        );
    }
    col().w_full().gap(8.0).px(16.0).pb(12.0).child(filters).child(status)
}

fn results<H: ImagesHost>(h: &H, home: &Home) -> El {
    let Look { p, t, .. } = h.images_look();
    let shown = home.shown();
    let scroll = col()
        .key("images-library")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .pb(16.0)
        .pt(4.0)
        .scroll(ScrollSpec::default());
    if shown.is_empty() {
        let clear =
            small::<H>("images-clear-filters", "Clear Filters", Variant::Muted, |ui, _| ui.clear_filters()).finish(h);
        return scroll.child(empty_state(
            "No matching images",
            Some("Nothing matches this search and these filters.".to_owned()),
            Some(clear),
            false,
            &p,
            &t,
        ));
    }
    let now = h.images_now();
    let sections = section_by_day(&shown, now, |at| h.images_utc_offset_ms(at), |at| date(h, at));
    let signature = list_signature(&sections, shown.len());
    let visible = home.library.visible_count(shown.len(), &signature);
    let sizes: std::rc::Rc<[usize]> = sections.iter().map(|section| section.entries.len()).collect();
    let mut grid = col()
        .key("images-library-grid")
        .w_full()
        .gap(20.0)
        .on_layout(|h: &mut H, [_, _, width, _]| h.images_parts().0.library_measured(width));
    let mut left = visible;
    for section in &sections {
        if left == 0 {
            break;
        }
        grid = grid.child(day(h, home, section, left, (shown.len(), visible), &sizes));
        left -= section.entries.len().min(left);
    }
    let remaining = shown.len() - visible;
    if remaining > 0 {
        let label =
            format!("Show {} more ({} remaining)", grouped(LIBRARY_PAGE_SIZE.min(remaining)), grouped(remaining));
        let count = shown.len();
        let more = small::<H>("images-show-more", &label, Variant::Muted, move |ui, _| ui.show_more(count, &signature));
        grid = grid.child(row().w_full().justify_center().pt(4.0).child(more.finish(h)));
    }
    scroll.child(grid)
}

/// One day: its heading, its whole count, and the first `limit` of its thumbnails.
fn day<H: ImagesHost>(
    h: &H,
    home: &Home,
    section: &LibraryDaySection<'_>,
    limit: usize,
    (count, visible): (usize, usize),
    sizes: &std::rc::Rc<[usize]>,
) -> El {
    let Look { p, t, .. } = h.images_look();
    let heading = row()
        .items_end()
        .gap(8.0)
        .child(
            text(section.label.clone())
                .key(format!("images-day-{}", section.key))
                .role("heading")
                .level(3)
                .font(t.small_strong)
                .color(p.text2),
        )
        .child(text(image_count_label(section.entries.len())).font(t.small).color(p.text3));
    let active = home.library.focus_index.min(visible.saturating_sub(1));
    let mut list = tiles().role("list");
    for entry in section.entries.iter().take(limit) {
        let (item, index) = (entry.item, entry.index);
        let key = tile_key(&item.asset_id);
        let asset_id = item.asset_id.clone();
        let sizes = std::rc::Rc::clone(sizes);
        let thumb = Thumb {
            key: key.clone(),
            label: tile_label(item, index, count),
            alt: "",
            url: Some(item.thumb_url.as_str()).filter(|url| !url.is_empty()),
            more: 0,
        }
        .build(h, move |ui, cx| ui.view_library(&asset_id, cx))
        // The grid is one Tab stop.
        .tab_index(if index == active { 0 } else { -1 })
        .on_focus_change(move |h: &mut H, focused: bool, _: &mut Tx| {
            if focused {
                h.images_parts().0.tile_focused(index);
            }
        })
        .on_key(move |h: &mut H, event: &KeyEvent, tx: &mut Tx| {
            let mods = event.mods;
            let key = match event.key {
                Key::Left => GridKey::Left,
                Key::Right => GridKey::Right,
                Key::Up => GridKey::Up,
                Key::Down => GridKey::Down,
                Key::Home => GridKey::Home,
                Key::End => GridKey::End,
                _ => return false,
            };
            if mods.cmd || mods.ctrl || mods.alt {
                return false;
            }
            act(h, tx, |ui, _| ui.move_tile(&sizes, visible, index, key));
            true
        });
        let menu = MenuKind::Tile { asset_id: item.asset_id.clone() };
        list = list.child(el().role("listitem").w_full().child(with_menu::<H>(thumb, key, menu)));
    }
    col().role("region").label(section.label.clone()).w_full().gap(8.0).child(heading).child(list)
}
