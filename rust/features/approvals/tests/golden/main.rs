//! Tree, rect and pixel goldens against the React reference (nextest `binary(golden)`,
//! `cargo xtask test --profile golden`).
//!
//! Each story mounts at the manifest's viewport with [`Harness::mount_golden`] (2x, the golden
//! render contract) and compares its accessibility tree, keyed rects and pixels with the React
//! capture under `rust/parity/reference/composer-view/<story>/aiden-<light|dark>-14/`.
//! `AIDEN_SNAP_DIR=<dir>` also writes an offscreen PNG per story.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use aiden_approvals::card_model::{CommandReading, CommandTag};
use aiden_core::EnvSnapshot;
use aiden_feature_approvals::fake::{FakeApprovalsHost, view};
use aiden_feature_approvals::{ApprovalStatus, ApprovalsState, PendingApproval};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story};
use aiden_shared::tool_approval_preview::tool_approval_preview;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

const SHARD: &str = "composer-view";

fn golden(story: &str, state: impl Fn() -> ApprovalsState) {
    let env = EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let manifest = StoryManifest::load(SHARD, story);
    let window = manifest.windows()[0];
    for dark in [false, true] {
        let mut host = FakeApprovalsHost::new(state());
        host.reduced = true;
        host.window_height = Some(window.viewport.1);
        let mut h = Harness::mount_golden(host, view, window.viewport, dark);
        h.update(|_, _| {});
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

fn presented(pending: PendingApproval) -> ApprovalsState {
    // The stories render `ChatApprovalCard` without `keyboardShortcuts` (its default `false`),
    // so neither button shows the ⌘⌫ / ⌘↩ hint.
    let mut state = ApprovalsState { keyboard_shortcuts: false, ..ApprovalsState::default() };
    state.present(pending, 1);
    state
}

#[test]
fn approval_card_command() {
    golden("approval-card-command", || {
        let mut pending = PendingApproval::new("a1", "run_command", "Run the test suite");
        pending.preview =
            tool_approval_preview("run_command", &aiden_json::json!({ "command": "npm test -- --watch=false" }));
        pending.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Workspace];
        pending.reading = Some(CommandReading {
            explanation: Some("Runs the project's tests once.".to_owned()),
            tags: vec![CommandTag { label: "Runs scripts".to_owned(), tone: "neutral" }],
        });
        presented(pending)
    });
}

#[test]
fn approval_card_diff() {
    golden("approval-card-diff", || {
        let mut pending = PendingApproval::new("a2", "edit_file", "Edit src/app.ts");
        pending.preview = tool_approval_preview(
            "edit_file",
            &aiden_json::json!({ "path": "src/app.ts", "old_string": "const port = 3000;", "new_string": "const port = 8080;" }),
        );
        presented(pending)
    });
}

#[test]
fn approval_card_answered() {
    golden("approval-card-answered", || ApprovalsState {
        answered: Some(ApprovalStatus::Allow { scope: None, workspace_always: false }),
        ..ApprovalsState::default()
    });
}
