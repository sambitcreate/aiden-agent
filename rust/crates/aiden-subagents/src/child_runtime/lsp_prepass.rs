//! The code check after a helper's edits (`runPostEditLspPrepass` of `subagent-child-runner.ts`):
//! which errors are new since the helper started. The language server itself is the host's.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::{
    BoxFuture, SUBAGENT_PARTIAL_WORK_NOTE, SubagentChildSessionInput, make_task_result,
    project_subagent_completed_summary, subagent_partial_work_notes_list,
};
use crate::acceptance::{SubagentAcceptanceMode, parse_subagent_acceptance_input};
use crate::authority_v2::SubagentAuthorityV2;
use crate::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
use crate::safe_text::sanitize_partial_findings_for_parent;
use crate::supervisor::SubagentTimeLimit;
use crate::wire::SubagentRole;

/// Errors that were not there before the helper's edits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentLspBlockers {
    pub count: u32,
    pub lines: Vec<String>,
}

/// One helper's language-server check over its workspace folder.
pub trait SubagentLspPrepass: Send + Sync {
    /// Keeps a file as it was before the helper's first edit of it. `true` when this call kept it.
    fn snapshot_before_edit<'a>(&'a self, path: &'a str) -> BoxFuture<'a, bool>;
    /// The edit a snapshot was taken for did not happen.
    fn forget_snapshot(&self, path: &str);
    /// Checks the changed files. None when nothing is new or no language server could run.
    fn check<'a>(
        &'a self,
        changed_files: Vec<String>,
        signal: CancellationToken,
        budget: Duration,
    ) -> BoxFuture<'a, Option<SubagentLspBlockers>>;
}

/// What a helper may do, as far as the check needs to know.
#[derive(Debug, Clone, Copy)]
pub struct SubagentLspTrust<'a> {
    pub permission: &'a str,
    pub request: &'a SubagentTaskRequest,
    pub authority: Option<&'a SubagentAuthorityV2>,
    pub has_workspace: bool,
    pub time_limit: SubagentTimeLimit,
}

impl SubagentLspTrust<'_> {
    /// `lspPrepassEligible`: the language server runs workspace code (a program in the workspace, or
    /// its own TypeScript), so it needs the trust that running commands needs: an implementer with
    /// full permission and a shell grant, not write access alone.
    #[must_use]
    pub fn allows(&self) -> bool {
        let wants_no_check = || match parse_subagent_acceptance_input(self.request.acceptance.as_ref(), None, None) {
            Ok(None) => false,
            Ok(Some(spec)) => matches!(spec.mode, SubagentAcceptanceMode::None | SubagentAcceptanceMode::Attested),
            Err(_) => true,
        };
        self.has_workspace
            && self.time_limit != SubagentTimeLimit::Bot
            && self.permission == "full"
            && self.request.role == SubagentRole::Implementer
            && self
                .authority
                .is_some_and(|authority| authority.capabilities.shell && authority.capabilities.workspace_write)
            && !wants_no_check()
    }
}

/// Leaves the check on only where the helper may have it.
pub(super) fn keep_if_allowed(input: &mut SubagentChildSessionInput) {
    let trust = SubagentLspTrust {
        permission: &input.permission,
        request: &input.request,
        authority: input.v2_authority.as_ref(),
        has_workspace: !input.workspace_root.is_empty(),
        time_limit: input.policy.time_limit,
    };
    if !trust.allows() {
        input.options.lsp_prepass = None;
    }
}

/// `...lspFields` of a completed run, within what is left of its deadline. A run stopped during the
/// check ends interrupted with its partial work.
pub(super) async fn check_completed(
    pass: &dyn SubagentLspPrepass,
    request: &SubagentTaskRequest,
    mut result: SubagentTaskResult,
    signal: CancellationToken,
    budget: Duration,
) -> SubagentTaskResult {
    let changed = result.changed_files.clone().unwrap_or_default();
    if result.status != SubagentTaskStatus::Completed || changed.is_empty() || budget.is_zero() {
        return result;
    }
    let found = pass.check(changed.clone(), signal.clone(), budget).await;
    if signal.is_cancelled() {
        let notes = subagent_partial_work_notes_list(&changed, 0, false).join("\n");
        let partial = sanitize_partial_findings_for_parent(&[&result.summary, &notes]);
        let partial = project_subagent_completed_summary(&partial);
        let warning = format!("The child was interrupted before completion. {SUBAGENT_PARTIAL_WORK_NOTE}");
        let truncated = partial.summary_truncated.then_some(true);
        let mut stopped =
            make_task_result(request, SubagentTaskStatus::Interrupted, partial.summary, truncated, Some(warning));
        stopped.changed_files = Some(changed);
        return stopped;
    }
    if let Some(found) = found.filter(|found| found.count > 0) {
        result.lsp_blocker_count = Some(found.count);
        result.lsp_blockers = (!found.lines.is_empty()).then_some(found.lines);
    }
    result
}
