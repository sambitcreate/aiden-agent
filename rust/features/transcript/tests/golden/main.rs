//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Every story mounts under the 2x golden contract (`Harness::mount_golden`) with the data its
//! React story (`rust/tools/reference-shots/stories/transcript-view/<story>.jsx`) renders, and
//! `assert_story` compares tree, rects and pixels with the React references captured from the
//! real renderer under `rust/parity/reference/transcript-view/<story>/<variant>/`.
//! `AIDEN_SNAP_DIR=<dir>` also writes the Rune render per story and scheme.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests fail loudly")]

use aiden_core::EnvSnapshot;
use aiden_feature_transcript::fakes::{FakeHost, solid_image};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story, reference_dir, story_fixture};
use rune::{Cx, El};
use serde_json::{Value, json};

const SHARD: &str = "transcript-view";

fn view(s: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    aiden_feature_transcript::view(s, cx)
}

/// Mounts the story under the 2x golden contract and asserts tree, rects and pixels against React.
fn golden_story(story: &str, make: impl Fn() -> FakeHost, act: impl Fn(&mut Harness<FakeHost>)) {
    let env = EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let manifest = StoryManifest::load(SHARD, story);
    let _ = story_fixture(SHARD, story);
    for window in manifest.windows() {
        for dark in [false, true] {
            let mut host = make();
            host.dark = dark;
            host.reduced = true;
            aiden_feature_transcript::sync(&mut host);
            let mut hx = Harness::mount_golden(host, view, window.viewport, dark);
            hx.update(|_, _| {});
            act(&mut hx);
            hx.settle();
            let variant = window.variant(dark);
            if let Some(snaps) = env.get("AIDEN_SNAP_DIR") {
                let _ =
                    hx.snap_to(std::path::Path::new(snaps).join(format!("w2-transcript-view-{story}-{variant}.png")));
            }
            assert_story(&mut hx, SHARD, story, &variant, false);
        }
    }
}

fn host(messages: Value) -> FakeHost {
    FakeHost::new("chat-golden", FakeHost::messages(messages))
}

fn prompt(content: &str) -> Value {
    json!({ "id": "user-1", "role": "user", "content": content, "createdAt": 1 })
}

fn still(_: &mut Harness<FakeHost>) {}

#[test]
fn empty_chat() {
    golden_story("empty-chat", || host(json!([])), still);
}

const LONG_MARKDOWN: &str = "## Release checklist\n\nBefore tagging, confirm the **build** is green and the *changelog* names every fix. See [the guide](https://example.com/release).\n\n1. Bump the version in `package.json`.\n2. Run the full test suite.\n3. Tag and push.\n\n- Desktop builds sign on macOS and Linux.\n- The CLI ships from its own lockfile.\n\n> Never tag from a dirty tree.\n\n| Step | Owner |\n| --- | --- |\n| Build | CI |\n| Notes | Release lead |\n";

#[test]
fn long_markdown() {
    golden_story(
        "long-markdown",
        || {
            host(json!([prompt("How do I cut a release?"),
                { "id": "assistant-1", "role": "assistant", "content": LONG_MARKDOWN, "createdAt": 2, "model": "claude-sonnet-4-5",
                  "turnStats": { "version": 1, "startedAt": 0, "finishedAt": 8000,
                    "usage": { "input": 900, "output": 420, "cacheRead": 0, "cacheWrite": 0, "total": 1320, "requests": 1 } } }]))
        },
        still,
    );
}

#[test]
fn code_blocks() {
    golden_story(
        "code-blocks",
        || {
            host(json!([prompt("Show the server entry point."),
                { "id": "assistant-1", "role": "assistant", "createdAt": 2,
                  "content": "The server starts here:\n\n```ts\nimport { serve } from \"./serve.js\";\n\nconst port = Number(process.env.PORT ?? 8080);\nawait serve({ port });\n```\n\nAnd the Rust side:\n\n```rust\nfn main() {\n    println!(\"aiden\");\n}\n```\n" }]))
        },
        still,
    );
}

