//! port-of: main/services/create-images/gallery-core.test.ts

use std::collections::HashSet;

use aiden_create_images::gallery_core::{GalleryLookups, select_gallery_images, to_gallery_items};
use aiden_create_images::ipc_types::{GALLERY_MAX_ITEMS, GalleryItem};
use aiden_create_images::run_ledger::GeneratedAttempt;
use aiden_create_images::run_types::{ImageMediaType, OutputRef, RunState};
use pretty_assertions::assert_eq;

fn out(seed: &str) -> OutputRef {
    OutputRef { asset_id: seed.repeat(64), width: 16, height: 9, media_type: ImageMediaType::Png }
}

fn attempt(run_id: &str, finished_at: i64, output: Vec<OutputRef>) -> GeneratedAttempt {
    GeneratedAttempt {
        run_id: run_id.to_owned(),
        run_state: RunState::Succeeded,
        workflow_id: "wf-a".to_owned(),
        node_id: "g1".to_owned(),
        variant: 0,
        provider: "openrouter".to_owned(),
        model: "m".to_owned(),
        prompt: None,
        finished_at,
        output,
    }
}

/// The run, the first letter of the asset id, and the position in its request.
fn listed(attempts: &[GeneratedAttempt], exists: impl Fn(&str) -> bool) -> Vec<(&str, &str, usize)> {
    select_gallery_images(attempts, exists, usize::MAX)
        .into_iter()
        .map(|found| (found.attempt.run_id.as_str(), &found.image.asset_id[..1], found.index))
        .collect()
}

/// ts: images are listed newest first across workflows, in each request's own order
#[test]
fn images_are_listed_newest_first_across_workflows_in_each_request_s_own_order() {
    let attempts = [
        attempt("old", 100, vec![out("a")]),
        GeneratedAttempt { workflow_id: "wf-b".to_owned(), ..attempt("new", 300, vec![out("b"), out("c")]) },
        attempt("middle", 200, vec![out("d")]),
    ];
    assert_eq!(listed(&attempts, |_| true), [("new", "b", 0), ("new", "c", 1), ("middle", "d", 0), ("old", "a", 0)]);
}

/// ts: equal finish times keep the ledger's order, an image appears once, and collected images are left out
#[test]
fn equal_finish_times_keep_the_ledger_s_order_an_image_appears_once_and_collected_images_are_left_out() {
    let attempts = [attempt("first", 100, vec![out("a"), out("b")]), attempt("second", 100, vec![out("a"), out("c")])];
    assert_eq!(listed(&attempts, |id| !id.starts_with('c')), [("first", "a", 0), ("first", "b", 1)]);
}

/// ts: the list stops at its limit, and never exceeds the gallery maximum
#[test]
fn the_list_stops_at_its_limit_and_never_exceeds_the_gallery_maximum() {
    let many: Vec<GeneratedAttempt> = (0..1_100)
        .map(|index| {
            attempt(&format!("r{index}"), index, vec![out(&format!("{index:04x}")), out(&format!("f{index:03x}"))])
        })
        .collect();
    assert_eq!(select_gallery_images(&many, |_| true, 3).len(), 3);
    let capped = select_gallery_images(&many, |_| true, GALLERY_MAX_ITEMS + 500);
    assert_eq!(capped.len(), GALLERY_MAX_ITEMS);
    assert_eq!(capped[0].attempt.run_id, "r1099");
}

/// ts: items carry current titles when they still exist, the prompt, the saved state and a thumbnail
#[test]
fn items_carry_current_titles_when_they_still_exist_the_prompt_the_saved_state_and_a_thumbnail() {
    let attempts = [
        GeneratedAttempt {
            workflow_id: "gone".to_owned(),
            node_id: "g9".to_owned(),
            prompt: Some("A red bicycle".to_owned()),
            ..attempt("r2", 200, vec![out("b")])
        },
        GeneratedAttempt {
            model: "google/gemini-3.1-flash-image".to_owned(),
            ..attempt("r1", 100, vec![out("a"), out("c")])
        },
    ];
    let images = select_gallery_images(&attempts, |_| true, usize::MAX);
    let items = to_gallery_items(
        &images,
        &GalleryLookups {
            workflow_title: &|id| (id == "wf-a").then(|| "Bikes".to_owned()),
            node_title: &|workflow, node| (workflow == "wf-a" && node == "g1").then(|| "Hero shot".to_owned()),
            saved: &HashSet::from([out("a").asset_id]),
            thumb_url: &|id| (id != out("c").asset_id).then(|| format!("aiden-asset://grant/{}", &id[..4])),
        },
    );
    let item = |image: OutputRef, run_id: &str, created_at| GalleryItem {
        thumb_url: format!("aiden-asset://grant/{}", &image.asset_id[..4]),
        asset_id: image.asset_id,
        width: image.width,
        height: image.height,
        media_type: image.media_type,
        run_id: run_id.to_owned(),
        run_state: RunState::Succeeded,
        workflow_id: "wf-a".to_owned(),
        workflow_title: None,
        node_id: "g1".to_owned(),
        node_title: None,
        variant: 0,
        index: 0,
        provider: "openrouter".to_owned(),
        model: "m".to_owned(),
        prompt: None,
        created_at,
        saved: false,
    };
    assert_eq!(
        items,
        [
            GalleryItem {
                workflow_id: "gone".to_owned(),
                node_id: "g9".to_owned(),
                prompt: Some("A red bicycle".to_owned()),
                ..item(out("b"), "r2", 200)
            },
            GalleryItem {
                workflow_title: Some("Bikes".to_owned()),
                node_title: Some("Hero shot".to_owned()),
                model: "google/gemini-3.1-flash-image".to_owned(),
                saved: true,
                ..item(out("a"), "r1", 100)
            },
        ]
    );
}
