//! port-of: renderer/images/gallery-core.test.ts

use std::collections::BTreeMap;

use aiden_create_images::ipc_types::GalleryItem;
use aiden_create_images::run_types::{AttemptSnapshot, AttemptState, ImageMediaType, OutputRef, RunSnapshot, RunState};
use aiden_feature_images::core::gallery::{
    OutputContext, gallery_refresh_key, group_gallery_by_run, relative_time, viewer_items_for_outputs, viewer_position,
};
use pretty_assertions::assert_eq;

use crate::support::{asset, attempt, gallery_item, snapshot};

fn item(seed: &str, run_id: &str, created_at: i64) -> GalleryItem {
    GalleryItem { run_id: run_id.to_owned(), created_at, ..gallery_item(seed) }
}

/// ts: history groups a newest-first gallery by run and keeps each image's place in the whole list
#[test]
fn history_groups_by_run() {
    let items = [item("a", "r2", 300), item("b", "r2", 290), item("c", "r1", 100), item("d", "r1", 90)];
    let groups = group_gallery_by_run(&items);
    assert_eq!(
        groups.iter().map(|group| (group.run_id, group.created_at)).collect::<Vec<_>>(),
        [("r2", 300), ("r1", 100)]
    );
    // The viewer opens over the whole history, so each thumbnail carries its global index.
    let entries: Vec<_> = groups.iter().flat_map(|group| &group.entries).collect();
    assert_eq!(entries.len(), items.len());
    for entry in entries {
        assert_eq!(items[entry.index], *entry.item);
    }
}

/// ts: relative times read naturally and fall back to the date after a day
#[test]
fn relative_times_read_naturally() {
    const HOUR: i64 = 3_600_000;
    let now = 10 * 24 * HOUR;
    let read = |timestamp| relative_time(timestamp, now, |_| "the date".to_owned());
    assert_eq!(read(now - 5_000), "Just now");
    assert_eq!(read(now - 5 * 60_000), "5 min ago");
    assert_eq!(read(now - 3 * HOUR), "3 h ago");
    assert_eq!(read(now - 30 * HOUR), "Yesterday");
    assert_eq!(read(now - 5 * 24 * HOUR), "the date");
    // A clock that moved backwards is not "in the future".
    assert_eq!(read(now + 60_000), "Just now");
}

/// ts: the gallery re-reads once when a run of this workflow ends, not while it runs or for other workflows
#[test]
fn the_gallery_re_reads_once_when_a_run_ends() {
    let of = |workflow: &str, run: &str, state, version| {
        let mut snapshot: RunSnapshot = snapshot(run, version, state);
        snapshot.run.workflow_id = workflow.to_owned();
        snapshot
    };
    let key = |snapshot: &RunSnapshot| gallery_refresh_key(snapshot, Some("wf"));
    assert_eq!(key(&of("wf", "r1", RunState::Running, 3)), None);
    assert_eq!(key(&of("other", "r1", RunState::Succeeded, 3)), None);
    let ended = key(&of("wf", "r1", RunState::Succeeded, 3));
    assert!(ended.is_some());
    // A rebroadcast of the same final snapshot gives the same key, so it is not read twice.
    assert_eq!(key(&of("wf", "r1", RunState::Succeeded, 9)), ended);
    assert_ne!(key(&of("wf", "r2", RunState::Failed, 3)), ended);
    // The library listens to every workflow.
    assert!(gallery_refresh_key(&of("other", "r1", RunState::Partial, 3), None).is_some());
}

/// ts: an Output node's images use the gallery's records, and the run's attempt for an image not listed yet
#[test]
fn output_images_use_the_gallerys_records() {
    let listed = item("a", "r1", 100);
    let listed_ref =
        OutputRef { asset_id: listed.asset_id.clone(), width: 8, height: 8, media_type: ImageMediaType::Png };
    let fresh = OutputRef { asset_id: asset("b"), width: 16, height: 9, media_type: ImageMediaType::Jpeg };
    let attempts = [AttemptSnapshot {
        provider: Some("openrouter".to_owned()),
        model: Some("m2".to_owned()),
        finished_at: Some(500),
        prompt: Some("A red kite".to_owned()),
        output: vec![fresh.clone()],
        ..attempt("g", AttemptState::Succeeded)
    }];
    let gallery = [listed.clone()];
    let urls = BTreeMap::from([(fresh.asset_id.clone(), "grant:b".to_owned())]);
    let context = OutputContext {
        gallery: &gallery,
        workflow_id: "wf",
        node_id: "o",
        asset_urls: &urls,
        attempts: &attempts,
        run_id: Some("r2"),
        run_state: None,
    };
    let items = viewer_items_for_outputs(&[listed_ref, fresh.clone()], &context);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0], listed);
    assert_eq!(items[1].asset_id, fresh.asset_id);
    assert_eq!(items[1].prompt.as_deref(), Some("A red kite"));
    assert_eq!(items[1].model, "m2");
    assert_eq!(items[1].created_at, 500);
    assert_eq!(items[1].thumb_url, "grant:b");
    assert!(!items[1].saved);
    // An image without a grant, however its id is spelled, has no URL.
    let odd = OutputRef { asset_id: "constructor".to_owned(), ..fresh };
    let no_urls = BTreeMap::new();
    let bare = OutputContext { gallery: &[], asset_urls: &no_urls, attempts: &[], run_id: None, ..context };
    assert_eq!(viewer_items_for_outputs(&[odd], &bare)[0].thumb_url, "");
}

/// ts: the viewer's position follows its image by id, and is null once the image has left the list
#[test]
fn the_viewers_position_follows_its_image() {
    assert_eq!(viewer_position(["a", "b", "c"], Some("c")), Some(2));
    // A run replaced the node's outputs: the image is gone, so the viewer must not fall back to the first.
    assert_eq!(viewer_position(["x", "y"], Some("c")), None);
    assert_eq!(viewer_position(["a", "b", "c"], None), None);
    assert_eq!(viewer_position([], Some("a")), None);
}
