//! What background helpers were asked for that their saved run keeps only as a digest: a Retry goes by
//! it, and after a restart it is gone, so the Retry is refused then.

use aiden_subagent_tools::background::launch::BackgroundSubagentLaunchInputV2;
use aiden_subagent_tools::background::retry_resume::BackgroundRunScope;
use aiden_subagents::background_runtime::{BackgroundAcceptanceMemory, BackgroundOutputSchemaMemory};

/// Only the chat and workspace that launched a run get its contract back.
#[derive(Default)]
pub(super) struct RunContracts {
    output_schemas: BackgroundOutputSchemaMemory,
    /// The spec as it was asked for, with its policy digest.
    acceptance_specs: BackgroundAcceptanceMemory,
}

impl RunContracts {
    /// TS `rememberOutputSchema` and `rememberAcceptanceSpec`, on every launch, a re-run included.
    pub(super) fn remember(
        &self,
        run_id: &str,
        launch: &BackgroundSubagentLaunchInputV2,
        output_schema: Option<serde_json::Value>,
    ) {
        let authority = &launch.prepared.authority;
        let (chat, workspace) = (&authority.chat_id, &authority.workspace_id);
        if let Some(schema) = output_schema {
            self.output_schemas.remember(run_id, chat, workspace, schema);
        }
        if let Some(digest) = &launch.prepared.acceptance_policy_digest {
            let spec = launch.execution.request.as_ref().and_then(|request| request.acceptance.clone());
            self.acceptance_specs.remember(run_id, chat, workspace, (digest.clone(), spec));
        }
    }

    pub(super) fn output_schema(&self, run_id: &str, scope: &BackgroundRunScope) -> Option<serde_json::Value> {
        self.output_schemas.get(run_id, &scope.chat_id, &scope.workspace_id)
    }

    pub(super) fn acceptance_spec(
        &self,
        run_id: &str,
        scope: &BackgroundRunScope,
    ) -> Option<(String, Option<serde_json::Value>)> {
        self.acceptance_specs.get(run_id, &scope.chat_id, &scope.workspace_id)
    }

    pub(super) fn forget_run(&self, run_id: &str) {
        self.output_schemas.forget(run_id);
        self.acceptance_specs.forget(run_id);
    }

    pub(super) fn forget_chat(&self, chat_id: &str) {
        self.output_schemas.forget_chat(chat_id);
        self.acceptance_specs.forget_chat(chat_id);
    }

    pub(super) fn forget_workspace(&self, workspace_id: &str) {
        self.output_schemas.forget_workspace(workspace_id);
        self.acceptance_specs.forget_workspace(workspace_id);
    }
}
