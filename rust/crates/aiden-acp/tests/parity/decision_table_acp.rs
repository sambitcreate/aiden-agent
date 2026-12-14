//! port-of: main/services/approval-gate/decision-table.test.ts

use aiden_acp::harness::{AcpHostPermission, AcpPermissionClassification};
use aiden_acp::host::AcpApprovalOutcome;
use aiden_acp::permissions::answer_permission;
use aiden_acp::protocol::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest, ToolCallLocation,
    ToolCallUpdate, ToolKind,
};
use tokio_util::sync::CancellationToken;

use crate::support::RecordingHost;

const EXPECTED_ACP: [(&str, &str); 40] = [
    ("full | read", "no card → allow_once"),
    ("full | search", "no card → allow_once"),
    ("full | think", "no card → allow_once"),
    ("full | execute", "no card → allow_once"),
    ("full | edit", "no card → allow_once"),
    ("full | delete", "no card → allow_once"),
    ("full | move", "no card → allow_once"),
    ("full | fetch", "no card → allow_once"),
    ("full | other", "no card → allow_once"),
    ("full | no kind", "no card → allow_once"),
    ("ask | read", "no card → allow_once"),
    ("ask | search", "no card → allow_once"),
    ("ask | think", "no card → allow_once"),
    ("ask | execute", "ask → allow_once"),
    ("ask | edit", "ask → allow_once"),
    ("ask | delete", "ask → allow_once"),
    ("ask | move", "ask → allow_once"),
    ("ask | fetch", "ask → allow_once"),
    ("ask | other", "ask → allow_once"),
    ("ask | no kind", "ask → allow_once"),
    ("read-only | read", "no card → allow_once"),
    ("read-only | search", "no card → allow_once"),
    ("read-only | think", "no card → allow_once"),
    ("read-only | execute", "no card → reject_once"),
    ("read-only | edit", "no card → reject_once"),
    ("read-only | delete", "no card → reject_once"),
    ("read-only | move", "no card → reject_once"),
    ("read-only | fetch", "no card → reject_once"),
    ("read-only | other", "no card → reject_once"),
    ("read-only | no kind", "no card → reject_once"),
    ("none | read", "no card → allow_once"),
    ("none | search", "no card → allow_once"),
    ("none | think", "no card → allow_once"),
    ("none | execute", "no card → reject_once"),
    ("none | edit", "no card → reject_once"),
    ("none | delete", "no card → reject_once"),
    ("none | move", "no card → reject_once"),
    ("none | fetch", "no card → reject_once"),
    ("none | other", "no card → reject_once"),
    ("none | no kind", "no card → reject_once"),
];

fn acp_request(kind: Option<ToolKind>) -> RequestPermissionRequest {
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
            kind,
            locations: Some(vec![ToolCallLocation { path: "/w/file.ts".into(), line: None }]),
            ..Default::default()
        },
        options,
    }
}

/// ts: ACP harness permission requests
#[tokio::test]
async fn acp_harness_permission_requests() {
    let permissions = [
        (AcpHostPermission::Full, "full"),
        (AcpHostPermission::Ask, "ask"),
        (AcpHostPermission::ReadOnly, "read-only"),
        (AcpHostPermission::None, "none"),
    ];
    let kinds: [(Option<ToolKind>, &str); 10] = [
        (Some(ToolKind::Read), "read"),
        (Some(ToolKind::Search), "search"),
        (Some(ToolKind::Think), "think"),
        (Some(ToolKind::Execute), "execute"),
        (Some(ToolKind::Edit), "edit"),
        (Some(ToolKind::Delete), "delete"),
        (Some(ToolKind::Move), "move"),
        (Some(ToolKind::Fetch), "fetch"),
        (Some(ToolKind::Other), "other"),
        (None, "no kind"),
    ];
    let mut checked = 0usize;
    for (perm, perm_name) in permissions {
        for (kind, kind_name) in kinds {
            let host = RecordingHost::new("c", "/w");
            *host.current_permission.lock().unwrap() = perm;
            *host.approval_answer.lock().unwrap() = AcpApprovalOutcome::AllowOnce;
            let resp = answer_permission(
                &acp_request(kind),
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
            let actual =
                format!("{} → {chosen}", if !host.approvals.lock().unwrap().is_empty() { "ask" } else { "no card" });
            let key = format!("{perm_name} | {kind_name}");
            let expected = EXPECTED_ACP.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).expect("recorded row");
            assert_eq!(actual, expected, "acp: {key}");
            checked += 1;
        }
    }
    assert_eq!(checked, EXPECTED_ACP.len());
}
