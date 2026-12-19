//! port-of: renderer/components/image-generation-placeholder.test.tsx
//!
//! The "Lens" placeholder a live reply shows while `generate_image` runs, and where a reply's
//! images sit. The TS tests read the markup; these read the mounted transcript: the placeholder
//! is the image named "Generating image, <ratio>", it scans while its lens loops, and it reveals
//! once it holds the result.

use std::rc::Rc;

use aiden_feature_transcript::fakes::{FakeHost, solid_image};
use aiden_protocol::Attachment;
use serde_json::{Value, json};

use crate::support::{H, all_text, change, count, host, messages, mount, timeline, tool, top_of, wait};

const START: f64 = 100_000.0;

fn generate(status: &str, extra: Value) -> Value {
    let mut step = tool(0, "generate_image", status, json!({ "startedAt": START, "updatedAt": START }));
    merge(&mut step, extra);
    step
}

fn merge(into: &mut Value, extra: Value) {
    if let (Some(into), Value::Object(extra)) = (into.as_object_mut(), extra) {
        into.extend(extra);
    }
}

/// A completed image call `order` at `offset`.
fn shown_by(order: u32, tool_name: &str, offset: u32) -> Value {
    tool(order, tool_name, "completed", json!({ "contentOffset": offset }))
}

fn saved_timeline(status: &str, steps: &[Value]) -> Value {
    json!({ "version": 3, "generationId": "generation-1", "status": status, "startedAt": 1, "finishedAt": 2, "steps": steps })
}

fn set_steps(s: &mut FakeHost, steps: &[Value]) {
    s.snapshot.timeline = Some(timeline(
        json!({ "version": 3, "generationId": "generation-1", "status": "running", "startedAt": 1, "steps": steps }),
    ));
}

fn picture(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "mimeType": "image/png", "kind": "image", "size": 68, "data": "cGl4ZWw=" })
}

/// The live reply's images, decoded, each placed at its call when one is given.
fn set_images(s: &mut FakeHost, images: &[(&str, &str, Option<&str>)]) {
    s.snapshot.streaming_artifacts = images
        .iter()
        .map(|(id, name, _)| serde_json::from_value::<Attachment>(picture(id, name)).expect("attachment"))
        .collect();
    for (id, _, call) in images {
        s.images.insert((*id).to_owned(), Some(solid_image(4, 4)));
        if let Some(call) = call {
            s.snapshot.streaming_artifact_placements.insert((*id).to_owned(), (*call).to_owned());
        }
    }
}

/// A live reply saying `text` with `steps`.
fn live_text(text: &str, steps: &[Value]) -> FakeHost {
    let mut fake = host(json!([]));
    fake.now = START;
    fake.snapshot.streaming_text = Some(text.to_owned());
    set_steps(&mut fake, steps);
    fake
}

fn live(steps: &[Value]) -> FakeHost {
    live_text("Here it is.", steps)
}

/// A saved reply saying `content` with `steps` and `attachments`.
fn settled(content: &str, steps: &[Value], attachments: &[Value], placements: Option<Value>) -> FakeHost {
    let mut message = json!({
        "id": "assistant-1", "role": "assistant", "content": content, "createdAt": 1,
        "timeline": saved_timeline("completed", steps), "attachments": attachments,
    });
    if let Some(placements) = placements {
        message["imagePlacements"] = placements;
    }
    let mut fake = host(json!([message]));
    for attachment in attachments {
        fake.images.insert(attachment["id"].as_str().expect("id").to_owned(), Some(solid_image(4, 4)));
    }
    fake
}

/// The placeholders on screen, by name.
fn placeholders(h: &H) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| e.label)
        .filter(|label| label.starts_with("Generating image, "))
        .collect()
}

/// Whether an element with a key ending in `suffix` is drawn.
fn drawn(h: &H, suffix: &str) -> bool {
    h.elements().iter().any(|e| !e.exiting && e.key.as_deref().is_some_and(|key| key.ends_with(suffix)))
}

/// `data-motion`: whether the lens sweeps.
fn scanning(h: &H) -> bool {
    h.elements().iter().any(|e| {
        !e.exiting
            && e.loop_phase.is_some()
            && e.key.as_deref().is_some_and(|key| key.contains("-image-scan-") && key.ends_with("lens-animate"))
    })
}

/// Whether the placeholder of `step` reveals its image.
fn reveals(h: &H, step: &str) -> bool {
    drawn(h, &format!("-image-scan-{step}-result"))
}

fn previews(h: &H, name: &str) -> usize {
    count(h, "button", &format!("Open {name} preview"))
}

