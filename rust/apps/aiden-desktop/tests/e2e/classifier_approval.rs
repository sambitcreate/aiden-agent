//! port-of: renderer/components/classifier-approval.test.tsx
//!
//! The classification cases run in `features/approvals/tests/parity/classifier_approval.rs`.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_approvals::PendingApproval;
use aiden_json::json;
use aiden_tools::coding::summarize_tool_call;

/// ts: image approval renders the entire prompt with the recipient and reference disclosure
#[test]
fn image_approval_renders_the_entire_prompt_with_the_recipient_and_reference_disclosure() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let prompt = format!("{}PRIVATE-LATE-PROMPT <script>unsafe()</script>\nFinal line", "x".repeat(3_000));
    let call = json!({ "provider": "studio", "model": "canvas", "prompt": prompt });
    let summary = format!("{} Reference image: attached drawing.", summarize_tool_call("generate_image", &call));
    let mut pending = PendingApproval::new("image", "generate_image", &summary);
    let shown = pending.clone();
    app.h.update(|s, _| s.approvals.present(shown, 1));
    app.pump();

    let text = app.h.by_key("approval-summary").and_then(|node| node.info.text.clone()).expect("the disclosure");
    for part in [
        "studio/canvas",
        "PRIVATE-LATE-PROMPT <script>unsafe()</script>",
        "Final line",
        "Reference image: attached drawing",
    ] {
        assert!(text.contains(part), "{part}");
    }
    assert!(app.button("Allow once").is_some());

    // The same request seen from a place that may not allow it.
    pending.approval_id = "image-remote".to_owned();
    pending.can_allow = false;
    app.h.update(|s, _| s.approvals.present(pending, 1));
    app.pump();
    assert!(app.button("Allow once").is_none());
    assert!(app.button("Deny").is_some());
}
