//! Every user-facing run string, so its honesty rules are tested once
//! (`renderer/images/run-view-core.ts`).

use std::collections::BTreeMap;

use aiden_create_images::ipc_types::{GraphIssue, StartRunError};
use aiden_create_images::run_types::{
    AttemptCostStatus, AttemptSnapshot, AttemptState, ImageRunConsentRequest, OutputRef, RunScope, RunSnapshot,
    RunState, RunSummary,
};
use aiden_json::js_to_fixed;
use aiden_ui::components::text::BadgeColor;

/// The snapshot to keep: an older version of the same run never replaces a newer one, nor does an
/// older run a newer one.
pub fn accept_snapshot(current: Option<RunSnapshot>, next: RunSnapshot) -> RunSnapshot {
    let Some(current) = current else { return next };
    let newer = if current.run.run_id == next.run.run_id {
        next.version >= current.version
    } else {
        next.run.created_at >= current.run.created_at
    };
    if newer { next } else { current }
}

pub fn attempt_status(attempt: &AttemptSnapshot) -> (&'static str, BadgeColor) {
    match attempt.state {
        AttemptState::Queued => ("Waiting", BadgeColor::Gray),
        AttemptState::Running if attempt.submitted_at.is_some_and(|at| at != 0) => ("Generating", BadgeColor::Blue),
        AttemptState::Running => ("Starting", BadgeColor::Blue),
        AttemptState::Succeeded => ("Done", BadgeColor::Green),
        AttemptState::Failed => ("Failed", BadgeColor::Red),
        AttemptState::Skipped => ("Skipped", BadgeColor::Gray),
        AttemptState::Cancelled => ("Stopped", BadgeColor::Warning),
        AttemptState::Interrupted => ("Interrupted", BadgeColor::Warning),
    }
}

