//! `currentPendingPrompt` (`main/services/aiden-remote-host-runs.ts`): what a chat's current run
//! waits for, without opening its stream (`runs:prompt-snapshot`, contract revision 74).

use aiden_json::{Object, Value};
use aiden_remote_proto::seamless_sync::CurrentRunPromptProjection;

use crate::host_runs::{HostRunService, RunDevice, project_payload, run_projection_for_device};

impl HostRunService {
    /// `currentPendingPrompt(chatId, device)`: the pending cards of the chat's current run.
    ///
    /// Reads the run's summary and its pending prompts only, never the journal. Approvals take the
    /// device's projection, so a snapshot card equals the card the run stream sends.
    pub fn current_pending_prompt(&self, chat_id: &str, device: &RunDevice) -> CurrentRunPromptProjection {
        let registry = self.registry();
        let Some(summary) = registry.current_run_for_chat(chat_id) else {
            return CurrentRunPromptProjection::idle(chat_id);
        };
        let pending = |ids: &[String], kind: &str| -> Vec<Object> {
            ids.iter()
                .filter_map(|id| registry.pending_prompt(id))
                .filter(|prompt| prompt.r#type == kind)
                .map(|prompt| prompt.payload)
                .collect()
        };
        let projection = run_projection_for_device(device);
        let approvals = pending(&summary.pending_approval_ids, "approval_required")
            .iter()
            .map(|payload| Value::Object(project_payload("approval_required", payload, projection)))
            .collect();
        let questions =
            pending(&summary.pending_question_ids, "question_required").into_iter().map(Value::Object).collect();
        CurrentRunPromptProjection {
            chat_id: chat_id.to_owned(),
            run: Some((summary.run_id, summary.state.as_str().to_owned())),
            approvals,
            questions,
        }
    }
}