#[test]
fn image() {
    golden_story(
        "image",
        || {
            let mut h = host(json!([
                { "id": "user-1", "role": "user", "content": "What is in this screenshot?", "createdAt": 1,
                  "attachments": [{ "id": "shot", "name": "screenshot.png", "mimeType": "image/png", "kind": "image", "size": 2048, "data": "iVBORw0KGgo=" },
                                  { "id": "notes", "name": "notes.txt", "mimeType": "text/plain", "kind": "text", "size": 512, "data": "bm90ZXM=" }] },
                { "id": "assistant-1", "role": "assistant", "content": "A settings window with the Appearance pane open.", "createdAt": 2 }]));
            h.images.insert("shot".into(), Some(solid_image(240, 150)));
            h
        },
        still,
    );
}

fn reasoning_host() -> FakeHost {
    host(json!([prompt("Which plan is cheaper?"),
        { "id": "assistant-1", "role": "assistant", "createdAt": 2, "content": "The annual plan is cheaper by two months.",
          "reasoning": "Monthly is 12 × 10 = 120. Annual is 100. The annual plan saves 20, two months of the monthly price." }]))
}

#[test]
fn reasoning_collapsed() {
    golden_story("reasoning-collapsed", reasoning_host, still);
}

#[test]
fn reasoning_expanded() {
    golden_story("reasoning-expanded", reasoning_host, |h| {
        let key = h
            .elements()
            .into_iter()
            .find(|e| e.role == "button" && e.key.as_deref().is_some_and(|k| k.ends_with("-reasoning-header")))
            .and_then(|e| e.key)
            .expect("a reasoning header");
        h.click(&key);
        // The capture parks its pointer in the corner after the press (`stories.mjs:266`).
        h.hover_at(899.0, 899.0);
        h.advance(500.0);
    });
}

#[test]
fn tool_activity() {
    golden_story(
        "tool-activity",
        || {
            let mut h = host(json!([prompt("Check the config and fix the port.")]));
            h.snapshot.streaming_text = Some("Checked the config.\n\n".into());
            h.snapshot.timeline = Some(
                serde_json::from_value(json!({ "version": 3, "generationId": "g", "status": "running", "startedAt": 1, "steps": [
                    { "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file", "label": "Read file",
                      "status": "completed", "startedAt": 1, "updatedAt": 2, "finishedAt": 2, "target": "config.json", "contentOffset": 0 },
                    { "id": "tool-2", "order": 1, "kind": "tool", "toolCallId": "call-2", "toolName": "edit_file", "label": "Edit file",
                      "status": "running", "startedAt": 2, "updatedAt": 2, "target": "server.ts", "contentOffset": 21 } ] }))
                .unwrap(),
            );
            h
        },
        still,
    );
}

#[test]
fn provider_failure() {
    golden_story(
        "provider-failure",
        || {
            let mut h = host(json!([prompt("Summarize the thread."),
                { "id": "assistant-1", "role": "assistant", "content": "", "createdAt": 2,
                  "providerFailure": { "version": 1, "category": "network", "attempts": 2, "retryExhausted": true } }]));
            h.snapshot.failure_actions = Some(aiden_feature_transcript::FailureActions {
                message_id: "assistant-1".into(),
                busy: false,
                switch_model: true,
            });
            h
        },
        still,
    );
}

#[test]
fn streaming_mid_reveal() {
    golden_story(
        "streaming-mid-reveal",
        || {
            let mut h = host(json!([prompt("Explain the follow behaviour.")]));
            h.snapshot.streaming_text =
                Some("The transcript follows the newest line while a reply streams.\n\nScrolling up stops following until you come back near the end, and the jump".into());
            h
        },
        still,
    );
}

