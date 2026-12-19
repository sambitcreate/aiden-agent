//! port-of: renderer/images/images-library.test.tsx

use aiden_create_images::ipc_types::{GalleryItem, SAVE_ALL_MAX_IMAGES};
use aiden_create_images::schema::WorkflowSummary;
use aiden_feature_images::core::viewer::reveal_label;
use aiden_feature_images::host::{HomeView, ImagesRoute};
use aiden_feature_images::state::home::{RENAME_INPUT_KEY, card_menu_key, tile_key};
use aiden_feature_images::state::menu::{FilterKind, MENU_KEY};
use aiden_feature_images::views::home::TABS_KEY;
use aiden_feature_images::views::library::{SEARCH_KEY, filter_key};
use aiden_feature_images::views::viewer::VIEWER_KEY;
use aiden_feature_images::views::workflow_grid::{card_key, card_open_key};
use aiden_ui::components::controls::option_key;
use pretty_assertions::assert_eq;

use crate::fake::{
    Fake, H, NOW, back, click, click_named, disabled, fill, has_text, inside, mount, names, press, pump, states,
    text_in,
};
use crate::support::{asset, gallery_item};

const HOUR: i64 = 3_600_000;

/// `at(day, hour)` in October 2026.
fn at(day: i64, hour: i64) -> i64 {
    NOW - (31 - day) * 24 * HOUR - (12 - hour) * HOUR
}

fn item(seed: &str) -> GalleryItem {
    GalleryItem {
        run_id: format!("run-{seed}"),
        workflow_id: "wf-a".to_owned(),
        workflow_title: Some("Posters".to_owned()),
        node_title: Some("Generate Image".to_owned()),
        model: "google/flash-image".to_owned(),
        created_at: at(31, 11),
        ..gallery_item(seed)
    }
}

fn library() -> Vec<GalleryItem> {
    let shots = |item: GalleryItem| GalleryItem {
        workflow_id: "wf-b".to_owned(),
        workflow_title: Some("Product shots".to_owned()),
        model: "black-forest/flux".to_owned(),
        ..item
    };
    vec![
        GalleryItem { prompt: Some("A lighthouse at dusk".to_owned()), ..item("a") },
        GalleryItem {
            created_at: at(31, 10),
            node_title: Some("Hero".to_owned()),
            prompt: Some("white sneaker".to_owned()),
            ..shots(item("b"))
        },
        GalleryItem {
            created_at: at(30, 9),
            workflow_id: "wf-gone".to_owned(),
            workflow_title: None,
            node_title: None,
            prompt: Some("lighthouse in fog".to_owned()),
            ..item("c")
        },
        GalleryItem { created_at: at(20, 9), ..shots(item("d")) },
    ]
}

/// `count` images made a second apart, newest first.
fn many(count: usize) -> Vec<GalleryItem> {
    (0..count)
        .map(|index| GalleryItem {
            asset_id: format!("{index:064x}"),
            created_at: NOW - index as i64 * 1000,
            ..item("a")
        })
        .collect()
}

fn workflow(id: &str, title: &str, updated_at: i64) -> WorkflowSummary {
    WorkflowSummary { id: id.to_owned(), title: title.to_owned(), revision: 1, updated_at }
}

fn with(gallery: Option<Vec<GalleryItem>>) -> H {
    let mut fake = Fake::new();
    fake.gallery = gallery;
    fake.workflows = vec![workflow("wf-a", "Posters", 2), workflow("wf-b", "Product shots", 1)];
    mount(fake, ImagesRoute::Home(HomeView::Images))
}

/// The thumbnails, in order.
fn tiles(h: &H) -> Vec<aiden_rune_test::Node> {
    let prefix = tile_key("");
    let is_tile = |key: &str| key.rsplit('/').next().is_some_and(|key| key.starts_with(&prefix));
    let elements = h.elements().into_iter().filter(|e| e.role == "button" && e.key.as_deref().is_some_and(is_tile));
    elements.map(|info| aiden_rune_test::Node { info }).collect()
}

fn tile_names(h: &H) -> Vec<String> {
    names(&tiles(h), "button")
}

fn headings(h: &H) -> Vec<String> {
    names(&inside(h, "images-library-grid"), "heading")
}

fn count(h: &H) -> String {
    h.by_key("images-count").and_then(|node| node.info.text).expect("the count")
}

fn focused(h: &H) -> String {
    h.focused_node().and_then(|node| node.name().map(str::to_owned)).unwrap_or_default()
}

