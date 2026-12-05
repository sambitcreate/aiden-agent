//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! No React reference is captured for this shard yet (the reference-shots runner only drives
//! component-sink stories), so each story compares against its Rust-owned `rune-tree.json`
//! under `rust/parity/reference/composer-view/<story>/<variant>/`. `AIDEN_UPDATE_GOLDENS=1`
//! rewrites them; `AIDEN_SNAP_DIR=<dir>` also writes an offscreen PNG per story.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionOption, AskUserQuestionPrompt};
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_core::EnvSnapshot;
use aiden_feature_composer::fake::{FakeComposerHost, view};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, SpendingState, SpendingStatus, WorkspaceEntry};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{assert_tree, reference_dir};

const SHARD: &str = "composer-view";

fn golden(story: &str, setup: impl Fn(&mut Harness<FakeComposerHost>), host: impl Fn() -> FakeComposerHost) {
    let env = EnvSnapshot::capture(["AIDEN_UPDATE_GOLDENS", "AIDEN_SNAP_DIR"]);
    for dark in [false, true] {
        let variant = if dark { "dark" } else { "light" };
        let mut h = Harness::mount(host(), view, (720.0, 640.0), dark);
        h.settle();
        setup(&mut h);
        h.settle();
        let dir = reference_dir(SHARD, story, variant);
        let file = dir.join("rune-tree.json");
        let tree = h.tree();
        if env.get("AIDEN_UPDATE_GOLDENS") == Some("1") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&file, serde_json::to_string_pretty(&tree).unwrap() + "\n").unwrap();
        }
        let expected: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&file)
                .unwrap_or_else(|_| panic!("{} is missing: run with AIDEN_UPDATE_GOLDENS=1", file.display())),
        )
        .unwrap();
        assert_tree(&tree, &dir, &expected);
        if let Some(snaps) = env.get("AIDEN_SNAP_DIR") {
            let _ = h.snap_to(std::path::Path::new(snaps).join(format!("w2-composer-view-{story}-{variant}.png")));
        }
    }
}

fn workspaces() -> Vec<WorkspaceEntry> {
    ["web", "api", "docs", "infra", "mobile", "design", "notes"]
        .iter()
        .enumerate()
        .map(|(i, name)| WorkspaceEntry::new(name, name, 1_699_000_000_000 - i as i64 * 86_400_000))
        .collect()
}

fn base() -> FakeComposerHost {
    FakeComposerHost::new().with_workspaces(workspaces(), Some("api"))
}

fn chatting() -> FakeComposerHost {
    let mut host = base();
    host.snap.has_messages = true;
    host.fill_slots = true;
    host
}

fn attachment(id: &str, name: &str, mime: &str, kind: AttachmentKind) -> Attachment {
    Attachment {
        id: id.to_owned(),
        name: name.into(),
        mime_type: mime.to_owned(),
        kind,
        size: 2048.0,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: None,
        extra: Default::default(),
    }
}

fn none(_: &mut Harness<FakeComposerHost>) {}

#[test]
fn composer_empty() {
    golden("composer-empty", none, base);
}

#[test]
fn composer_with_draft() {
    golden(
        "composer-with-draft",
        |h| {
            h.focus(COMPOSER_INPUT_KEY);
            h.type_text("Fix the login bug and add a test");
        },
        chatting,
    );
}

#[test]
fn composer_with_attachments() {
    golden("composer-with-attachments", none, || {
        let mut host = chatting();
        host.state.edit = rune::TextEdit::new("What changed here?");
        host.state.attachments = vec![
            attachment("a1", "notes.txt", "text/plain", AttachmentKind::Text),
            attachment("a2", "screenshot.png", "image/png", AttachmentKind::Image),
        ];
        host
    });
}

#[test]
fn composer_busy() {
    golden("composer-busy", none, || {
        let mut host = chatting();
        host.snap.is_generating = true;
        host.snap.steer_available = true;
        host.state.edit = rune::TextEdit::new("Then run the tests");
        host
    });
}

#[test]
fn composer_queued() {
    golden("composer-queued", none, || {
        let mut host = chatting();
        host.snap.is_generating = true;
        host.snap.queued = vec![
            QueuedChatMessage::text("q1", "Then run the tests"),
            QueuedChatMessage::text("q2", "And open a draft PR"),
        ];
        host
    });
}

#[test]
fn composer_slash_palette() {
    golden(
        "composer-slash-palette",
        |h| {
            h.focus(COMPOSER_INPUT_KEY);
            h.type_text("/");
        },
        chatting,
    );
}

#[test]
fn composer_picker_open() {
    golden("composer-picker-open", |h| h.update(aiden_feature_composer::open_picker), base);
}

#[test]
fn composer_approval_slot() {
    golden("composer-approval-slot", none, chatting);
}

#[test]
fn composer_question() {
    golden(
        "composer-question",
        |h| h.update(aiden_feature_composer::present_question),
        || {
            let mut host = chatting();
            let option = |label: &str, description: &str| AskUserQuestionOption {
                label: label.to_owned(),
                description: description.to_owned(),
            };
            host.snap.question = Some(AskUserQuestionPrompt {
                prompt_id: "prompt-1".to_owned(),
                stream_id: "stream-1".to_owned(),
                tool_call_id: "tool-1".to_owned(),
                questions: vec![
                    AskUserQuestion {
                        question: "Which database should the service use?".to_owned(),
                        header: "Database".to_owned(),
                        multi_select: false,
                        options: vec![
                            option("Postgres (Recommended)", "Matches the rest of the stack"),
                            option("SQLite", "Simplest to run locally"),
                        ],
                    },
                    AskUserQuestion {
                        question: "Which regions?".to_owned(),
                        header: "Regions".to_owned(),
                        multi_select: true,
                        options: vec![option("US", "us-east-1"), option("EU", "eu-west-1")],
                    },
                ],
                expires_at: None,
            });
            host.snap.question_ms_left = Some(84_000);
            host
        },
    );
}

#[test]
fn composer_spending_notice() {
    golden("composer-spending-notice", none, || {
        let mut host = chatting();
        host.snap.spending = Some(SpendingStatus {
            bot_name: Some("Ada".to_owned()),
            bot: true,
            period: "month".to_owned(),
            limit_usd: 20.0,
            extra_usd: 0.0,
            spent_usd: 20.4,
            state: SpendingState::Reached,
        });
        host
    });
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
