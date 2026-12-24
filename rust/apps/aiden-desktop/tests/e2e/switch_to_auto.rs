//! port-of: renderer/lib/switch-to-auto.test.tsx
//!
//! The rules for when the offer shows are in `features/approvals/tests/parity/switch_to_auto.rs`.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_approvals::PendingApproval;

const TOOL: &str = "gmail_send_email";

/// ts: the third allow of the same action in a workspace offers Auto, and choosing it saves the Mac's mode
#[test]
fn the_third_allow_of_the_same_action_in_a_workspace_offers_auto_and_choosing_it_saves_the_mode() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        // `#1047` (`origin/main` `renderer/components/onboarding-flow.tsx:2022-2034`) writes
        // `approvalMode: "auto"` onto an uncustomized starter workspace at finish; reset the
        // workspace to follow Settings → Approvals (`Ask`) so this test exercises the repeat nudge
        // (`renderer/lib/switch-to-auto.test.tsx:31-33`).
        aiden_feature_composer::ComposerHost::change_workspace_approvals(
            s,
            aiden_feature_composer::ComposerApprovalsPatch { approval_mode: Some(None), permission: None },
        )
        .expect("follow global mode");
        s.services.settings.set(&aiden_json::json!({ "approvalMode": "ask" })).expect("save Ask");
        s.reload_settings();
        let pending =
            PendingApproval { auto_would_judge: true, ..PendingApproval::new("a-1", TOOL, "Send the update.") };
        s.approvals.present(pending, 1);
    });
    app.pump();
    let workspace_id = app.state().workspaces.iter().find(|w| !w.no_workspace).expect("workspace").id.clone();
    let allow = |app: &mut AppHarness| {
        app.h.update(|s, _| s.turns.workspace_allows.note(&workspace_id, TOOL));
        app.pump();
    };
    allow(&mut app);
    allow(&mut app);
    assert!(app.button("Switch to Auto").is_none(), "two allows offer nothing yet");
    allow(&mut app);
    assert!(app.has_text_containing("You’ve allowed this 3 times since Aiden opened."));

    app.click_button("Switch to Auto");
    app.pump();
    let saved = app.state().services.settings.get().expect("settings");
    assert_eq!(saved.approval_mode.as_deref(), Some("auto"));
    // Switching answers nothing: the person is told this card still waits on them.
    assert!(app.has_text_containing("This card still needs your answer"));
    assert!(app.state().approvals.pending.is_some(), "the card is still there to answer");
    assert!(app.starting_with("button", "Allow").is_some());
    assert!(app.button("Switch to Auto").is_none(), "once in Auto the offer goes");
}