fn choose(h: &mut H, kind: FilterKind, option: &str) {
    click(h, filter_key(kind));
    click_named(h, "option", option);
    assert!(h.by_key(MENU_KEY).is_none(), "choosing closes the list");
}

fn options_of(h: &mut H, kind: FilterKind) -> Vec<String> {
    click(h, filter_key(kind));
    let options = names(&inside(h, MENU_KEY), "option");
    press(h, "Escape");
    assert!(h.by_key(MENU_KEY).is_none(), "Escape closes the list");
    options
}

/// ts: All Images sections by day, and the search narrows by prompt, title or model until Clear Filters
#[test]
fn all_images_sections_by_day_and_the_search_narrows_by_prompt_title_or_model_until_clear_filters() {
    let mut h = with(Some(library()));
    assert_eq!(headings(&h), ["Today", "Yesterday", "Oct 20, 2026"]);
    assert_eq!(count(&h), "4 images");
    assert!(has_text(&h, "Saved to Pictures › Aiden"));

    assert!(h.by_role("searchbox", "Search images").is_some());
    fill(&mut h, SEARCH_KEY, "LIGHTHOUSE");
    assert_eq!(
        tile_names(&h),
        ["Image 1 of 2, Posters: A lighthouse at dusk", "Image 2 of 2, Deleted workflow: lighthouse in fog"]
    );
    assert_eq!(count(&h), "2 of 4 images");
    fill(&mut h, SEARCH_KEY, "hero");
    assert_eq!(tile_names(&h), ["Image 1 of 1, Product shots: white sneaker"]);

    fill(&mut h, SEARCH_KEY, "nothing like this");
    assert!(tiles(&h).is_empty());
    assert!(has_text(&h, "No matching images"));
    click_named(&mut h, "button", "Clear Filters");
    assert_eq!(tiles(&h).len(), 4);
    assert_eq!(h.state().ui.home.as_ref().expect("the home").library.search.text, "");
}

/// ts: the workflow and model filters show counts that follow each other, and the sort flips the order
#[test]
fn the_workflow_and_model_filters_show_counts_that_follow_each_other_and_the_sort_flips_the_order() {
    let mut h = with(Some(library()));
    assert_eq!(
        options_of(&mut h, FilterKind::Workflow),
        ["All Workflows (4)", "Product shots (2)", "Deleted workflows (1)", "Posters (1)"]
    );
    choose(&mut h, FilterKind::Workflow, "Product shots (2)");
    assert_eq!(tiles(&h).len(), 2);
    assert_eq!(options_of(&mut h, FilterKind::Model), ["All Models (2)", "black-forest/flux (2)"]);

    choose(&mut h, FilterKind::Workflow, "All Workflows (4)");
    choose(&mut h, FilterKind::Model, "google/flash-image (2)");
    assert_eq!(
        tile_names(&h),
        ["Image 1 of 2, Posters: A lighthouse at dusk", "Image 2 of 2, Deleted workflow: lighthouse in fog"]
    );

    choose(&mut h, FilterKind::Model, "All Models (4)");
    choose(&mut h, FilterKind::Sort, "Oldest First");
    assert_eq!(headings(&h).last().map(String::as_str), Some("Today"));
    assert_eq!(tile_names(&h)[0], "Image 1 of 4, Product shots");
}

/// ts: a thumbnail opens the viewer over the filtered images, and Open Workflow goes to a workflow that still exists
#[test]
fn a_thumbnail_opens_the_viewer_over_the_filtered_images_and_open_workflow_goes_to_a_workflow_that_still_exists() {
    let mut h = with(Some(library()));
    fill(&mut h, SEARCH_KEY, "lighthouse");
    click(&mut h, &tile_key(&asset("c")));
    assert!(text_in(&h, VIEWER_KEY).contains("2 of 2"));
    // The deleted workflow can't be opened.
    assert!(disabled(&h, "images-viewer-open-workflow"));
    press(&mut h, "ArrowLeft");
    assert!(text_in(&h, VIEWER_KEY).contains("1 of 2"));
    click_named(&mut h, "button", "Open Workflow");
    assert_eq!(h.state().history.last(), Some(&ImagesRoute::Workflow("wf-a".to_owned())));
    assert!(h.all_by_role("dialog").is_empty());
}

