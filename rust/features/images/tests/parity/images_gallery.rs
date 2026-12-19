//! port-of: renderer/images/images-gallery.test.tsx

use std::collections::BTreeMap;

use aiden_create_images::ipc_types::GalleryItem;
use aiden_create_images::run_types::{ImageMediaType, OutputRef, RunSnapshot, RunState};
use aiden_feature_images::core::viewer::reveal_label;
use aiden_feature_images::host::{HomeView, ImagesRoute};
use aiden_feature_images::state::canvas::node_key;
use aiden_feature_images::state::menu::MENU_KEY;
use aiden_feature_images::state::viewer::strip_key;
use aiden_feature_images::views::viewer::{STAGE_IMAGE_KEY, VIEWER_KEY};
use pretty_assertions::assert_eq;

use crate::fake::{
    Fake, H, click, click_named, has_text, inside, mount, names, press, pump, run_changed, states, text_in,
};
use crate::support::{asset, gallery_item, snapshot};

fn item(seed: &str, run_id: &str) -> GalleryItem {
    GalleryItem { width: 1024, height: 1024, run_id: run_id.to_owned(), ..gallery_item(seed) }
}

fn items() -> Vec<GalleryItem> {
    let prompted = GalleryItem { prompt: Some("A lighthouse at dusk".to_owned()), ..item("a", "r2") };
    vec![prompted, item("b", "r2"), item("c", "r1")]
}

/// The editor with `fake`'s images in its History.
fn history(fake: Fake) -> H {
    let mut h = mount(fake, ImagesRoute::Workflow("wf".to_owned()));
    click_named(&mut h, "tab", "History");
    h
}

/// The viewer over the whole history, at `index`.
fn viewer(gallery: Vec<GalleryItem>, index: usize, originals: &[(&str, &str)]) -> H {
    let mut fake = Fake::new();
    let opened = gallery[index].asset_id.clone();
    fake.gallery = Some(gallery);
    fake.originals = originals.iter().map(|(seed, url)| (asset(seed), (*url).to_owned())).collect();
    let mut h = history(fake);
    h.focus(&format!("images-history-{opened}"));
    press(&mut h, "Enter");
    assert!(open(&h));
    h
}

fn open(h: &H) -> bool {
    h.by_role("dialog", "Generated image").is_some()
}

fn position(h: &H) -> String {
    h.by_key("images-viewer-position").and_then(|node| node.info.text).expect("the viewer's position")
}

/// The picture the stage draws.
fn stage_url(h: &H) -> String {
    let viewer = &h.state().ui.viewer;
    let (items, index) = h.state().ui.viewer_items().expect("the viewer is open");
    assert!(h.by_key(STAGE_IMAGE_KEY).is_some(), "the stage has its image");
    viewer.original_for(&items[index].asset_id).map_or_else(|| items[index].thumb_url.clone(), str::to_owned)
}

/// ts: the viewer shows the thumbnail first, then the decoded original, and steps with the arrow keys
#[test]
fn the_viewer_shows_the_thumbnail_first_then_the_decoded_original_and_steps_with_the_arrow_keys() {
    let mut h = viewer(items(), 0, &[("a", "original-a")]);
    assert_eq!(position(&h), "1 of 3");
    assert!(text_in(&h, VIEWER_KEY).contains("A lighthouse at dusk"));
    assert_eq!(stage_url(&h), "original-a");

    press(&mut h, "ArrowRight");
    assert_eq!(position(&h), "2 of 3");
    // No original for this one: the thumbnail stays rather than blanking.
    assert_eq!(stage_url(&h), "thumb:b");
    press(&mut h, "End");
    assert_eq!(position(&h), "3 of 3");
    // The last image does not wrap around to the first.
    press(&mut h, "ArrowRight");
    assert_eq!(position(&h), "3 of 3");
    press(&mut h, "Home");
    assert_eq!(position(&h), "1 of 3");

    // The filmstrip marks the active image and is a single tab stop.
    let strip = |h: &H| names(&inside(h, "images-viewer-strip"), "button");
    assert_eq!(strip(&h), ["Image 1 of 3", "Image 2 of 3", "Image 3 of 3"]);
    h.focus(&strip_key(&asset("a")));
    press(&mut h, "Tab");
    let focused = h.focused().expect("focus");
    assert!(!focused.contains("images-viewer-strip"), "Tab leaves the filmstrip, not to {focused}");
    press(&mut h, "Shift+Tab");
    assert!(h.focused().is_some_and(|key| key.ends_with(&strip_key(&asset("a")))), "and comes back to the image");
    click(&mut h, &strip_key(&asset("c")));
    assert_eq!(position(&h), "3 of 3");
}

