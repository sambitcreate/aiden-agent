//! `OutcomeShelf` in a card (`renderer/components/outcome-shelf.tsx`): every pill goes somewhere.
#![allow(clippy::expect_used, reason = "tests fail loudly")]

use std::rc::Rc;

use aiden_rune_test::Harness;
use aiden_theme::ChatViewStyle;
use rune::{col, el};
use serde_json::{Value, json};

use super::outcome_shelf::{outcome_strip_key, outcome_toggle_key};
use super::*;
use crate::fakes::{FakeHost, solid_image};

const CARD: &str = "turn-u1";

fn step(id: &str, tool: &str, status: &str, extra: Value) -> Value {
    let mut step = json!({
        "kind": "tool", "id": id, "order": 1, "toolCallId": format!("tc-{id}"), "toolName": tool, "label": tool,
        "status": status, "startedAt": 10, "updatedAt": 1210, "finishedAt": 1210, "contentOffset": 0,
    });
    if let (Some(step), Value::Object(extra)) = (step.as_object_mut(), extra) {
        step.extend(extra);
    }
    step
}

fn image(id: &str, name: &str) -> Value {
    json!({ "id": id, "kind": "image", "name": name, "mimeType": "image/png", "size": 2048, "data": "AA==" })
}

fn host(steps: Vec<Value>, attachments: Value, subagents: Option<Value>) -> FakeHost {
    let mut reply = json!({
        "id": "a1", "role": "assistant", "content": "Done.", "createdAt": 2, "attachments": attachments,
    });
    if !steps.is_empty() {
        reply["timeline"] = json!({
            "version": 3, "generationId": "g1", "status": "completed", "startedAt": 10, "finishedAt": 40,
            "steps": steps,
        });
    }
    if let Some(subagents) = subagents {
        reply["subagents"] = subagents;
    }
    let prompt = json!({ "id": "u1", "role": "user", "content": "Go", "createdAt": 1 });
    let mut host = FakeHost::new("shelf-chat", FakeHost::messages(json!([prompt, reply])));
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    host.snapshot.subagents_enabled = true;
    crate::sync(&mut host);
    host
}

fn mount(host: FakeHost) -> Harness<FakeHost> {
    Harness::mount(host, |s, cx| crate::view(s, cx), (960.0, 900.0), false)
}

/// Presses the shelf's button named `label`.
#[track_caller]
fn press(h: &mut Harness<FakeHost>, label: &str) {
    let button = h.by_role("button", label).unwrap_or_else(|| panic!("a button named {label:?}"));
    h.click_node(&button);
    h.settle();
}

#[test]
fn an_issue_and_a_check_open_the_work_trace() {
    let checks = step("s1", "run_command", "completed", json!({ "label": "Run command", "detail": "cargo test" }));
    let failed = step("s2", "run_command", "failed", json!({ "label": "Run command", "detail": "ls" }));
    let mut h = mount(host(vec![checks, failed], json!([]), None));
    for pill in ["1 issue", "Checks"] {
        press(&mut h, pill);
        assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "{pill} opens the work trace");
        assert_eq!(h.focused().as_deref(), Some(WORK_TRACE_POPOVER_KEY));
        h.press("Escape");
        h.settle();
        assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_none());
    }
}

#[test]
fn an_image_opens_the_full_view_with_the_turns_other_images() {
    let attachments = json!([
        image("i1", "first.png"),
        { "id": "t1", "kind": "text", "name": "notes.txt", "mimeType": "text/plain", "size": 12, "text": "x" },
        image("i2", "second.png"),
        image("i3", "broken.png"),
    ]);
    let mut fake = host(Vec::new(), attachments, None);
    for id in ["i1", "i2"] {
        fake.images.insert(id.to_owned(), Some(solid_image(8, 8)));
    }
    fake.images.insert("i3".to_owned(), None);
    let mut h = mount(fake);
    // What Aiden cannot draw is a label, not a button.
    for key in ["outcome-file-turn-u1-1", "outcome-file-turn-u1-3"] {
        assert_ne!(h.by_key(key).expect(key).info.role, "button", "{key}");
    }

    let thumb = h.by_key("outcome-image-turn-u1-2").expect("the second image, in the order it was attached");
    assert_eq!(thumb.name(), Some("Open second.png preview"));
    assert_eq!([thumb.info.rect[2], thumb.info.rect[3]], [64.0, 44.0]);
    h.click_node(&thumb);
    h.settle();
    let full = h.state().ui.expanded_image.clone().expect("the full view");
    assert_eq!(full.attachment_id, "i2");
    let names: Vec<&str> = full.gallery.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(names, ["first.png", "second.png"]);
}

#[test]
fn a_recording_pill_goes_to_the_recording_in_the_reply() {
    let recorded = step(
        "s1",
        "browser_record_stop",
        "completed",
        json!({ "recording": { "id": "rec-1", "mimeType": "video/mp4", "durationMs": 4200, "sizeBytes": 9 } }),
    );
    let mut fake = host(vec![recorded], json!([]), None);
    fake.recording_view = Some(Rc::new(|key: &str, _: &aiden_protocol::Value| {
        col()
            .key(key.to_owned())
            .child(el().key(format!("{key}-reveal")).role("button").focusable(true).size(20.0, 20.0))
    }));
    let mut h = mount(fake);
    press(&mut h, "Recording");
    assert_eq!(h.focused().as_deref(), Some("message:a1-recording-s1-reveal"));

    press(&mut h, "Details");
    assert!(h.by_role("button", "Browser recording 4.2s · Open clip").is_some());
}