/// ts: closing the viewer returns focus to the image it showed, even after newer images moved it
#[test]
fn closing_the_viewer_returns_focus_to_the_image_it_showed_even_after_newer_images_moved_it() {
    let mut h = with(Some(library()));
    click(&mut h, &tile_key(&asset("b")));
    assert!(text_in(&h, VIEWER_KEY).contains("2 of 4"));
    // A run finishes meanwhile: its image is newest and every other thumbnail shifts by one.
    let fresh = GalleryItem { created_at: at(31, 11) + 1, prompt: Some("A fresh one".to_owned()), ..item("e") };
    h.update(|s, _| s.gallery = Some(std::iter::once(fresh).chain(library()).collect()));
    crate::fake::run_changed(
        &mut h,
        &crate::support::snapshot("r", 2, aiden_create_images::run_types::RunState::Succeeded),
    );
    press(&mut h, "Escape");
    assert!(h.all_by_role("dialog").is_empty());
    assert_eq!(focused(&h), "Image 3 of 5, Product shots: white sneaker");
    // It is the grid's one Tab stop too.
    assert_eq!(h.state().ui.home.as_ref().expect("the home").library.focus_index, 2);
}

/// ts: a thumbnail's menu saves, copies and reveals that image, and offers its workflow
#[test]
fn a_thumbnails_menu_saves_copies_and_reveals_that_image_and_offers_its_workflow() {
    let mut h = with(Some(library()));
    h.context_click(&tile_key(&asset("b")));
    pump(&mut h);
    let labels = names(&inside(&h, MENU_KEY), "menuitem");
    assert_eq!(labels, ["Save…", "Copy Image", reveal_label(true), "Open Workflow"]);
    click_named(&mut h, "menuitem", "Copy Image");
    assert!(h.by_key(MENU_KEY).is_none());

    h.context_click(&tile_key(&asset("c")));
    pump(&mut h);
    assert!(disabled(&h, &format!("{MENU_KEY}-open-workflow")));
    click_named(&mut h, "menuitem", "Save…");
    assert!(h.by_key(MENU_KEY).is_none());

    h.context_click(&tile_key(&asset("d")));
    pump(&mut h);
    click_named(&mut h, "menuitem", "Open Workflow");
    assert_eq!(h.state().log, ["copy:b", "save-as:c"]);
    assert_eq!(h.state().history.last(), Some(&ImagesRoute::Workflow("wf-b".to_owned())));
}

/// ts: Shift+F10 and the Menu key open the focused thumbnail's menu from the keyboard
#[test]
fn shift_f10_and_the_menu_key_open_the_focused_thumbnails_menu_from_the_keyboard() {
    let mut h = with(Some(library()));
    h.focus(&tile_key(&asset("b")));
    h.rt.key(rune::KeyEvent { key: rune::Key::Function(10), mods: rune::Mods { shift: true, ..Default::default() } });
    h.update(|_, _| {});
    pump(&mut h);
    click_named(&mut h, "menuitem", "Copy Image");
    assert!(h.by_key(MENU_KEY).is_none());
    h.focus(&tile_key(&asset("c")));
    h.rt.key(rune::KeyEvent { key: rune::Key::ContextMenu, mods: rune::Mods::default() });
    h.update(|_, _| {});
    pump(&mut h);
    click_named(&mut h, "menuitem", "Save…");
    assert_eq!(h.state().log, ["copy:b", "save-as:c"]);
}

/// ts: Save All saves what the filters show, and says when only the first part of a large set is saved
#[test]
fn save_all_saves_what_the_filters_show_and_says_when_only_the_first_part_of_a_large_set_is_saved() {
    let mut h = with(Some(library()));
    fill(&mut h, SEARCH_KEY, "product");
    click_named(&mut h, "button", "Save all 2 images…");
    assert_eq!(h.state().log, ["save-all:2:bd"]);

    let total = SAVE_ALL_MAX_IMAGES + 5;
    let mut h = with(Some(many(total)));
    assert!(has_text(&h, &format!("Saves the first {SAVE_ALL_MAX_IMAGES} of {total}")));
    click_named(&mut h, "button", &format!("Save the first {SAVE_ALL_MAX_IMAGES} of {total} images…"));
    assert_eq!(h.state().log, [format!("save-all:{SAVE_ALL_MAX_IMAGES}:0000")]);
}