#[test]
fn live_tool_steps() {
    golden_story(
        "live-tool-steps",
        || {
            let mut h = host(json!([prompt("Prepare a progress fixture file.")]));
            h.snapshot.streaming_reasoning = Some("Plan the fixture.".into());
            h.snapshot.streaming_text = Some("I will write the fixture now.".into());
            h.live_timeline = Some(
                serde_json::from_value(json!({
                    "version": 3,
                    "generationId": "gen-1",
                    "status": "running",
                    "startedAt": 1,
                    "steps": [
                        {
                            "id": "think-1",
                            "order": 0,
                            "kind": "thinking",
                            "startedAt": 1,
                            "updatedAt": 2,
                            "finishedAt": 2,
                            "contentOffset": 0,
                            "reasoningStartOffset": 0,
                            "reasoningEndOffset": 17
                        },
                        {
                            "id": "tool-1",
                            "order": 1,
                            "kind": "tool",
                            "toolCallId": "write-proof",
                            "toolName": "write_file",
                            "label": "Write file",
                            "status": "completed",
                            "startedAt": 2,
                            "updatedAt": 3,
                            "finishedAt": 3,
                            "target": "fixture.txt",
                            "contentOffset": 29
                        },
                        {
                            "id": "tool-2",
                            "order": 2,
                            "kind": "tool",
                            "toolCallId": "call-1",
                            "toolName": "read_file",
                            "label": "Read file",
                            "status": "completed",
                            "startedAt": 3,
                            "updatedAt": 4,
                            "finishedAt": 4,
                            "target": "src/file_1.rs",
                            "contentOffset": 29
                        },
                        {
                            "id": "tool-3",
                            "order": 3,
                            "kind": "tool",
                            "toolCallId": "call-2",
                            "toolName": "read_file",
                            "label": "Read file",
                            "status": "completed",
                            "startedAt": 4,
                            "updatedAt": 5,
                            "finishedAt": 5,
                            "target": "src/file_2.rs",
                            "contentOffset": 29
                        },
                        {
                            "id": "tool-4",
                            "order": 4,
                            "kind": "tool",
                            "toolCallId": "call-3",
                            "toolName": "read_file",
                            "label": "Read file",
                            "status": "running",
                            "startedAt": 5,
                            "updatedAt": 6,
                            "target": "src/file_3.rs",
                            "contentOffset": 29
                        }
                    ]
                }))
                .unwrap(),
            );
            h
        },
        still,
    );
}

#[test]
fn image_consent() {
    golden_story(
        "image-consent",
        || {
            host(json!([
                prompt("Show diagram"),
                {
                    "id": "reply-1",
                    "role": "assistant",
                    "content": "![Architecture](https://images.example/arch.png)",
                    "createdAt": 2
                }
            ]))
        },
        still,
    );
}

/// 200 messages: the row list windows them (a virtual growth stack), so only the rows near the
/// bottom are built and the transcript mounts without building every row.
#[test]
fn long_chat() {
    golden_story(
        "long-chat",
        || {
            let messages: Vec<Value> = (0..200)
                .map(|i| {
                    if i % 2 == 0 {
                        json!({ "id": format!("user-{i}"), "role": "user", "content": format!("Question {i}"), "createdAt": i })
                    } else {
                        json!({ "id": format!("assistant-{i}"), "role": "assistant", "content": format!("Answer {i}."), "createdAt": i })
                    }
                })
                .collect();
            host(Value::Array(messages))
        },
        still,
    );
}

/// Every story variant directory holds a React `reference.png` (no Rust-only references left).
#[test]
fn every_story_has_a_react_pixel_reference() {
    let root = reference_dir(SHARD, "", "");
    let mut missing = Vec::new();
    let mut stories: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().filter(|e| e.path().is_dir()).collect();
    stories.sort_by_key(std::fs::DirEntry::path);
    for story in stories {
        for variant in std::fs::read_dir(story.path()).unwrap().flatten().filter(|e| e.path().is_dir()) {
            if !variant.path().join("reference.png").exists() {
                missing.push(variant.path().strip_prefix(&root).unwrap().display().to_string());
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} story variants have no React reference.png:\n{}",
        missing.len(),
        missing.join("\n")
    );
}
