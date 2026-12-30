//! Tree, rect and pixel goldens against the React reference (nextest `binary(golden)`,
//! `cargo xtask test --profile golden`).
//!
//! Each story mounts at the manifest's viewport with [`Harness::mount_golden`] (2x, the golden
//! render contract) and compares its accessibility tree, keyed rects and pixels with the React
//! capture under `rust/parity/reference/composer-view/<story>/aiden-<light|dark>-14/`.
//! `AIDEN_SNAP_DIR=<dir>` also writes an offscreen PNG per story.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionOption, AskUserQuestionPrompt};
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_core::EnvSnapshot;
use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_feature_composer::fake::{FakeComposerHost, view};
use aiden_feature_composer::{
    ApprovalMode, COMPOSER_INPUT_KEY, SpendingState, SpendingStatus, WorkspaceApprovals, WorkspaceEntry,
};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story};
use aiden_shared::tool_approval_preview::tool_approval_preview;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use rune::ImageCache;

mod slot_host;

use slot_host::SlotHost;

const SHARD: &str = "composer-view";

fn golden(story: &str, setup: impl Fn(&mut Harness<FakeComposerHost>), host: impl Fn() -> FakeComposerHost) {
    golden_with(story, setup, host, view);
}

/// [`golden`] over any composer host and its page.
fn golden_with<S: 'static>(
    story: &str,
    setup: impl Fn(&mut Harness<S>),
    host: impl Fn() -> S,
    view: fn(&S, &mut rune::Cx<S>) -> rune::El,
) {
    let env = EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let manifest = StoryManifest::load(SHARD, story);
    let window = manifest.windows()[0];
    assert_eq!(window.viewport, manifest.viewport.map_or(window.viewport, |(w, h)| (w as f32, h as f32)));
    for dark in [false, true] {
        let mut h = Harness::mount_golden(host(), view, window.viewport, dark);
        h.update(|_, _| {});
        h.settle();
        setup(&mut h);
        // The capture parks the pointer in the last corner (`reference-shots/lib/stories.mjs:266`).
        h.hover_at(window.viewport.0 - 1.0, window.viewport.1 - 1.0);
        h.advance(500.0);
        h.settle();
        // Compare first (a rendered frame names a live region from its text), then write the
        // snapshot even when the comparison failed.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_story(&mut h, SHARD, story, &window.variant(dark), false);
        }));
        if let Some(snaps) = env.get("AIDEN_SNAP_DIR") {
            let variant = if dark { "dark" } else { "light" };
            let dir = std::path::Path::new(snaps);
            let _ = h.snap_to(dir.join(format!("w2-composer-view-{story}-{variant}.png")));
            write_mask(&mut h, window.viewport, dir.join(format!("w2-composer-view-{story}-{variant}-mask.png")));
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}

/// Writes the automatic text and corner mask (white = masked) next to the snapshot, so a
/// reviewer can tell which differing pixels the comparator counts.
fn write_mask<S>(h: &mut Harness<S>, viewport: (f32, f32), path: std::path::PathBuf) {
    let Some(snap) = h.snap() else { return };
    let rects = aiden_rune_test::golden::rune_masks(&h.elements(), [0.0, 0.0, viewport.0, viewport.1]);
    let mask = aiden_rune_test::golden::rect_mask(&rects, snap.width, snap.height, 2.0);
    let rgba: Vec<u8> = mask.iter().flat_map(|&m| if m { [255, 255, 255, 255] } else { [0, 0, 0, 255] }).collect();
    if let Err(err) = (aiden_rune_test::Snap { width: snap.width, height: snap.height, rgba }).write_png(&path) {
        eprintln!("write_mask {}: {err}", path.display());
    }
}

fn workspaces() -> Vec<WorkspaceEntry> {
    ["web", "api", "docs", "infra", "mobile", "design", "notes"]
        .iter()
        .enumerate()
        .map(|(i, name)| WorkspaceEntry::new(name, name, 1_699_000_000_000 - i as i64 * 86_400_000))
        .collect()
}

/// The desktop composer: its workspaces, the mic (`hosts/composer.rs` `voice_input` always
/// answers, so "Start voice input" shows idle) and the argument slash commands
/// (`supports_argument_slash_commands`), as the `--milestone v1.0` references do.
fn base() -> FakeComposerHost {
    let mut host = FakeComposerHost::new().with_workspaces(workspaces(), Some("api"));
    host.voice = Some(aiden_feature_composer::ComposerVoiceInput::default());
    host.supports_argument_slash_commands = true;
    // The story's workspace has no Git worktree source (`slashCommandAvailability`).
    host.unavailable_slash_commands
        .insert("worktree".to_owned(), "This workspace is not an available Git worktree source.".to_owned());
    host
}

/// A chatting composer with the shell's model and thinking slot stand-ins.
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

/// The opaque white 240×150 image the React story stages (`PNG` in `fixtures.jsx`).
fn solid_image(width: u32, height: u32) -> rune::Image {
    let cache = ImageCache::new(std::sync::Arc::new(|| {}));
    let image = cache.rgba(width, height, vec![255u8; (width * height * 4) as usize]);
    // The mips are built on a worker; a picture drawn before they are ready has an empty tile.
    image.wait().expect("a solid image decodes");
    image
}