fn preview_top(h: &H, name: &str) -> f32 {
    h.by_role("button", &format!("Open {name} preview")).unwrap_or_else(|| panic!("no preview of {name}")).info.rect[1]
}

/// The tops of the live reply's text blocks, in order.
fn prose_tops(h: &H) -> Vec<f32> {
    let mut tops: Vec<f32> = h
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|key| key.contains("-text-") && key.ends_with("-wrap")))
        .map(|e| e.rect[1])
        .collect();
    tops.sort_by(f32::total_cmp);
    tops
}

/// ts: a running generate_image call holds a placeholder at its requested shape, with a live caption
#[test]
fn a_running_generate_image_call_holds_a_placeholder_at_its_requested_shape_with_a_live_caption() {
    let mut h =
        mount(live(&[generate("running", json!({ "detail": "16:9", "target": "fal/fal-ai/nano-banana-pro" }))]));
    assert_eq!(placeholders(&h), ["Generating image, 16:9"]);
    let frame = h.by_name("Generating image, 16:9").expect("placeholder").info.rect;
    assert!((frame[2] / frame[3] - 16.0 / 9.0).abs() < 0.02, "{frame:?}");
    assert!(all_text(&h).contains("Generating · 0s"), "{}", all_text(&h));
    assert!(all_text(&h).contains("fal · Nano Banana Pro"), "{}", all_text(&h));
    wait(&mut h, 3_000.0);
    assert!(all_text(&h).contains("Generating · 3s"), "{}", all_text(&h));
}

/// ts: a call without a known aspect ratio is square
#[test]
fn a_call_without_a_known_aspect_ratio_is_square() {
    for extra in [json!({}), json!({ "detail": "21:9" }), json!({ "detail": "wide" })] {
        let h = mount(live(&[generate("running", extra.clone())]));
        assert_eq!(placeholders(&h), ["Generating image, 1:1"], "{extra}");
    }
}

/// ts: no placeholder while the call is being written, awaits approval, or has finished
#[test]
fn no_placeholder_while_the_call_is_being_written_awaits_approval_or_has_finished() {
    for status in ["pending", "awaiting_approval", "completed", "failed", "cancelled", "blocked"] {
        let h = mount(live(&[generate(status, json!({ "detail": "16:9" }))]));
        assert!(placeholders(&h).is_empty(), "{status}");
    }
    let h = mount(live(&[generate("running", json!({ "toolName": "share_image", "detail": "16:9" }))]));
    assert!(placeholders(&h).is_empty());
}

/// ts: a persisted response never shows a stale placeholder
#[test]
fn a_persisted_response_never_shows_a_stale_placeholder() {
    let steps = [generate("running", json!({ "detail": "9:16" }))];
    let h = mount(host(json!([{
        "id": "assistant-1", "role": "assistant", "content": "Done.", "createdAt": 1,
        "timeline": saved_timeline("failed", &steps),
    }])));
    assert!(all_text(&h).contains("Done."));
    assert!(placeholders(&h).is_empty());
}

/// ts: Reduce Motion renders the still pose
#[test]
fn reduce_motion_renders_the_still_pose() {
    let steps = [generate("running", json!({ "detail": "3:4" }))];
    let mut fake = live(&steps);
    fake.reduced = true;
    let h = mount(fake);
    assert_eq!(placeholders(&h), ["Generating image, 3:4"]);
    assert!(!scanning(&h) && drawn(&h, "lens-still"));
    assert!(scanning(&mount(live(&steps))));
}

/// ts: turning Reduce Motion on or off while an image generates switches the pose in place
#[test]
fn turning_reduce_motion_on_or_off_while_an_image_generates_switches_the_pose_in_place() {
    let mut h = mount(live(&[generate("running", json!({ "detail": "3:4" }))]));
    let frame = h.by_name("Generating image, 3:4").expect("placeholder").key().to_owned();
    assert!(scanning(&h));
    change(&mut h, |s| s.reduced = true);
    assert!(!scanning(&h));
    change(&mut h, |s| s.reduced = false);
    assert!(scanning(&h));
    assert_eq!(h.by_name("Generating image, 3:4").expect("placeholder").key(), frame);
}