/// ts: the grid is one Tab stop that the arrow keys, Home and End move across sections
#[test]
fn the_grid_is_one_tab_stop_that_the_arrow_keys_home_and_end_move_across_sections() {
    let mut h = with(Some(library()));
    let names = tile_names(&h);
    h.focus(&tile_key(&asset("a")));
    press(&mut h, "ArrowRight");
    press(&mut h, "ArrowRight");
    assert_eq!(focused(&h), names[2]);
    // Tab leaves the grid, and Shift+Tab comes back to the same thumbnail.
    press(&mut h, "Tab");
    assert!(!names.contains(&focused(&h)), "{} is outside the grid", focused(&h));
    press(&mut h, "Shift+Tab");
    assert_eq!(focused(&h), names[2]);
    press(&mut h, "End");
    assert_eq!(focused(&h), names[3]);
    press(&mut h, "Home");
    assert_eq!(focused(&h), names[0]);
    press(&mut h, "ArrowLeft");
    assert_eq!(focused(&h), names[0]);
}

/// ts: ArrowDown and ArrowUp fall back to clientWidth columns when gridTemplateColumns is none
#[test]
fn arrow_down_and_arrow_up_move_by_the_columns_that_fit_the_grids_measured_width() {
    let mut h = with(Some(many(20)));
    let rows: Vec<_> = tiles(&h).iter().map(|tile| tile.info.rect[1]).collect();
    let columns = rows.iter().filter(|y| **y == rows[0]).count();
    assert!(columns > 1 && columns < 20, "{columns} columns");
    let names = tile_names(&h);
    h.focus(&tile_key(&format!("{:064x}", 0)));
    press(&mut h, "ArrowDown");
    assert_eq!(focused(&h), names[columns]);
    press(&mut h, "ArrowUp");
    assert_eq!(focused(&h), names[0]);
    // 420 points hold three tiles.
    h.update(|s, _| {
        use aiden_feature_images::host::ImagesHost as _;
        s.images_parts().0.library_measured(420.0);
    });
    assert_eq!(h.state().ui.home.as_ref().expect("the home").library.columns(), 3);
}

/// ts: broken thumbnails fall back to a semantic placeholder, and large libraries page incrementally with full section counts
#[test]
fn broken_thumbnails_fall_back_to_a_placeholder_and_large_libraries_page_incrementally_with_full_section_counts() {
    let mut h = with(Some(library()));
    let marks = |h: &H| inside(h, &tile_key(&asset("a"))).len();
    let whole = marks(&h);
    h.update(|s, _| {
        s.broken.insert("thumb:a".to_owned());
    });
    assert_eq!(marks(&h), whole + 1, "a broken picture draws its mark");
    assert_eq!(tile_names(&h)[0], "Image 1 of 4, Posters: A lighthouse at dusk");

    let mut h = with(Some(many(105)));
    assert_eq!(tiles(&h).len(), 80);
    assert_eq!(headings(&h), ["Today"]);
    assert!(text_in(&h, "images-library-grid").starts_with("Today 105 images"));
    let more = "Show 25 more (25 remaining)";
    assert!(h.by_role("button", more).is_some());
    h.focus("images-show-more");
    press(&mut h, "Enter");
    assert_eq!(tiles(&h).len(), 105);

    choose(&mut h, FilterKind::Sort, "Oldest First");
    assert_eq!(tiles(&h).len(), 80);
    assert!(h.by_role("button", more).is_some());
}

/// ts: ResilientImage recovers when src changes and sets accessible fallback roles from alt
#[test]
fn a_picture_recovers_when_its_source_changes_and_takes_its_accessible_role_from_its_name() {
    use aiden_create_images::run_types::{ImageMediaType, OutputRef};
    let mut fake = Fake::new();
    let image = OutputRef { asset_id: asset("a"), width: 8, height: 8, media_type: ImageMediaType::Png };
    fake.outputs.insert("o".to_owned(), vec![image; 1]);
    fake.urls.insert(asset("a"), "broken://one.png".to_owned());
    fake.broken.insert("broken://one.png".to_owned());
    let mut h = mount(fake, ImagesRoute::Workflow("wf".to_owned()));
    let key = format!("images-node-o-thumb-{}", asset("a"));
    // Named, its fallback is still that image.
    assert_eq!(names(&inside(&h, &key), "img"), ["Generated image 1"]);
    let broken = inside(&h, &key).len();
    h.update(|s, _| {
        let editor = s.ui.editor.as_mut().expect("the editor");
        editor.asset_urls.insert(asset("a"), "valid://two.png".to_owned());
    });
    assert_eq!(names(&inside(&h, &key), "img"), ["Generated image 1"]);
    assert_eq!(inside(&h, &key).len(), broken - 1, "the mark goes once the picture can be read");

    // Decorative, it stays out of the accessibility tree.
    let mut fake = Fake::new();
    fake.gallery = Some(library());
    fake.broken.insert("thumb:a".to_owned());
    let h = mount(fake, ImagesRoute::Home(HomeView::Images));
    let spoken = h.a11y().to_string();
    assert!(spoken.contains("A lighthouse at dusk"));
    assert!(!inside(&h, &tile_key(&asset("a"))).iter().any(|node| node.name().is_some()));
}

