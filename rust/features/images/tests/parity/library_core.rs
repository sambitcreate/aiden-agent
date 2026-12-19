//! port-of: renderer/images/library-core.test.ts

use std::collections::BTreeSet;

use aiden_create_images::ipc_types::{GalleryItem, SAVE_ALL_MAX_IMAGES};
use aiden_create_images::port::ImageModelOption;
use aiden_feature_images::core::library::{
    DELETED_WORKFLOWS_FACET, FacetOption, GridKey, LibraryFilters, LibrarySort, SaveAllSelection, TileRect,
    filter_library, grid_move, library_facets, save_all_selection, section_by_day, summarize_workflow_images,
    tile_label, workflow_available,
};
use pretty_assertions::assert_eq;

use crate::support::{gallery_item, model_option};

fn item(seed: &str, created_at: i64) -> GalleryItem {
    GalleryItem {
        workflow_id: "wf-a".to_owned(),
        workflow_title: Some("Posters".to_owned()),
        node_title: Some("Generate Image".to_owned()),
        model: "google/flash-image".to_owned(),
        created_at,
        ..gallery_item(seed)
    }
}

fn library() -> [GalleryItem; 4] {
    let prompt = |text: &str| Some(text.to_owned());
    let shots = |item| GalleryItem {
        workflow_id: "wf-b".to_owned(),
        workflow_title: Some("Product shots".to_owned()),
        model: "black-forest/flux".to_owned(),
        ..item
    };
    [
        GalleryItem { prompt: prompt("A LIGHTHOUSE at dusk, oil painting"), ..item("a", 500) },
        GalleryItem { node_title: Some("Hero".to_owned()), prompt: prompt("white sneaker"), ..shots(item("b", 400)) },
        GalleryItem {
            workflow_id: "wf-gone".to_owned(),
            workflow_title: None,
            node_title: None,
            prompt: prompt("lighthouse in fog"),
            ..item("c", 300)
        },
        shots(item("d", 200)),
    ]
}

fn models() -> [ImageModelOption; 1] {
    [model_option("google/flash-image", "Nano Banana 2")]
}

fn ids<'a>(items: impl IntoIterator<Item = &'a GalleryItem>) -> String {
    items.into_iter().filter_map(|item| item.asset_id.chars().next()).collect()
}

fn search(query: &str) -> LibraryFilters {
    LibraryFilters { query: query.to_owned(), ..LibraryFilters::default() }
}

fn workflow(key: &str) -> LibraryFilters {
    LibraryFilters { workflow: Some(key.to_owned()), ..LibraryFilters::default() }
}

fn filtered(filters: &LibraryFilters) -> String {
    ids(filter_library(&library(), filters, &[]))
}

/// ts: search is case-insensitive across prompt, model name, workflow title and node title, with every term required
#[test]
fn search_requires_every_term() {
    assert_eq!(filtered(&search("lighthouse")), "ac");
    assert_eq!(filtered(&search("  Dusk   lighthouse ")), "a");
    assert_eq!(filtered(&search("product")), "bd");
    assert_eq!(filtered(&search("hero")), "b");
    assert_eq!(filtered(&search("FLUX")), "bd");
    // The configured display name finds a model as well as its id.
    assert_eq!(ids(filter_library(&library(), &search("nano banana"), &models())), "ac");
    assert_eq!(filtered(&search("nano banana")), "");
    // A term never spans two fields: "painting" ends the prompt and "Posters" is the workflow title.
    assert_eq!(filtered(&search("painting posters")), "a");
    assert_eq!(filtered(&search("paintingposters")), "");
}

/// ts: workflow and model filters combine with the search, and images of deleted workflows share one choice
#[test]
fn filters_combine_with_the_search() {
    assert_eq!(filtered(&workflow("wf-b")), "bd");
    assert_eq!(filtered(&workflow(DELETED_WORKFLOWS_FACET)), "c");
    let model = |key: &str| Some(key.to_owned());
    let flash = LibraryFilters { model: model("openrouter::google/flash-image"), ..LibraryFilters::default() };
    assert_eq!(filtered(&flash), "ac");
    assert_eq!(filtered(&LibraryFilters { query: "sneaker".to_owned(), ..workflow("wf-b") }), "b");
    let neither = LibraryFilters { model: model("openrouter::black-forest/flux"), ..workflow("wf-a") };
    assert_eq!(filtered(&neither), "");
}