/// ts: a filmstrip jump past the shown thumbnails keeps focus in the filmstrip, and never takes it from elsewhere
#[test]
fn a_filmstrip_jump_past_the_shown_thumbnails_keeps_focus_in_the_filmstrip_and_never_takes_it_from_elsewhere() {
    let many: Vec<_> =
        (0..30).map(|index| GalleryItem { asset_id: format!("{index:064x}"), ..item("a", "r1") }).collect();
    let mut h = viewer(many, 0, &[]);
    let focused = |h: &H| h.focused_node().and_then(|node| node.name().map(str::to_owned));
    h.focus(&strip_key(&format!("{:064x}", 0)));
    press(&mut h, "End");
    assert_eq!(position(&h), "30 of 30");
    assert_eq!(focused(&h).as_deref(), Some("Image 30 of 30"));
    press(&mut h, "Home");
    assert_eq!(position(&h), "1 of 30");
    assert_eq!(focused(&h).as_deref(), Some("Image 1 of 30"));

    h.focus("images-viewer-copy");
    press(&mut h, "End");
    assert_eq!(position(&h), "30 of 30");
    assert_eq!(focused(&h).as_deref(), Some("Copy Image"));
}

/// ts: the viewer's actions act on the viewed image, a drag goes out natively, and Escape closes
///
/// Rune starts the native drag only in a real window, so what it carries is covered by the
/// desktop's `images_drag_item`.
#[test]
fn the_viewers_actions_act_on_the_viewed_image_a_drag_goes_out_natively_and_escape_closes() {
    let mut h = viewer(items(), 1, &[]);
    for name in ["Save…", "Copy Image", reveal_label(true)] {
        click_named(&mut h, "button", name);
    }
    assert_eq!(h.state().log, ["save-as:b", "copy:b", "reveal:b"]);
    assert!(text_in(&h, VIEWER_KEY).contains("Saved to Pictures › Aiden"));
    press(&mut h, "Escape");
    assert!(!open(&h));

    let mut h = viewer(items(), 1, &[]);
    click_named(&mut h, "button", "Use as Input");
    let doc = h.state().ui.editor.as_ref().and_then(|editor| editor.doc()).expect("the document");
    let used = aiden_create_images::schema::WorkflowNodeData::ImageInput { asset_id: Some(asset("b")), label: None };
    assert!(doc.nodes.iter().any(|node| node.data == used));
    assert!(!open(&h));
}

/// ts: history groups images by run with each run's state and count, and Save All saves that run's images
#[test]
fn history_groups_images_by_run_with_each_runs_state_and_count_and_save_all_saves_that_runs_images() {
    let mut fake = Fake::new();
    fake.now = 1_000 + 5 * 60_000;
    let mut gallery = items();
    for item in &mut gallery[..2] {
        item.run_state = RunState::Partial;
    }
    fake.gallery = Some(gallery);
    let mut h = history(fake);
    assert_eq!(
        names(&inside(&h, "images-history"), "heading"),
        ["5 min ago · Finished with errors · 2 images", "5 min ago · Finished · 1 image"]
    );
    click_named(&mut h, "button", "Save all 1 image from this run…");
    click_named(&mut h, "button", "Save all 2 images from this run…");
    click_named(&mut h, "button", "Show Folder");
    assert_eq!(h.state().log, ["save-all:1:c", "save-all:2:ab", "reveal-folder"]);
    assert!(has_text(&h, "Saved to Pictures › Aiden"));
    // The run headline stays the editor's only live region.
    assert!(h.all_by_role("status").is_empty());
    // Thumbnails open the viewer over the whole history, in its order.
    click_named(&mut h, "button", "Open image 3 of 3");
    assert_eq!(position(&h), "3 of 3");
}

/// ts: an empty history explains where images will appear and that they are saved automatically
#[test]
fn an_empty_history_explains_where_images_will_appear_and_that_they_are_saved_automatically() {
    let h = history(Fake::new());
    assert!(has_text(&h, "No images yet"));
    assert!(has_text(&h, "saved to Pictures › Aiden"));
}