pub fn attempt_detail(attempt: &AttemptSnapshot) -> Option<String> {
    let detail = match attempt.state {
        AttemptState::Failed => return attempt.error_message.clone(),
        AttemptState::Skipped => "An earlier step failed.",
        AttemptState::Cancelled if attempt.may_have_been_billed => "Sent before Stop. It may have been billed.",
        AttemptState::Interrupted if attempt.may_have_been_billed => "Sent before Aiden quit. It may have been billed.",
        AttemptState::Interrupted => "Aiden quit before this was sent.",
        AttemptState::Succeeded if attempt.cancel_requested => "Finished before Stop took effect.",
        AttemptState::Succeeded if attempt.truncated => "Some returned images were not kept.",
        _ => return None,
    };
    Some(detail.to_owned())
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

pub fn request_count_label(count: usize) -> String {
    format!("{count} image request{}", plural(count))
}

pub fn run_headline(run: &RunSummary) -> String {
    match run.state {
        RunState::Running => format!(
            "Running · {} of {} request{} sent",
            run.requests_sent,
            run.request_limit,
            if run.request_limit == 1 { "" } else { "s" }
        ),
        RunState::Succeeded => "Finished".to_owned(),
        RunState::Partial => "Finished with errors".to_owned(),
        RunState::Failed => "Failed".to_owned(),
        RunState::Cancelled if run.end_reason.as_deref() == Some("app-quit") => "Stopped when Aiden quit".to_owned(),
        RunState::Cancelled => "Stopped".to_owned(),
        RunState::Interrupted => "Interrupted when Aiden quit".to_owned(),
    }
}

pub fn cost_label(attempt: &AttemptSnapshot) -> Option<String> {
    if attempt.submitted_at.is_none() && attempt.cost_status.is_none() {
        return None;
    }
    Some(match (attempt.cost_status, attempt.cost_usd) {
        (Some(AttemptCostStatus::Reported), Some(cost)) => format!("${} reported", js_to_fixed(cost, 4)),
        _ => "Cost not reported".to_owned(),
    })
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB {
        return format!("{bytes} B");
    }
    if bytes < KIB * KIB {
        return format!("{} KB", (bytes + KIB / 2) / KIB);
    }
    format!("{} MB", js_to_fixed(bytes as f64 / (KIB * KIB) as f64, 1))
}

pub fn reference_summary(request: &ImageRunConsentRequest) -> Option<String> {
    if request.reference_count == 0 {
        return None;
    }
    let mut parts = Vec::new();
    let most = request.pending_reference_count;
    let known = request.reference_count.saturating_sub(most);
    if known > 0 {
        parts.push(format!("{known} reference image{} ({})", plural(known), format_bytes(request.reference_bytes)));
    }
    if most > 0 {
        // The worst case: each earlier Generate step can return several images.
        let steps = request.pending_reference_steps.unwrap_or(1);
        parts.push(format!(
            "up to {most} image{} from {steps} earlier step{} in this run",
            plural(most),
            plural(steps)
        ));
    }
    Some(parts.join(" + "))
}

pub fn consent_title(total_requests: usize) -> String {
    format!("Send {}?", request_count_label(total_requests))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryScopeKind {
    FromNode,
    NodeOnly,
}

impl RetryScopeKind {
    pub fn scope(self, node_id: &str) -> RunScope {
        let node_id = node_id.to_owned();
        match self {
            Self::FromNode => RunScope::FromNode { node_id },
            Self::NodeOnly => RunScope::NodeOnly { node_id },
        }
    }
}

/// The two choices after a Generate node fails: kind, label and hint. Each opens its own consent.
pub const RETRY_OPTIONS: [(RetryScopeKind, &str, &str); 2] = [
    (
        RetryScopeKind::FromNode,
        "Retry from here",
        "Runs this node and everything after it again. Earlier results are reused.",
    ),
    (
        RetryScopeKind::NodeOnly,
        "Retry this node only",
        "Runs just this node. Nodes after it keep their images and show Out of date until you run them.",
    ),
];

pub const STALE_LABEL: &str = "Out of date";

/// One sentence in the consent sheet saying which nodes the approved requests belong to.
pub fn scope_note(scope: &RunScope) -> Option<String> {
    match scope {
        RunScope::All => None,
        RunScope::FromNode { .. } => {
            Some("This node and everything after it will run. Earlier nodes reuse their images.".to_owned())
        }
        RunScope::NodeOnly { .. } => Some(format!(
            "Only this node will run. Nodes after it keep their previous images and show {STALE_LABEL} until you run them."
        )),
    }
}

/// The count covers generated and imported images alike: deleting the workflow releases both.
pub fn delete_workflow_description(image_count: usize) -> String {
    let images =
        if image_count > 0 { format!(", and {image_count} image{}", plural(image_count)) } else { String::new() };
    format!(
        "This permanently deletes the workflow and its run history{images}. This cannot be undone. A workflow with a run in progress cannot be deleted."
    )
}

/// A node's images: this run's, else the latest saved ones.
pub fn outputs_for_node<'a>(
    snapshot: Option<&'a RunSnapshot>,
    latest: &'a BTreeMap<String, Vec<OutputRef>>,
    node_id: &str,
) -> &'a [OutputRef] {
    snapshot
        .and_then(|snapshot| {
            snapshot.attempts.iter().find(|attempt| {
                attempt.node_id == node_id && attempt.state == AttemptState::Succeeded && !attempt.output.is_empty()
            })
        })
        .map(|attempt| attempt.output.as_slice())
        .or_else(|| latest.get(node_id).map(Vec::as_slice))
        .unwrap_or_default()
}

pub fn start_error_message(error: StartRunError) -> &'static str {
    match error {
        StartRunError::Expired => "That approval expired. Choose Run again to review it.",
        StartRunError::TooManyRuns => {
            "Aiden is already running 4 image runs. Wait for one to finish or stop one, then try again."
        }
        StartRunError::Stale => "The workflow changed after you reviewed it. Choose Run again to review the new plan.",
        StartRunError::ModelUnavailable => "The chosen image model is no longer available. Choose another model.",
    }
}

/// One line about a graph issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueNotice {
    pub key: String,
    pub text: String,
}

/// Notices for a run's graph issues. Several nodes can share a message (each missing its prompt), so
/// each notice is keyed by its position and target and names the node it is about.
pub fn issue_notices(issues: &[GraphIssue], node_titles: &BTreeMap<String, String>) -> Vec<IssueNotice> {
    issues
        .iter()
        .enumerate()
        .map(|(index, issue)| {
            let target = issue.node_id.as_ref().or(issue.edge_id.as_ref()).unwrap_or(&issue.code);
            let title = issue.node_id.as_ref().and_then(|id| node_titles.get(id)).filter(|title| !title.is_empty());
            IssueNotice {
                key: format!("issue:{index}:{target}"),
                text: title.map_or_else(|| issue.message.clone(), |title| format!("{title}: {}", issue.message)),
            }
        })
        .collect()
}
