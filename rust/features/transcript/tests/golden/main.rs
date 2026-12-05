//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! No React reference is captured for the transcript yet (the reference-shot runner drives the
//! design shard only), so each story compares against its Rust-owned `rune-tree.json` under
//! `rust/parity/reference/transcript-view/<story>/<variant>/`. `AIDEN_UPDATE_GOLDENS=1` rewrites
//! them; `AIDEN_SNAP_DIR=<dir>` also writes an offscreen PNG per story and scheme.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "tests fail loudly")]

use aiden_core::EnvSnapshot;
use aiden_feature_transcript::fakes::{FakeHost, solid_image};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{assert_tree, reference_dir};
use rune::{Cx, El};
use serde_json::{Value, json};

const SHARD: &str = "transcript-view";

fn view(s: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    aiden_feature_transcript::view(s, cx)
}

/// Mounts the story in both schemes, lets `act` interact, then compares and snaps.
fn golden(story: &str, make: impl Fn() -> FakeHost, act: impl Fn(&mut Harness<FakeHost>)) {
    let env = EnvSnapshot::capture(["AIDEN_UPDATE_GOLDENS", "AIDEN_SNAP_DIR"]);
    for dark in [false, true] {
        let variant = if dark { "dark" } else { "light" };
        let mut host = make();
        host.dark = dark;
        host.reduced = true;
        aiden_feature_transcript::sync(&mut host);
        let mut h = Harness::mount(host, view, (900.0, 900.0), dark);
        h.update(|_, _| {});
        act(&mut h);
        h.settle();
        let dir = reference_dir(SHARD, story, variant);
        let file = dir.join("rune-tree.json");
        let tree = h.tree();
        if env.get("AIDEN_UPDATE_GOLDENS") == Some("1") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&file, serde_json::to_string_pretty(&tree).unwrap() + "\n").unwrap();
        }
        let expected: Value = serde_json::from_str(
            &std::fs::read_to_string(&file)
                .unwrap_or_else(|_| panic!("{} is missing: run with AIDEN_UPDATE_GOLDENS=1", file.display())),
        )
        .unwrap();
        assert_tree(&tree, &dir, &expected);
        if let Some(snaps) = env.get("AIDEN_SNAP_DIR") {
            let _ = h.snap_to(std::path::Path::new(snaps).join(format!("w2-transcript-view-{story}-{variant}.png")));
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
    golden("empty-chat", || host(json!([])), still);
}

const LONG_MARKDOWN: &str = "## Release checklist\n\nBefore tagging, confirm the **build** is green and the *changelog* names every fix. See [the guide](https://example.com/release).\n\n1. Bump the version in `package.json`.\n2. Run the full test suite.\n3. Tag and push.\n\n- Desktop builds sign on macOS and Linux.\n- The CLI ships from its own lockfile.\n\n> Never tag from a dirty tree.\n\n| Step | Owner |\n| --- | --- |\n| Build | CI |\n| Notes | Release lead |\n";

#[test]
fn long_markdown() {
    golden(
        "long-markdown",
        || {
            let mut h = host(json!([prompt("How do I cut a release?"),
                { "id": "assistant-1", "role": "assistant", "content": LONG_MARKDOWN, "createdAt": 2, "model": "claude-sonnet-4-5",
                  "turnStats": { "version": 1, "startedAt": 0, "finishedAt": 8000,
                    "usage": { "input": 900, "output": 420, "cacheRead": 0, "cacheWrite": 0, "total": 1320, "requests": 1 } } }]));
            h.snapshot.can_fork = true;
            h
        },
        still,
    );
}

#[test]
fn code_blocks() {
    golden(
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
    golden(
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
    golden("reasoning-collapsed", reasoning_host, still);
}

#[test]
fn reasoning_expanded() {
    golden("reasoning-expanded", reasoning_host, |h| {
        let key = h
            .elements()
            .into_iter()
            .find(|e| e.role == "button" && e.key.as_deref().is_some_and(|k| k.ends_with("-reasoning-header")))
            .and_then(|e| e.key)
            .expect("a reasoning header");
        h.click(&key);
    });
}

#[test]
fn tool_activity() {
    golden(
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
    golden(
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
    golden(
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

/// 200 messages: the row list windows them (a virtual growth stack), so only the rows near the
/// bottom are built and the transcript mounts without building every row.
#[test]
fn long_chat() {
    golden(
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

/// The pixel gap, stated rather than skipped: no React `reference.png` has been captured for this
/// shard yet (`rust/tools/reference-shots/run.mjs` drives only the design shard's component
/// sink, not the per-package `/__reference-story.html` stories), so the goldens above compare
/// the tree with the Rust-owned `rune-tree.json` only and visual parity with React is unverified.
/// `cargo test --test golden -- --ignored` lists every story still missing its reference; drop
/// the `ignore` once the shard's references are captured and its pixels pass.
#[test]
#[ignore = "React pixel references for this shard are not captured yet; visual parity is unverified"]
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