/// ts: sorting puts the newest or the oldest first and keeps the gallery's order for ties
#[test]
fn sorting_keeps_the_gallerys_order_for_ties() {
    let oldest = LibraryFilters { sort: LibrarySort::Oldest, ..LibraryFilters::default() };
    let [a, b, c, d] = library();
    let shuffled = [c, a, d, b];
    assert_eq!(ids(filter_library(&shuffled, &LibraryFilters::default(), &[])), "abcd");
    assert_eq!(ids(filter_library(&shuffled, &oldest, &[])), "dcba");
    assert_eq!(ids(filter_library(&[item("x", 9), item("y", 9)], &oldest, &[])), "xy");
}

fn counts(options: &[FacetOption]) -> Vec<(&str, usize)> {
    options.iter().map(|option| (option.label.as_str(), option.count)).collect()
}

/// ts: facet counts follow the search and the other facet, most images first
#[test]
fn facet_counts_follow_the_search_and_the_other_facet() {
    let all = library_facets(&library(), &LibraryFilters::default(), &models());
    assert_eq!(counts(&all.workflows), [("Product shots", 2), ("Deleted workflows", 1), ("Posters", 1)]);
    assert_eq!(counts(&all.models), [("black-forest/flux", 2), ("Nano Banana 2", 2)]);
    assert_eq!(all.workflow_total, 4);

    // Choosing a workflow narrows the model counts but not the workflow choices themselves.
    let picked = library_facets(&library(), &workflow("wf-b"), &models());
    assert_eq!(counts(&picked.models), [("black-forest/flux", 2)]);
    assert_eq!(picked.workflows.len(), 3);
    assert_eq!(picked.model_total, 2);

    let searched = library_facets(&library(), &search("lighthouse"), &models());
    let keys: Vec<_> = searched.workflows.iter().map(|option| (option.key.as_str(), option.count)).collect();
    assert_eq!(keys, [(DELETED_WORKFLOWS_FACET, 1), ("wf-a", 1)]);
    assert_eq!(searched.workflow_total, 2);
}

/// ts: day sections read Today, Yesterday, then the date, by local calendar day, and keep each image's list position
#[test]
fn day_sections_follow_local_calendar_days() {
    const HOUR: i64 = 3_600_000;
    // Five hours behind UTC, so a late evening is already the next day there.
    const OFFSET: i64 = -5 * HOUR;
    let local = |year, month, day, hour, minute| {
        let date = time::Date::from_calendar_date(year, month, day).expect("a date");
        let utc = date.with_hms(hour, minute, 0).expect("a time").assume_utc().unix_timestamp() * 1_000;
        utc - OFFSET
    };
    use time::Month::October;
    let now = local(2026, October, 31, 9, 0);
    let items = [
        item("a", local(2026, October, 31, 0, 5)),
        item("b", local(2026, October, 30, 23, 55)),
        item("c", local(2026, October, 30, 0, 1)),
        item("d", local(2026, October, 2, 12, 0)),
        item("e", local(2025, October, 2, 12, 0)),
    ];
    let sorted: Vec<&GalleryItem> = items.iter().collect();
    let year = |at: i64| {
        let local = time::OffsetDateTime::from_unix_timestamp((at + OFFSET) / 1_000).expect("a time");
        format!("date {}", local.year())
    };
    let sections = section_by_day(&sorted, now, |_| OFFSET, year);
    let read: Vec<_> = sections
        .iter()
        .map(|section| (section.label.as_str(), ids(section.entries.iter().map(|entry| entry.item))))
        .collect();
    let expected = [("Today", "a"), ("Yesterday", "bc"), ("date 2026", "d"), ("date 2025", "e")];
    assert_eq!(read, expected.map(|(label, ids)| (label, ids.to_owned())));
    for entry in sections.iter().flat_map(|section| &section.entries) {
        assert_eq!(sorted[entry.index], entry.item);
    }
    // Oldest first keeps the same days, in the other order.
    let reversed: Vec<&GalleryItem> = items.iter().rev().collect();
    let labels: Vec<_> = section_by_day(&reversed, now, |_| OFFSET, |_| "date".to_owned())
        .into_iter()
        .map(|section| section.label)
        .collect();
    assert_eq!(labels, ["date", "date", "Yesterday", "Today"]);
}