/// ts: an arriving image is revealed in the placeholder, then shown as an ordinary attachment
#[test]
fn an_arriving_image_is_revealed_in_the_placeholder_then_shown_as_an_ordinary_attachment() {
    let step = |status: &str| [generate(status, json!({ "detail": "16:9" }))];
    let name = "Generated image.png";
    let mut fake = live(&step("running"));
    fake.reduced = true;
    set_images(&mut fake, &[("earlier-image", name, None)]);
    let mut h = mount(fake);
    assert_eq!(placeholders(&h), ["Generating image, 16:9"]);
    assert_eq!(previews(&h, name), 1, "an image not placed on this call is never its result");
    assert!(!reveals(&h, "tool-1"));

    let both = [("earlier-image", name, None), ("new-image", name, Some("call-1"))];
    change(&mut h, |s| set_images(s, &both));
    assert!(reveals(&h, "tool-1"), "the image is revealed inside the placeholder");
    assert_eq!(previews(&h, name), 1, "the revealed image is not also in the attachment grid");

    change(&mut h, |s| set_steps(s, &step("completed")));
    assert_eq!(placeholders(&h), ["Generating image, 16:9"], "completion does not cut the reveal short");
    wait(&mut h, 3_000.0);
    assert!(placeholders(&h).is_empty());
    assert_eq!(previews(&h, name), 2);
}

/// ts: a failed call drops its placeholder without an image
#[test]
fn a_failed_call_drops_its_placeholder_without_an_image() {
    let step = |status: &str| [generate(status, json!({ "detail": "1:1" }))];
    let mut h = mount(live(&step("running")));
    assert_eq!(placeholders(&h), ["Generating image, 1:1"]);
    change(&mut h, |s| set_steps(s, &step("failed")));
    assert!(placeholders(&h).is_empty());
    change(&mut h, |s| set_steps(s, &step("completed")));
    assert!(placeholders(&h).is_empty());
}

/// ts: parallel calls each reveal only their own image, once, and never a display_image result
#[test]
fn parallel_calls_each_reveal_only_their_own_image_once_and_never_a_display_image_result() {
    let steps = |first: &str, second: &str| {
        [
            generate(first, json!({ "detail": "16:9" })),
            tool(1, "generate_image", second, json!({ "detail": "1:1", "startedAt": START })),
            tool(2, "display_image", "completed", json!({})),
        ]
    };
    let mut fake = live(&steps("running", "running"));
    fake.reduced = true;
    let mut h = mount(fake);
    assert_eq!(placeholders(&h).len(), 2);

    // Out of order: the second call's image and a display_image result land first.
    let shown = ("from-display", "Shown.webp", Some("call-3"));
    let second = ("from-call-2", "Second.png", Some("call-2"));
    change(&mut h, |s| set_images(s, &[shown, second]));
    assert!(!reveals(&h, "tool-1"), "the first call keeps scanning");
    assert!(reveals(&h, "tool-2"));
    assert_eq!(previews(&h, "Shown.webp"), 1, "display_image results are never claimed");

    change(&mut h, |s| {
        set_images(s, &[shown, second, ("from-call-1", "First.gif", Some("call-1"))]);
        set_steps(s, &steps("running", "completed"));
    });
    assert!(reveals(&h, "tool-1") && reveals(&h, "tool-2"));
    let arrived = |h: &H, step: &str| {
        h.state().ui.image_slots.entries[step].arrived.as_ref().map(|image| image.id.clone()).expect("arrived")
    };
    assert_eq!((arrived(&h, "tool-1"), arrived(&h, "tool-2")), ("from-call-1".to_owned(), "from-call-2".to_owned()));
    assert_eq!((previews(&h, "First.gif"), previews(&h, "Second.png")), (0, 0));

    change(&mut h, |s| set_steps(s, &steps("completed", "completed")));
    wait(&mut h, 3_000.0);
    assert!(placeholders(&h).is_empty());
    for name in ["First.gif", "Second.png", "Shown.webp"] {
        assert_eq!(previews(&h, name), 1, "{name}");
    }
}

/// ts: an arrived image keeps revealing even if the live list briefly drops it
#[test]
fn an_arrived_image_keeps_revealing_even_if_the_live_list_briefly_drops_it() {
    let step = |status: &str| [generate(status, json!({ "detail": "4:3" }))];
    let mut fake = live(&step("running"));
    fake.reduced = true;
    set_images(&mut fake, &[("img-a", "Generated image.png", Some("call-1"))]);
    let mut h = mount(fake);
    assert!(reveals(&h, "tool-1"));
    change(&mut h, |s| {
        s.snapshot.streaming_artifacts.clear();
        set_steps(s, &step("completed"));
    });
    assert_eq!(placeholders(&h), ["Generating image, 4:3"]);
    assert!(reveals(&h, "tool-1"), "never back to scanning");
}

