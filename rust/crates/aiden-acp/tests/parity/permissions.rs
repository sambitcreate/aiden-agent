//! port-of: main/services/acp/permissions.test.ts

use std::sync::Arc;

use aiden_acp::harness::{AcpHostPermission, AcpPermissionClassification, AcpQuestion, AcpQuestionOption};
use aiden_acp::host::{AcpApprovalKind, AcpApprovalOutcome, AcpFileChangeKind};
use aiden_acp::permissions::answer_permission;
use aiden_acp::protocol::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest, ToolCallLocation,
    ToolCallUpdate, ToolKind,
};
use tokio_util::sync::CancellationToken;

use crate::support::RecordingHost;

fn make_request(kind: ToolKind) -> RequestPermissionRequest {
    let options = [
        ("allow_once", PermissionOptionKind::AllowOnce),
        ("allow_always", PermissionOptionKind::AllowAlways),
        ("reject_once", PermissionOptionKind::RejectOnce),
    ]
    .into_iter()
    .map(|(id, k)| PermissionOption { option_id: id.into(), name: id.into(), kind: k, meta: None })
    .collect();
    RequestPermissionRequest {
        session_id: "s".into(),
        tool_call: ToolCallUpdate {
            tool_call_id: "t1".into(),
            title: Some("Do it".into()),
            kind: Some(kind),
            locations: Some(vec![ToolCallLocation { path: "/w/file.ts".into(), line: None }]),
            ..Default::default()
        },
        options,
    }
}

async fn decide(
    kind: ToolKind,
    permission: AcpHostPermission,
    answer: AcpApprovalOutcome,
) -> (Arc<RecordingHost>, String) {
    let host = RecordingHost::new("c", "/w");
    *host.current_permission.lock().unwrap() = permission;
    *host.approval_answer.lock().unwrap() = answer;
    let resp = answer_permission(
        &make_request(kind),
        &AcpPermissionClassification::Approval { warning: None },
        host.as_ref(),
        CancellationToken::new(),
        None,
    )
    .await;
    let chosen = match resp.outcome {
        RequestPermissionOutcome::Selected { option_id } => option_id,
        RequestPermissionOutcome::Cancelled => "cancelled".to_owned(),
    };
    (host, chosen)
}

/// ts: local read-like operations are allowed in every mode without asking
#[tokio::test]
async fn local_read_like_operations_are_allowed_in_every_mode_without_asking() {
    for perm in [AcpHostPermission::Ask, AcpHostPermission::ReadOnly, AcpHostPermission::None] {
        for kind in [ToolKind::Read, ToolKind::Search, ToolKind::Think] {
            let (host, chosen) = decide(kind, perm, AcpApprovalOutcome::AllowOnce).await;
            assert_eq!(chosen, "allow_once", "{kind:?} in {perm:?}");
            assert_eq!(host.approvals.lock().unwrap().len(), 0);
        }
    }
}

/// ts: Full allows mutations and fetches; read-only and no-access refuse them without asking
#[tokio::test]
async fn full_allows_mutations_and_fetches_read_only_and_no_access_refuse_them_without_asking() {
    for kind in [ToolKind::Edit, ToolKind::Execute, ToolKind::Delete, ToolKind::Move, ToolKind::Fetch, ToolKind::Other]
    {
        assert_eq!(decide(kind, AcpHostPermission::Full, AcpApprovalOutcome::AllowOnce).await.1, "allow_once");
        for perm in [AcpHostPermission::ReadOnly, AcpHostPermission::None] {
            let (host, chosen) = decide(kind, perm, AcpApprovalOutcome::AllowOnce).await;
            assert_eq!(chosen, "reject_once", "{kind:?} in {perm:?}");
            assert_eq!(host.approvals.lock().unwrap().len(), 0);
        }
    }
}