/// ts: Save All sends at most the cap, in the order shown, and says when more exist
#[test]
fn save_all_sends_at_most_the_cap() {
    let library = library();
    let few = save_all_selection(&library.iter().collect::<Vec<_>>());
    let asset_ids = library.iter().map(|item| item.asset_id.clone()).collect();
    assert_eq!(few, SaveAllSelection { asset_ids, total: 4, capped: false });
    let many: Vec<_> = (0..SAVE_ALL_MAX_IMAGES + 5)
        .map(|index| GalleryItem { asset_id: format!("{index:064x}"), ..item("a", 1) })
        .collect();
    let capped = save_all_selection(&many.iter().collect::<Vec<_>>());
    assert_eq!(capped.asset_ids.len(), SAVE_ALL_MAX_IMAGES);
    assert_eq!(capped.asset_ids[0], many[0].asset_id);
    assert_eq!(capped.total, SAVE_ALL_MAX_IMAGES + 5);
    assert!(capped.capped);
}

/// ts: a tile's name gives its place, its workflow and a shortened prompt
#[test]
fn a_tiles_name_gives_its_place() {
    let [a, _, c, d] = library();
    assert_eq!(tile_label(&a, 0, 4), "Image 1 of 4, Posters: A LIGHTHOUSE at dusk, oil painting");
    assert_eq!(tile_label(&d, 3, 4), "Image 4 of 4, Product shots");
    assert_eq!(tile_label(&c, 2, 4), "Image 3 of 4, Deleted workflow: lighthouse in fog");
    let long = GalleryItem { prompt: Some(format!("{}\n\nend", "word ".repeat(40))), ..item("z", 1) };
    let label = tile_label(&long, 0, 1);
    assert!(label.ends_with('…'));
    assert!(!label.contains('\n'));
}

/// ts: arrow keys step through the list and move by row to the tile closest in column, crossing sections
#[test]
fn arrow_keys_move_by_row_and_column() {
    // Two sections: a full row of three, a row of one, then (after a heading) a row of two.
    let grid = [(0.0, 0.0), (110.0, 0.0), (220.0, 0.0), (0.0, 110.0), (0.0, 260.0), (110.0, 260.0)]
        .map(|(left, top)| TileRect { left, top, width: 100.0, height: 100.0 });
    for (from, key, to) in [
        (1, GridKey::Right, 2),
        (2, GridKey::Right, 3),
        (5, GridKey::Right, 5),
        (0, GridKey::Left, 0),
        (1, GridKey::Down, 3),
        (3, GridKey::Down, 4),
        (5, GridKey::Up, 3),
        (3, GridKey::Up, 0),
        (2, GridKey::Up, 2),
        (4, GridKey::Down, 4),
        (3, GridKey::Home, 0),
        (0, GridKey::End, 5),
    ] {
        assert_eq!(grid_move(&grid, from, key), Some(to), "{key:?} from {from}");
    }
    assert_eq!(grid_move(&[], 0, GridKey::End), None);
}

/// ts: each workflow's summary is its newest image and its image count
#[test]
fn each_workflows_summary_is_its_newest_image() {
    let [a, b, _, d] = library();
    let summaries = summarize_workflow_images([&d, &b, &a]);
    assert_eq!(summaries["wf-b"].latest.asset_id, b.asset_id);
    assert_eq!(summaries["wf-b"].count, 2);
    assert_eq!(summaries["wf-a"].count, 1);
    assert!(!summaries.contains_key("wf-none"));
}

/// ts: Open Workflow is available only for a workflow that still exists
#[test]
fn open_workflow_needs_a_live_workflow() {
    let [a, _, gone, _] = library();
    let live = |id: &str| BTreeSet::from([id.to_owned()]);
    assert!(workflow_available(&a, None));
    assert!(workflow_available(&a, Some(&live("wf-a"))));
    assert!(!workflow_available(&a, Some(&live("wf-b"))));
    assert!(!workflow_available(&gone, None));
}