/// ts: before any image, while loading and after a failed read, the library says what is happening
#[test]
fn before_any_image_while_loading_and_after_a_failed_read_the_library_says_what_is_happening() {
    let mut h = with(Some(Vec::new()));
    assert!(has_text(&h, "No images yet"));
    assert!(has_text(&h, "lands here, and is saved to Pictures › Aiden automatically"));
    click_named(&mut h, "button", "Show Folder");
    assert_eq!(h.state().log, ["reveal-folder"]);
    assert!(h.all_by_role("searchbox").is_empty());

    let mut fake = Fake::new();
    fake.hold = true;
    let loading = mount(fake, ImagesRoute::Home(HomeView::Images));
    assert!(has_text(&loading, "Loading images…"));

    let mut h = with(None);
    assert_eq!(h.all_by_role("alert").len(), 1);
    assert!(has_text(&h, "Images couldn't be loaded"));
    h.update(|s, _| s.gallery = Some(library()));
    click_named(&mut h, "button", "Try Again");
    assert_eq!((h.state().gallery_reads, tiles(&h).len()), (2, 4));
}

/// ts: each workflow card shows its newest image, image count and last image time, and keeps its actions
#[test]
fn each_workflow_card_shows_its_newest_image_image_count_and_last_image_time_and_keeps_its_actions() {
    let mut fake = Fake::new();
    fake.now = at(31, 10) + 5 * 60_000;
    fake.gallery = Some(library());
    fake.workflows = vec![workflow("wf-b", "Product shots", at(31, 10)), workflow("wf-new", "Untitled", at(31, 11))];
    let mut h = mount(fake, ImagesRoute::Home(HomeView::Workflows));
    assert!(h.by_role("list", "Image workflows").is_some());
    assert!(h.by_key("images-card-picture-wf-b").is_some());
    assert!(text_in(&h, &card_key("wf-b")).contains("2 images · 5 min ago"));
    assert!(h.by_key("images-card-picture-wf-new").is_none());
    assert!(text_in(&h, &card_key("wf-new")).contains("No images yet"));

    assert_eq!(h.by_key(&card_open_key("wf-b")).and_then(|card| card.info.label).as_deref(), Some("Product shots"));
    assert!(h.by_role("button", "More actions for Untitled").is_some());
    h.focus(&card_menu_key("wf-new"));
    press(&mut h, "Enter");
    click_named(&mut h, "menuitem", "Rename…");
    assert!(h.by_role("dialog", "Rename workflow").is_some());
    assert!(h.by_key(RENAME_INPUT_KEY).is_some());
    press(&mut h, "Escape");
    click(&mut h, &card_open_key("wf-b"));
    assert_eq!(h.state().history.last(), Some(&ImagesRoute::Workflow("wf-b".to_owned())));
}

/// ts: the home keeps All Images selected across opening a workflow from it and coming back
#[test]
fn the_home_keeps_all_images_selected_across_opening_a_workflow_from_it_and_coming_back() {
    let mut fake = Fake::new();
    fake.gallery = Some(library()[1..2].to_vec());
    fake.workflows = vec![workflow("wf-b", "Product shots", 1)];
    let mut h = mount(fake, ImagesRoute::Home(HomeView::Workflows));
    let selected = |h: &H, tab: &str| states(h, &option_key(TABS_KEY, tab)).iter().any(|state| state == "selected");
    assert!(selected(&h, "workflows"));

    click_named(&mut h, "tab", "All Images");
    assert_eq!(h.state().ui.route(), Some(ImagesRoute::Home(HomeView::Images)));
    assert_eq!(tiles(&h).len(), 1);
    assert!(h.by_role("tabpanel", "All Images").is_some());
    click(&mut h, &tile_key(&asset("b")));
    click_named(&mut h, "button", "Open Workflow");
    assert_eq!(h.state().ui.route(), Some(ImagesRoute::Workflow("wf-b".to_owned())));

    back(&mut h);
    assert!(selected(&h, "images"));
    assert_eq!(h.state().ui.route(), Some(ImagesRoute::Home(HomeView::Images)));
}
