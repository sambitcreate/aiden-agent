//! port-of: renderer/components/review-panel.test.tsx
//!
//! The footer of a turn that changed files. The review panel's own cases are ported beside it.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::turn_checkpoint::RollbackStep;
use aiden_theme::ChatViewStyle;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::{H, all_text, change, host, mount, wait};

const REFUSED: &str = "Rollback is blocked because files or HEAD changed after this turn finished. View the turn diff \
                       or copy a reverse patch instead.";

fn checkpoint(files: u64, additions: u64, deletions: u64) -> Value {
    json!({
        "version": 1, "turnId": "turn-1",
        "preRef": "refs/aiden/checkpoints/chat-1/turn-1/pre",
        "postRef": "refs/aiden/checkpoints/chat-1/turn-1/post",
        "preCommit": "a".repeat(40), "postCommit": "b".repeat(40),
        "fileCount": files, "additions": additions, "deletions": deletions,
        "hasChanges": files > 0, "capturedAt": 5
    })
}

fn chat(reply: Value) -> FakeHost {
    let mut message = json!({ "id": "a1", "role": "assistant", "content": "Done.", "createdAt": 2 });
    message.as_object_mut().unwrap().extend(reply.as_object().unwrap().clone());
    let mut host = host(json!([{ "id": "u1", "role": "user", "content": "Do it", "createdAt": 1 }, message]));
    host.snapshot.turn_checkpoints = true;
    host
}

fn changed() -> FakeHost {
    chat(json!({ "model": "test-model", "turnCheckpoint": checkpoint(2, 5, 1) }))
}

fn press(h: &mut H, name: &str) {
    let button = h.by_role("button", name).unwrap_or_else(|| panic!("the {name} button in {}", all_text(h)));
    h.click_node(&button);
    h.settle();
}

fn shows(h: &H, name: &str) -> bool {
    h.by_role("button", name).is_some()
}

const COUNTS: &str = "2 files changed, 5 added and 1 removed lines";

/// ts: TurnFooter opens turn diff in one click and surfaces blocked rollback alternatives
#[test]
fn the_footer_opens_the_diff_in_one_press_and_offers_what_is_left_when_a_rollback_is_refused() {
    for view in [ChatViewStyle::Classic, ChatViewStyle::Cards] {
        let mut host = changed();
        host.chat_view_style = view;
        let mut h = mount(host);
        let text = all_text(&h);
        for part in ["2 files", "+5", "\u{2212}1", "Rollback"] {
            assert!(text.contains(part), "{part} in {text}");
        }
        press(&mut h, COUNTS);
        assert_eq!(h.state().turn_checkpoint_presses, ["diff:turn-1"]);

        // Nothing is asked of the app before the second step.
        press(&mut h, "Rollback");
        assert!(all_text(&h).contains("Restore pre-turn files?") && !shows(&h, "Rollback"));
        press(&mut h, "Cancel");
        assert!(!all_text(&h).contains("Restore pre-turn files?"));
        press(&mut h, "Rollback");
        assert_eq!(h.state().turn_checkpoint_presses.len(), 1);
        press(&mut h, "Confirm");
        assert_eq!(h.state().turn_checkpoint_presses[1..], ["rollback:turn-1"]);

        change(&mut h, |s| s.ui.set_rollback_step("turn-1", RollbackStep::RollingBack));
        assert!(!shows(&h, "Confirm") && all_text(&h).contains("Rolling back\u{2026}"));

        change(&mut h, |s| s.ui.set_rollback_step("turn-1", RollbackStep::Blocked(REFUSED.to_owned())));
        assert!(all_text(&h).contains(REFUSED) && shows(&h, "Rollback"));
        press(&mut h, "View turn diff");
        press(&mut h, "Copy reverse patch");
        assert_eq!(h.state().turn_checkpoint_presses[2..], ["diff:turn-1", "copy:turn-1"]);
        assert!(!shows(&h, "Copied patch"), "the app has not copied it yet");
        change(&mut h, |s| {
            let now = s.now;
            s.ui.reverse_patch_copied("turn-1", now);
        });
        assert!(shows(&h, "Copied patch"));
        wait(&mut h, 2_000.0);
        assert!(shows(&h, "Copy reverse patch"));

        // Asking again takes the old answer away.
        press(&mut h, "Rollback");
        assert!(!all_text(&h).contains(REFUSED));
        change(&mut h, |s| s.ui.set_rollback_step("turn-1", RollbackStep::Done));
        assert!(all_text(&h).contains("Rolled back") && !shows(&h, "Rollback"));
        assert!(shows(&h, COUNTS), "its diff can still be read");
    }
}

#[test]
fn a_saved_rollback_shows_and_a_failure_can_be_tried_again() {
    let mut rolled_back = checkpoint(1, 0, 0);
    rolled_back["rolledBackAt"] = json!(9);
    let h = mount(chat(json!({ "turnCheckpoint": rolled_back })));
    assert!(all_text(&h).contains("Rolled back") && !shows(&h, "Rollback"));
    assert!(shows(&h, "1 file changed"));

    let mut h = mount(changed());
    let failure = "The checkpoint references for this turn are no longer available.";
    change(&mut h, |s| s.ui.set_rollback_step("turn-1", RollbackStep::Failed(failure.to_owned())));
    assert!(h.by_role("alert", "").is_some() || all_text(&h).contains(failure));
    assert!(shows(&h, "Rollback") && !shows(&h, "Copy reverse patch"));
    let cut = "This turn's patch is too large to copy.";
    change(&mut h, |s| {
        s.ui.set_rollback_step("turn-1", RollbackStep::Blocked(REFUSED.to_owned()));
        s.ui.set_turn_checkpoint_note("turn-1", Some(cut.to_owned()));
    });
    let text = all_text(&h);
    assert!(text.contains(REFUSED) && text.contains(cut));
}

#[test]
fn only_a_turn_that_changed_files_in_a_workspace_here_has_the_actions() {
    let unchanged = chat(json!({ "turnCheckpoint": checkpoint(0, 0, 0) }));
    let mut malformed = checkpoint(2, 5, 1);
    malformed["preRef"] = json!("refs/heads/main");
    let malformed = chat(json!({ "turnCheckpoint": malformed }));
    let mut elsewhere = changed();
    elsewhere.snapshot.turn_checkpoints = false;
    for host in [chat(json!({})), unchanged, malformed, elsewhere] {
        assert!(!shows(&mount(host), "Rollback"));
    }
    // Without any other fact, and without a word of text, the turn still has them.
    let mut h = mount(chat(json!({ "content": "", "turnCheckpoint": checkpoint(2, 5, 1) })));
    assert!(shows(&h, COUNTS));
    press(&mut h, "Rollback");
    press(&mut h, "Confirm");
    assert_eq!(h.state().turn_checkpoint_presses, ["rollback:turn-1"]);
}

/// The question takes the place of the button it came from, so the keyboard goes with it.
#[test]
fn the_keyboard_reaches_both_steps() {
    let mut h = mount(changed());
    h.focus("turn-checkpoint-turn-1-rollback");
    h.press("Enter");
    h.settle();
    h.press("Enter");
    h.settle();
    assert!(shows(&h, "Rollback") && h.state().turn_checkpoint_presses.is_empty(), "Return meets Cancel first");
    assert!(h.state().ui.turn_checkpoints.contains_key("turn-1"), "it was asked and taken back");
    h.press("Enter");
    h.settle();
    assert!(all_text(&h).contains("Restore pre-turn files?"), "and the button has the keyboard again");
}
