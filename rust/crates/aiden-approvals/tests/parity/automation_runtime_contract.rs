//! port-of: main/services/assistant/automation-runtime-contract.test.ts

use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::{
    ApprovalOutcome, ApprovalRequest, ToolApprovalCoordinator, tool_approval_block_reason,
};

/// ts: declining an attended automation proposal tells the model to stop and hand back
#[test]
fn declining_an_attended_automation_proposal_tells_the_model_to_stop_and_hand_back() {
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&prompts);
    let approvals = ToolApprovalCoordinator::new(
        Box::new(move |prompt| {
            sink.lock().unwrap().push(prompt.approval_id.clone());
            Ok(())
        }),
        None,
        None,
        None,
    );
    let pending = approvals.request(
        ApprovalRequest {
            stream_id: "stream-1".into(),
            tool_call_id: "call-1".into(),
            tool_name: "schedule_task".into(),
            summary: "Create automation".into(),
            ..ApprovalRequest::default()
        },
        None,
        None,
    );
    let id = prompts.lock().unwrap()[0].clone();
    approvals.decide(&id, false, None, None);
    let outcome = pending.outcome().expect("settled");
    assert_eq!(outcome, ApprovalOutcome::Denied);

    let declined = tool_approval_block_reason(outcome, true);
    for part in ["declined this automation", "Do not retry", "what else should we do?"] {
        assert!(declined.contains(part), "{declined}");
    }
    // Other denials and non-decisions do not claim an automation was declined.
    for other in [ApprovalOutcome::Cancelled, ApprovalOutcome::Detached, ApprovalOutcome::Unavailable] {
        assert!(!tool_approval_block_reason(other, true).contains("declined this automation"));
    }
    assert!(!tool_approval_block_reason(ApprovalOutcome::Denied, false).contains("declined this automation"));
}