/// ts: the side panel switches between Run and History, and only the run headline is a status region
#[test]
fn the_side_panel_switches_between_run_and_history_and_only_the_run_headline_is_a_status_region() {
    let mut fake = Fake::new();
    fake.run = Some(snapshot("r", 1, RunState::Succeeded));
    fake.gallery = Some(items());
    let mut h = mount(fake, ImagesRoute::Workflow("wf".to_owned()));
    assert!(states(&h, "images-side-run").iter().any(|state| state == "selected"));
    assert_eq!(names(&h.all_by_role("status"), "status"), ["Finished"]);
    click_named(&mut h, "tab", "History");
    assert!(states(&h, "images-side-history").iter().any(|state| state == "selected"));
    assert!(h.all_by_role("status").is_empty());
    // The panel is the selected tab's: named by it.
    assert!(h.by_role("tabpanel", "History").is_some());
    assert!(inside(&h, "images-side-panel").iter().any(|node| node.name() == Some("Open image 1 of 3")));
}

/// ts: before any run, the Run tab says how to start one
#[test]
fn before_any_run_the_run_tab_says_how_to_start_one() {
    assert!(has_text(&mount(Fake::new(), ImagesRoute::Workflow("wf".to_owned())), "No runs yet"));
}

/// The editor with these images on its Output node.
fn with_outputs(seeds: &[&str]) -> H {
    let mut fake = Fake::new();
    let image = |seed: &&str| OutputRef { asset_id: asset(seed), width: 8, height: 8, media_type: ImageMediaType::Png };
    fake.outputs = BTreeMap::from([("o".to_owned(), seeds.iter().map(image).collect())]);
    fake.urls = seeds.iter().map(|seed| (asset(seed), format!("thumb-{seed}"))).collect();
    mount(fake, ImagesRoute::Workflow("wf".to_owned()))
}

/// ts: Output thumbnails are buttons that open the viewer, with a +N tile past four
#[test]
fn output_thumbnails_are_buttons_that_open_the_viewer_with_a_n_tile_past_four() {
    let mut h = with_outputs(&["a", "b", "c", "d", "e", "f"]);
    let thumbs = names(&inside(&h, &format!("{}-gallery", node_key("o"))), "button");
    let expected = ["Generated image 1", "Generated image 2", "Generated image 3", "Generated image 4 and 2 more"];
    assert_eq!(thumbs, expected);
    assert!(has_text(&h, "+2"));
    click_named(&mut h, "button", "Generated image 2");
    assert_eq!(position(&h), "2 of 6");
    press(&mut h, "Escape");
    click_named(&mut h, "button", "Generated image 4 and 2 more");
    assert_eq!(position(&h), "4 of 6");
}

/// ts: Shift+F10 on a focused Output thumbnail opens its menu from the keyboard
#[test]
fn shift_f10_on_a_focused_output_thumbnail_opens_its_menu_from_the_keyboard() {
    let mut h = with_outputs(&["a", "b"]);
    h.focus(&format!("{}-thumb-{}", node_key("o"), asset("b")));
    h.rt.key(rune::KeyEvent { key: rune::Key::Function(10), mods: rune::Mods { shift: true, ..Default::default() } });
    h.update(|_, _| {});
    pump(&mut h);
    assert!(h.by_key(MENU_KEY).is_some());
    click_named(&mut h, "menuitem", "Save…");
    assert_eq!(h.state().log, ["save-as:b"]);
}

/// ts: the gallery hook re-reads when a run of its workflow ends, and not while it is running
#[test]
fn the_gallery_re_reads_when_a_run_of_its_workflow_ends_and_not_while_it_is_running() {
    let mut h = mount(Fake::new(), ImagesRoute::Workflow("wf".to_owned()));
    h.update(|s, _| s.gallery = Some(items()[..1].to_vec()));
    let shown = |h: &H| h.state().ui.editor.as_ref().expect("the editor").gallery.items.len();
    assert_eq!((h.state().gallery_reads, shown(&h)), (1, 0));
    run_changed(&mut h, &snapshot("r9", 2, RunState::Running));
    let mut other: RunSnapshot = snapshot("r9", 2, RunState::Succeeded);
    other.run.workflow_id = "another".to_owned();
    run_changed(&mut h, &other);
    assert_eq!(h.state().gallery_reads, 1);
    run_changed(&mut h, &snapshot("r9", 3, RunState::Succeeded));
    assert_eq!((h.state().gallery_reads, shown(&h)), (2, 1));
    assert_eq!(h.state().ui.editor.as_ref().expect("the editor").gallery.save_folder_label, "Pictures › Aiden");

    // All Images reads for every workflow.
    let mut h = mount(Fake::new(), ImagesRoute::Home(HomeView::Images));
    run_changed(&mut h, &other);
    assert_eq!(h.state().gallery_reads, 2);
}