/// ts: a call's extra images wait for its reveal, then all show at the call's row before later text
#[test]
fn a_calls_extra_images_wait_for_its_reveal_then_all_show_at_the_calls_row_before_later_text() {
    let step = |status: &str| [generate(status, json!({ "detail": "1:1", "contentOffset": 0 }))];
    let mut fake = live_text("After the image.", &step("running"));
    fake.reduced = true;
    set_images(&mut fake, &[("one", "One.png", Some("call-1")), ("two", "Two.png", Some("call-1"))]);
    let mut h = mount(fake);
    assert_eq!(placeholders(&h).len(), 1);
    assert_eq!(previews(&h, "Two.png"), 0, "held until the reveal ends");
    assert!(top_of(&h, "Generating image, 1:1") < prose_tops(&h)[0], "the placeholder sits at its row");

    change(&mut h, |s| set_steps(s, &step("completed")));
    wait(&mut h, 3_000.0);
    assert!(placeholders(&h).is_empty());
    let one = h.by_role("button", "Open One.png preview").expect("one").info.rect;
    let two = h.by_role("button", "Open Two.png preview").expect("two").info.rect;
    assert!((one[1], one[0]) < (two[1], two[0]), "{one:?} {two:?}");
    assert!(two[1] < prose_tops(&h)[0]);
}

/// ts: a settled reply draws each generated image at its generate_image row
#[test]
fn a_settled_reply_draws_each_generated_image_at_its_generate_image_row() {
    let h = mount(settled(
        "First. Then more.",
        &[generate("completed", json!({ "contentOffset": 6, "detail": "16:9" }))],
        &[picture("gen", "Generated image.png"), picture("upload", "Shown.png")],
        Some(json!([{ "attachmentId": "gen", "toolCallId": "call-1" }])),
    ));
    let later = top_of(&h, "Then more.");
    assert!(preview_top(&h, "Generated image.png") < later, "anchored before later text");
    assert!(later < preview_top(&h, "Shown.png"), "unplaced images stay trailing");
}

/// ts: a shown image stays at its display_image row while later text streams in below it
#[test]
fn a_shown_image_stays_at_its_display_image_row_while_later_text_streams_in_below_it() {
    let mut fake = live_text("Before.", &[shown_by(0, "display_image", 7)]);
    set_images(&mut fake, &[("shown", "Shown.png", Some("call-1"))]);
    let mut h = mount(fake);
    change(&mut h, |s| s.snapshot.streaming_text = Some("Before. And this streamed after it.".to_owned()));
    wait(&mut h, 1_000.0);
    let prose = prose_tops(&h);
    assert_eq!(prose.len(), 2, "the text before and after the call are separate rows");
    let shown = preview_top(&h, "Shown.png");
    assert!(prose[0] < shown && shown < prose[1], "{prose:?} {shown}");
}

/// ts: a reply saved without image placements still draws shown and shared images at their calls
#[test]
fn a_reply_saved_without_image_placements_still_draws_shown_and_shared_images_at_their_calls() {
    // The host keeps shared images ahead of shown ones in the saved list.
    let h = mount(settled(
        "First. Second. Third.",
        &[shown_by(0, "display_image", 7), shown_by(1, "share_image", 15)],
        &[picture("shared_1", "Shared.png"), picture("shown", "Shown.png")],
        None,
    ));
    let (shown, shared) = (preview_top(&h, "Shown.png"), preview_top(&h, "Shared.png"));
    let (second, third) = (top_of(&h, "Second."), top_of(&h, "Third."));
    assert!(shown < second, "shown image before the text after its call");
    assert!(second < shared, "shared image after the text before its call");
    assert!(shared < third, "shared image before the text after its call");
}

/// ts: a saved reply whose images do not pair one for one with its calls keeps them trailing
#[test]
fn a_saved_reply_whose_images_do_not_pair_one_for_one_with_its_calls_keeps_them_trailing() {
    // Two display calls but one image: which call owns it is unknown.
    let h = mount(settled(
        "First. Second. Third.",
        &[shown_by(0, "display_image", 7), shown_by(1, "display_image", 13)],
        &[picture("shown", "Shown.png")],
        None,
    ));
    assert!(top_of(&h, "Third.") < preview_top(&h, "Shown.png"));
}

