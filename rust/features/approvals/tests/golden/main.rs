//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! No React reference is captured for the approval card yet, so each story compares against
//! its Rust-owned `rune-tree.json` under `rust/parity/reference/composer-view/<story>/<variant>/`.
//! `AIDEN_UPDATE_GOLDENS=1` rewrites them; `AIDEN_SNAP_DIR=<dir>` also writes an offscreen PNG.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use aiden_approvals::card_model::{CommandReading, CommandTag};
use aiden_core::EnvSnapshot;
use aiden_feature_approvals::fake::{FakeApprovalsHost, view};
use aiden_feature_approvals::{ApprovalStatus, ApprovalsState, PendingApproval};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{assert_tree, reference_dir};
use aiden_shared::tool_approval_preview::tool_approval_preview;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

const SHARD: &str = "composer-view";

fn golden(story: &str, state: impl Fn() -> ApprovalsState) {
    let env = EnvSnapshot::capture(["AIDEN_UPDATE_GOLDENS", "AIDEN_SNAP_DIR"]);
    for dark in [false, true] {
        let variant = if dark { "dark" } else { "light" };
        let mut host = FakeApprovalsHost::new(state());
        host.reduced = true;
        let mut h = Harness::mount(host, view, (560.0, 520.0), dark);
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

fn presented(pending: PendingApproval) -> ApprovalsState {
    let mut state = ApprovalsState::default();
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
