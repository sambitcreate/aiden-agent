//! port-of: renderer/shared/image-placements.test.ts

use aiden_chats::with_inferred_image_placements;
use aiden_json::{Value, json};

fn step(call: &str, tool: &str, status: &str) -> Value {
    json!({
        "id": format!("tool-{call}"),
        "order": 0,
        "kind": "tool",
        "toolCallId": call,
        "toolName": tool,
        "label": tool,
        "status": status,
        "startedAt": 1,
        "updatedAt": 1,
    })
}

fn completed(call: &str, tool: &str) -> Value {
    step(call, tool, "completed")
}

fn timeline(steps: Vec<Value>) -> Value {
    json!({ "version": 3, "generationId": "g", "status": "completed", "startedAt": 1, "finishedAt": 2, "steps": steps })
}

fn image(id: &str) -> Value {
    json!({ "id": id, "kind": "image" })
}

fn map(pairs: Vec<(String, String)>) -> std::collections::BTreeMap<String, String> {
    pairs.into_iter().collect()
}

/// ts: old replies pair each source's unplaced images with its own calls, in order
#[test]
fn old_replies_pair_each_sources_unplaced_images_with_its_own_calls_in_order() {
    let found = with_inferred_image_placements(
        Some(&timeline(vec![
            completed("call-1", "display_image"),
            completed("call-2", "share_image"),
            completed("call-3", "display_image"),
        ])),
        // Saved order: shared images first, then shown ones.
        &[image("shared_a"), image("shown-1"), image("shown-2")],
        &[],
    );
    let expected = map(vec![
        ("shared_a".to_owned(), "call-2".to_owned()),
        ("shown-1".to_owned(), "call-1".to_owned()),
        ("shown-2".to_owned(), "call-3".to_owned()),
    ]);
    assert_eq!(map(found), expected);
}

/// ts: a call that already owns an image, a failed call and a visual snapshot never take part
#[test]
fn a_call_that_already_owns_an_image_a_failed_call_and_a_visual_snapshot_never_take_part() {
    let found = with_inferred_image_placements(
        Some(&timeline(vec![
            completed("call-1", "generate_image"),
            step("call-2", "display_image", "failed"),
            completed("call-3", "display_image"),
        ])),
        &[image("generated"), image(&format!("visual-snapshot_{}", "a".repeat(64))), image("shown")],
        &[("generated".to_owned(), "call-1".to_owned())],
    );
    let expected = map(vec![("generated".to_owned(), "call-1".to_owned()), ("shown".to_owned(), "call-3".to_owned())]);
    assert_eq!(map(found), expected);
}

/// ts: a source whose images and calls do not match one for one infers nothing
#[test]
fn a_source_whose_images_and_calls_do_not_match_one_for_one_infers_nothing() {
    let stored: Vec<(String, String)> = Vec::new();
    let found = with_inferred_image_placements(
        Some(&timeline(vec![
            completed("call-1", "display_image"),
            completed("call-2", "display_image"),
            completed("call-3", "share_image"),
        ])),
        &[image("shown"), image("shared_a")],
        &stored,
    );
    assert_eq!(map(found), map(vec![("shared_a".to_owned(), "call-3".to_owned())]), "the shared image still pairs");
    assert_eq!(
        with_inferred_image_placements(None, &[image("shown")], &stored),
        stored,
        "no timeline leaves the stored placements untouched"
    );
}

/// ts: a generate_image call without a placed image leaves shown images where they were
#[test]
fn a_generate_image_call_without_a_placed_image_leaves_shown_images_where_they_were() {
    // A failed generation beside a display call that showed a duplicate: one image and one open
    // call, but the image is the generation's, not the display's.
    let found = with_inferred_image_placements(
        Some(&timeline(vec![step("call-1", "generate_image", "failed"), completed("call-2", "display_image")])),
        &[image("generated")],
        &[],
    );
    assert!(found.is_empty(), "nothing pairs with the generation's image");
}