/// ts: adjacent image and recording calls keep media in call order, live and saved
#[test]
fn adjacent_image_and_recording_calls_keep_media_in_call_order_live_and_saved() {
    for image_first in [false, true] {
        let (image_order, recording_order) = if image_first { (0, 1) } else { (1, 0) };
        let image_step = shown_by(image_order, "display_image", 0);
        let mut recording_step = shown_by(recording_order, "browser_recording_stop", 0);
        recording_step["recording"] = json!({
            "id": "recording-0f1e2d3c-4b5a-4678-9abc-def012345678",
            "mimeType": "video/mp4", "sizeBytes": 100, "durationMs": 2000,
        });
        let steps = if image_first { [image_step, recording_step] } else { [recording_step, image_step] };
        let call = format!("call-{}", image_order + 1);
        let mut fake = live_text("After both calls.", &steps);
        // The card itself is the browser feature's, tested there; this is where it goes.
        fake.recording_view = Some(Rc::new(|key, _| {
            rune::el().key(format!("{key}-card")).role("region").label("Browser recording, 0:02").size(200.0, 60.0)
        }));
        set_images(&mut fake, &[("photo", "Ordered.png", Some(&call))]);
        let mut h = mount(fake);
        let in_order = |h: &H| {
            let photo = h.by_role("button", "Open Ordered.png preview").expect("photo");
            let video = h.by_role("region", "Browser recording, 0:02").expect("recording");
            assert_eq!(
                photo.info.rect[1] < video.info.rect[1],
                image_first,
                "the timeline, not media type, sets the order"
            );
            (photo.key().to_owned(), video.key().to_owned())
        };
        let before = in_order(&h);
        change(&mut h, |s| {
            s.snapshot.timeline = None;
            s.snapshot.streaming_text = None;
            s.snapshot.streaming_artifacts.clear();
            s.snapshot.streaming_artifact_placements.clear();
            s.snapshot.messages = messages(json!([{
                "id": "assistant-1", "role": "assistant", "content": "After both calls.", "createdAt": 1,
                "timeline": saved_timeline("completed", &steps),
                "attachments": [picture("photo", "Ordered.png")],
                "imagePlacements": [{ "attachmentId": "photo", "toolCallId": call }],
            }]));
        });
        assert_eq!(in_order(&h), before, "the picture and the recording keep their elements across settlement");
    }
}

/// ts: same-offset shown, shared and generated images follow call order rather than attachment order
#[test]
fn same_offset_shown_shared_and_generated_images_follow_call_order_rather_than_attachment_order() {
    let h = mount(settled(
        "After all images.",
        &[shown_by(0, "display_image", 0), shown_by(1, "share_image", 0), shown_by(2, "generate_image", 0)],
        &[picture("generated", "Generated.png"), picture("shared_1", "Shared.png"), picture("shown", "Shown.png")],
        Some(json!([
            { "attachmentId": "shown", "toolCallId": "call-1" },
            { "attachmentId": "shared_1", "toolCallId": "call-2" },
            { "attachmentId": "generated", "toolCallId": "call-3" },
        ])),
    ));
    let mut at: Vec<([f32; 2], &str)> = ["Generated.png", "Shared.png", "Shown.png"]
        .into_iter()
        .map(|name| {
            let rect = h.by_role("button", &format!("Open {name} preview")).expect(name).info.rect;
            ([rect[1], rect[0]], name)
        })
        .collect();
    at.sort_by(|a, b| a.0.partial_cmp(&b.0).expect("finite"));
    assert_eq!(at.iter().map(|(_, name)| *name).collect::<Vec<_>>(), ["Shown.png", "Shared.png", "Generated.png"]);
}

/// ts: elapsed time counts from the step's own start, so a remount keeps it
#[test]
fn elapsed_time_counts_from_the_steps_own_start_so_a_remount_keeps_it() {
    let started = START - 12_000.0;
    let h = mount(live(&[generate("running", json!({ "startedAt": started, "updatedAt": started }))]));
    assert!(all_text(&h).contains("Generating · 12s"), "{}", all_text(&h));
}

/// ts: an arriving image keeps its stopped elapsed caption when another running label ticks
#[test]
fn an_arriving_image_keeps_its_stopped_elapsed_caption_when_another_running_label_ticks() {
    // The other label is a second call still generating: the Bot status line is another feature's.
    let started = START - 29_000.0;
    let mut h = mount(live(&[
        generate("running", json!({ "startedAt": started })),
        tool(1, "generate_image", "running", json!({ "startedAt": started })),
    ]));
    assert_eq!(all_text(&h).matches("Generating · 29s").count(), 2, "{}", all_text(&h));
    change(&mut h, |s| set_images(s, &[("result", "Result.png", Some("call-1"))]));
    // Within the reveal, past a caption second.
    let tick = 1_000.0;
    h.update(|s, _| s.now += tick);
    assert!(all_text(&h).contains("Generating · 29s"), "arrival freezes the image's elapsed time");
    assert!(all_text(&h).contains("Generating · 30s"), "the other label continues ticking");
}
