//! Answer ACP `session/request_permission` with Aiden's approval gate (`main/services/acp/permissions.ts`).

use aiden_approvals::gate::{GateAccess, GateAction, GateContext, GateDecision, GateSurface, plan_action_gate};
use tokio_util::sync::CancellationToken;

use crate::activity::relative_display_path;
use crate::harness::{AcpHostPermission, AcpPermissionClassification};
use crate::host::{AcpApprovalKind, AcpApprovalOutcome, AcpApprovalRequest, AcpFileChangeKind, AcpTurnHost};
use crate::protocol::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ToolKind,
};

fn is_read_like(kind: Option<ToolKind>) -> bool {
    matches!(kind, Some(ToolKind::Read | ToolKind::Search | ToolKind::Think))
}

fn cancelled() -> RequestPermissionResponse {
    RequestPermissionResponse { outcome: RequestPermissionOutcome::Cancelled }
}

pub fn option_for<'a>(
    options: &'a [PermissionOption],
    preferred: &[PermissionOptionKind],
) -> Option<&'a PermissionOption> {
    for &kind in preferred {
        if let Some(m) = options.iter().find(|o| o.kind == kind) {
            return Some(m);
        }
    }
    None
}

fn selected(option: Option<&PermissionOption>) -> RequestPermissionResponse {
    match option {
        Some(opt) => RequestPermissionResponse {
            outcome: RequestPermissionOutcome::Selected { option_id: opt.option_id.clone() },
        },
        None => cancelled(),
    }
}

fn allow(request: &RequestPermissionRequest) -> RequestPermissionResponse {
    selected(option_for(&request.options, &[PermissionOptionKind::AllowOnce, PermissionOptionKind::AllowAlways]))
}

fn reject(request: &RequestPermissionRequest) -> RequestPermissionResponse {
    selected(option_for(&request.options, &[PermissionOptionKind::RejectOnce, PermissionOptionKind::RejectAlways]))
}

pub fn approval_kind(kind: Option<ToolKind>) -> AcpApprovalKind {
    match kind {
        Some(ToolKind::Execute) => AcpApprovalKind::Command,
        Some(ToolKind::Edit | ToolKind::Delete | ToolKind::Move) => AcpApprovalKind::FileChange,
        Some(ToolKind::Read | ToolKind::Search) => AcpApprovalKind::FileRead,
        Some(ToolKind::Fetch) => AcpApprovalKind::Fetch,
        _ => AcpApprovalKind::Other,
    }
}

fn clean_title(value: Option<&str>) -> String {
    let Some(s) = value else {
        return String::new();
    };
    let replaced: String = s
        .chars()
        .map(|c| {
            let code = c as u32;
            if code < 32 || code == 127 { ' ' } else { c }
        })
        .collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect()
}

fn to_gate_access(permission: AcpHostPermission) -> GateAccess {
    match permission {
        AcpHostPermission::Full => GateAccess::Full,
        AcpHostPermission::Ask => GateAccess::Ask,
        AcpHostPermission::ReadOnly => GateAccess::ReadOnly,
        AcpHostPermission::None => GateAccess::None,
    }
}

/// `answerPermission`.
pub async fn answer_permission(
    request: &RequestPermissionRequest,
    classification: &AcpPermissionClassification,
    host: &dyn AcpTurnHost,
    cancel: CancellationToken,
    activity_id: Option<&str>,
) -> RequestPermissionResponse {
    if cancel.is_cancelled() {
        return cancelled();
    }
    if let AcpPermissionClassification::Question(question) = classification {
        if !host.supports_questions() {
            return cancelled();
        }
        let Some(answer) = host.ask_question(question.clone(), cancel).await else {
            return cancelled();
        };
        let option = request.options.iter().find(|c| c.option_id == answer);
        return selected(option);
    }

    let kind = request.tool_call.kind;
    let read_like = is_read_like(kind);
    let ctx = GateContext::new(GateSurface::Acp, to_gate_access(host.permission()));
    let action = GateAction {
        tool_name: format!("acp:{}", kind.map_or("other", ToolKind::as_str)),
        consequential: Some(!read_like),
        ..GateAction::default()
    };
    let gate = plan_action_gate(&ctx, &action);
    match gate {
        GateDecision::Allow { .. } => return allow(request),
        GateDecision::Ask { .. } => {}
        _ => return reject(request),
    }

    let roots = host.roots();
    let paths: Vec<String> = request
        .tool_call
        .locations
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|loc| relative_display_path(&loc.path, &roots))
        .take(8)
        .collect();
    let warning = match classification {
        AcpPermissionClassification::Approval { warning } => warning.clone(),
        AcpPermissionClassification::Question(_) => None,
    };
    let file_change = match kind {
        Some(ToolKind::Delete) => Some(AcpFileChangeKind::Delete),
        Some(ToolKind::Move) => Some(AcpFileChangeKind::Move),
        _ => None,
    };
    let cleaned = clean_title(request.tool_call.title.as_deref());
    let title = if cleaned.is_empty() { "The agent wants to make a change.".to_owned() } else { cleaned };
    let offers_always = request.options.iter().any(|o| o.kind == PermissionOptionKind::AllowAlways);

    let approval_req = AcpApprovalRequest {
        tool_call_id: request.tool_call.tool_call_id.clone(),
        activity_id: activity_id.map(str::to_owned),
        kind: approval_kind(kind),
        file_change,
        title,
        paths,
        warning,
        offers_always,
    };
    let outcome = match host.request_approval(approval_req, cancel.clone()).await {
        Ok(o) => o,
        Err(_) => return reject(request),
    };
    match outcome {
        AcpApprovalOutcome::AllowOnce => selected(option_for(
            &request.options,
            &[PermissionOptionKind::AllowOnce, PermissionOptionKind::AllowAlways],
        )),
        AcpApprovalOutcome::AllowAlways => selected(option_for(
            &request.options,
            &[PermissionOptionKind::AllowAlways, PermissionOptionKind::AllowOnce],
        )),
        AcpApprovalOutcome::Cancelled => {
            if cancel.is_cancelled() {
                cancelled()
            } else {
                reject(request)
            }
        }
        AcpApprovalOutcome::Reject => reject(request),
    }
}