/// The real approval card the shell docks in the slot (the React story's `ChatApprovalCard`),
/// drawn against the same state as the composer.
fn approval_slot(host: FakeComposerHost) -> SlotHost {
    let mut pending = PendingApproval::new("slot-1", "run_command", "Run command: npm test");
    pending.preview = tool_approval_preview("run_command", &aiden_json::json!({ "command": "npm test" }));
    pending.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat];
    // The story's `ChatApprovalCard` has no `keyboardShortcuts` (default `false`).
    let mut state = ApprovalsState { keyboard_shortcuts: false, ..ApprovalsState::default() };
    state.present(pending, 1);
    SlotHost::new(host, state)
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
        none,
        // The story stages its draft (`initialText`) and leaves the box unfocused.
        || {
            let mut host = chatting();
            host.state.edit = rune::TextEdit::new("Fix the login bug and add a test");
            host
        },
    );
}

#[test]
fn composer_with_attachments() {
    golden("composer-with-attachments", none, || {
        let mut host = chatting();
        host.state.edit = rune::TextEdit::new("What changed here?");
        host.state.attachments = vec![
            {
                let mut a = attachment("a1", "notes.txt", "text/plain", AttachmentKind::Text);
                a.text = Some("notes".into());
                a
            },
            {
                let mut a = attachment("a2", "screenshot.png", "image/png", AttachmentKind::Image);
                a.data = Some("png".to_owned());
                a
            },
        ];
        host.thumbnails.insert("a2".to_owned(), solid_image(240, 150));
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
fn composer_busy_menu() {
    golden(
        "composer-busy-menu",
        |h| {
            let trigger = h.by_key("composer-busy-mode").expect("busy mode trigger");
            h.click_node(&trigger);
        },
        || {
            let mut host = chatting();
            host.snap.is_generating = true;
            host.snap.steer_available = true;
            host.state.edit = rune::TextEdit::new("Then run the tests");
            host
        },
    );
}

#[test]
fn composer_queued() {
    golden("composer-queued", none, || {
        let mut host = chatting();
        host.snap.is_generating = true;
        host.snap.steer_available = true;
        host.snap.queued = vec![
            QueuedChatMessage::text("q1", "Then run the tests"),
            QueuedChatMessage::text("q2", "And open a draft PR"),
        ];
        host
    });
}

#[test]
fn composer_queued_editor() {
    golden(
        "composer-queued-editor",
        |h| {
            let edit = h.by_role("button", "Edit queued message 1").expect("edit queued message");
            h.click_node(&edit);
        },
        || {
            let mut host = chatting();
            host.snap.is_generating = true;
            host.snap.steer_available = true;
            host.snap.queued = vec![
                QueuedChatMessage::text("q1", "Then run the tests"),
                QueuedChatMessage::text("q2", "And open a draft PR"),
            ];
            host
        },
    );
}

#[test]
fn composer_slash_palette() {
    golden(
        "composer-slash-palette",
        |h| {
            h.focus(COMPOSER_INPUT_KEY);
            h.type_text("/");
            // The story's `hover: #slash-option-command-compact`: the pointer moving over the row
            // selects it (`onPointerMove`), and the capture parks the pointer afterwards.
            h.update(|s, _| s.state.slash.selected = Some("slash-option-command-compact".to_owned()));
        },
        || {
            // The story mounts only `ChatCommandHandlers` (`fixtures.jsx:55`), so the app-wide
            // commands are listed as unavailable, and no provider is signed in.
            let mut host = chatting();
            for name in ["assistant", "editor", "environment", "quick-view", "resume", "sidebar", "terminal", "theme"] {
                host.unavailable_slash_commands
                    .insert(name.to_owned(), "This app action is unavailable right now.".to_owned());
            }
            host.unavailable_slash_commands
                .insert("logout".to_owned(), "There is no authenticated provider to sign out.".to_owned());
            host
        },
    );
}

#[test]
fn composer_picker_open() {
    golden(
        "composer-picker-open",
        |h| h.update(aiden_feature_composer::open_picker),
        || {
            let mut host = base();
            host.open_folder_shortcut = Some("⌘⇧O".to_owned());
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
fn composer_approval_slot() {
    golden_with("composer-approval-slot", |_| {}, || approval_slot(chatting()), slot_host::view);
}

#[test]
fn composer_approvals_chip() {
    golden("composer-approvals-chip", none, || {
        let mut host = chatting();
        host.workspace_approvals =
            Some(WorkspaceApprovals { permission: None, approval_mode: Some(ApprovalMode::Auto) });
        host
    });
}

#[test]
fn composer_approvals_menu() {
    golden(
        "composer-approvals-menu",
        |h| {
            let trigger = h.by_key("composer-permission-trigger").expect("approvals chip");
            h.click_node(&trigger);
        },
        || {
            let mut host = chatting();
            host.workspace_approvals =
                Some(WorkspaceApprovals { permission: None, approval_mode: Some(ApprovalMode::Auto) });
            host
        },
    );
}