#[test]
fn an_artifact_opens_the_artifacts_tab_and_a_helper_its_run() {
    let artifact =
        step("s1", "workspace_artifact", "completed", json!({ "label": "Create artifact", "detail": "Launch plan" }));
    let stored = json!({
        "version": 1, "generationId": "g1", "runIds": ["run-1"],
        "items": [{ "runId": "run-1", "label": "Read docs", "role": "scout", "state": "completed" }],
        "total": 1, "completed": 1, "failed": 0, "timedOut": 0, "interrupted": 0,
    });
    let mut h = mount(host(vec![artifact], json!([]), Some(stored)));
    press(&mut h, "Launch plan");
    assert_eq!(h.state().artifacts_opened, 1);
    let pill = h.by_key("outcome-subagent-turn-u1-1").expect("the helper");
    assert_eq!(pill.name(), Some("Read docs"));
    h.click_node(&pill);
    h.settle();
    assert_eq!(h.state().opened_subagents, ["run-1"]);
}

#[test]
fn a_waiting_helper_says_it_needs_you() {
    let stored = json!({
        "version": 1, "generationId": "g1", "runIds": ["run-1", "run-2"], "total": 2, "completed": 2, "failed": 0,
        "timedOut": 0, "interrupted": 0,
    });
    let mut fake = host(Vec::new(), json!([]), Some(stored));
    fake.snapshot.background_subagents = vec![
        serde_json::from_value(json!({
            "version": 2, "runId": "run-2", "groupId": "g", "generationId": "g1", "childId": "c",
            "chatId": "shelf-chat", "workspaceId": "w", "revision": 1, "role": "scout", "label": "Read docs",
            "taskPreview": "Look", "state": "needs_attention", "startedAt": 1, "updatedAt": 2, "modelId": "m",
            "turns": 0, "tools": 0, "tokens": 0, "warnings": [], "depth": 1, "execution": "background",
            "context": "fresh", "authorityRevision": 1,
        }))
        .expect("a run"),
    ];
    let mut h = mount(fake);
    press(&mut h, "1 needs you");
    assert_eq!(h.state().opened_subagents, ["run-2"], "the run that waits opens first");
    press(&mut h, "Details");
    assert!(h.by_role("button", "2 scouts 1 waiting on you").is_some());
}

#[test]
fn details_open_scrolling_cards_and_less_puts_the_strip_back() {
    let edit = |id: &str, path: &str| {
        step(id, "edit_file", "completed", json!({ "target": path, "lineChanges": { "additions": 5, "deletions": 2 } }))
    };
    let mut steps = vec![edit("s1", "src/app.rs"), edit("s2", "src/view.rs"), edit("s3", "README.md")];
    steps.push(step("s4", "run_command", "completed", json!({ "label": "Run", "detail": "cargo test" })));
    steps.push(step("s5", "run_command", "failed", json!({ "label": "Run", "detail": "ls" })));
    for (id, title) in [("s6", "Launch plan"), ("s7", "Budget"), ("s8", "Timeline")] {
        steps.push(step(id, "workspace_artifact", "completed", json!({ "label": "Create", "detail": title })));
    }
    let mut h = mount(host(steps, json!([]), None));
    press(&mut h, "3 files");
    let all = ["src/app.rs", "src/view.rs", "README.md"].map(str::to_owned).to_vec();
    assert_eq!(h.state().review_focus_requests, [(Some("src/app.rs".to_owned()), all)]);

    press(&mut h, "Details");
    assert_eq!(h.focused().as_deref(), Some(outcome_toggle_key(CARD).as_str()), "focus stays on the toggle");
    let names = "3 files changed app.rs, view.rs +1 15 additions, 6 deletions Review";
    let diff = h.by_role("button", names).expect("the diff card");
    assert_eq!(diff.info.rect[2], 244.0);
    assert!(h.by_role("button", "1 issue Inspect work trace").is_some());
    assert!(h.by_role("button", "cargo test Passed · 1.2s").is_some());
    assert!(h.by_role("button", "Launch plan Workspace artifact").is_some());

    // More cards than fit: the buttons move the strip and show only where there is more.
    assert!(h.by_role("button", "Scroll outcomes left").is_none());
    press(&mut h, "Scroll outcomes right");
    assert!(h.state().ui.turn_deck.shelf_offset > 100.0);
    press(&mut h, "Scroll outcomes left");
    assert!(h.state().ui.turn_deck.shelf_offset < 1.0);
    assert!(h.by_key(&outcome_strip_key(CARD)).is_some());

    press(&mut h, "Less");
    assert!(h.by_role("button", "Details").is_some());
    assert!(h.by_key("turn-card-turn-u1").is_some());
}