/// ts: Ask shows Aiden's approval and maps each answer to the agent's own option
#[tokio::test]
async fn ask_shows_aidens_approval_and_maps_each_answer_to_the_agents_own_option() {
    let (host_exec, chosen_exec) =
        decide(ToolKind::Execute, AcpHostPermission::Ask, AcpApprovalOutcome::AllowOnce).await;
    assert_eq!(chosen_exec, "allow_once");
    assert_eq!(host_exec.approvals.lock().unwrap()[0].kind, AcpApprovalKind::Command);
    assert_eq!(host_exec.approvals.lock().unwrap()[0].paths, vec!["file.ts"]);

    assert_eq!(decide(ToolKind::Edit, AcpHostPermission::Ask, AcpApprovalOutcome::AllowAlways).await.1, "allow_always");
    assert_eq!(decide(ToolKind::Edit, AcpHostPermission::Ask, AcpApprovalOutcome::Reject).await.1, "reject_once");

    let (host_fetch, _) = decide(ToolKind::Fetch, AcpHostPermission::Ask, AcpApprovalOutcome::AllowOnce).await;
    assert_eq!(host_fetch.approvals.lock().unwrap()[0].kind, AcpApprovalKind::Fetch);

    assert_eq!(
        decide(ToolKind::Delete, AcpHostPermission::Ask, AcpApprovalOutcome::AllowOnce)
            .await
            .0
            .approvals
            .lock()
            .unwrap()[0]
            .file_change,
        Some(AcpFileChangeKind::Delete)
    );
    assert_eq!(
        decide(ToolKind::Move, AcpHostPermission::Ask, AcpApprovalOutcome::AllowOnce).await.0.approvals.lock().unwrap()
            [0]
        .file_change,
        Some(AcpFileChangeKind::Move)
    );
    assert_eq!(
        decide(ToolKind::Edit, AcpHostPermission::Ask, AcpApprovalOutcome::AllowOnce).await.0.approvals.lock().unwrap()
            [0]
        .file_change,
        None
    );
    assert_eq!(decide(ToolKind::Edit, AcpHostPermission::Ask, AcpApprovalOutcome::Cancelled).await.1, "reject_once");
}

/// ts: an approval that throws is a refusal
#[tokio::test]
async fn an_approval_that_throws_is_a_refusal() {
    let host = RecordingHost::new("c", "/w");
    *host.fail_approval.lock().unwrap() = true;
    let resp = answer_permission(
        &make_request(ToolKind::Edit),
        &AcpPermissionClassification::Approval { warning: None },
        host.as_ref(),
        CancellationToken::new(),
        None,
    )
    .await;
    assert_eq!(resp.outcome, RequestPermissionOutcome::Selected { option_id: "reject_once".into() });
}

/// ts: a stopped turn cancels instead of answering
#[tokio::test]
async fn a_stopped_turn_cancels_instead_of_answering() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let host = RecordingHost::new("c", "/w");
    let resp = answer_permission(
        &make_request(ToolKind::Edit),
        &AcpPermissionClassification::Approval { warning: None },
        host.as_ref(),
        cancel,
        None,
    )
    .await;
    assert_eq!(resp.outcome, RequestPermissionOutcome::Cancelled);
}

/// ts: questions return the chosen option, or cancel when unanswered
#[tokio::test]
async fn questions_return_the_chosen_option_or_cancel_when_unanswered() {
    let host = RecordingHost::new("c", "/w");
    let q = AcpPermissionClassification::Question(AcpQuestion {
        title: "Pick".into(),
        options: vec![AcpQuestionOption { id: "allow_once".into(), label: "A".into() }],
    });
    *host.question_answer.lock().unwrap() = Some("allow_once".into());
    assert_eq!(
        answer_permission(&make_request(ToolKind::Other), &q, host.as_ref(), CancellationToken::new(), None)
            .await
            .outcome,
        RequestPermissionOutcome::Selected { option_id: "allow_once".into() }
    );
    *host.question_answer.lock().unwrap() = Some("not-an-option".into());
    assert_eq!(
        answer_permission(&make_request(ToolKind::Other), &q, host.as_ref(), CancellationToken::new(), None)
            .await
            .outcome,
        RequestPermissionOutcome::Cancelled
    );
}
