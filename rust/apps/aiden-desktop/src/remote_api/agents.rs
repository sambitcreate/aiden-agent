//! A chat's delegated agents as a paired phone reads and controls them
//! (`aiden-remote-service-main.ts:1022-1105`): the durable run list, the Subagents panel's own
//! controls, the pending helper questions and an explicit workflow resume.

use std::sync::{Arc, Weak};

use aiden_json::Value;
use aiden_remote_host::HostError;
use aiden_remote_host::chat_progress_agents::{AgentProgressPorts, AgentSnapshotList, PendingAgentQuestion};
use aiden_remote_host::util::BoxFut;
use aiden_subagents::escalation_v2::{SubagentEscalationBlockingKind, SubagentPendingEscalationView};

use super::{DesktopRemoteDeps, DesktopRemoteRuntime, lock};
use crate::subagents_ui::DesktopSubagentRuntime;

/// The window's helpers, while the app runs.
#[derive(Clone)]
struct Helpers {
    deps: DesktopRemoteDeps,
}

impl Helpers {
    fn runtime(&self) -> Result<Arc<DesktopSubagentRuntime>, HostError> {
        self.deps.subagents.upgrade().ok_or_else(|| HostError::msg("Aiden is quitting."))
    }

    /// The runtime, while `chat_id` is a saved chat (`if (!chat || chat.id !== chatId) return false`).
    fn runtime_for(&self, chat_id: &str) -> Result<Option<Arc<DesktopSubagentRuntime>>, HostError> {
        let known = self.deps.chats.get_meta(chat_id).map_err(|error| HostError::msg(error.to_string()))?.is_some();
        if known { self.runtime().map(Some) } else { Ok(None) }
    }
}

fn question(view: SubagentPendingEscalationView) -> PendingAgentQuestion {
    PendingAgentQuestion {
        escalation_id: view.escalation_id,
        run_id: view.run_id,
        chat_id: view.chat_id,
        workspace_id: view.workspace_id,
        kind: match view.kind {
            SubagentEscalationBlockingKind::NeedDecision => "need_decision".to_owned(),
            SubagentEscalationBlockingKind::InterviewRequest => "interview_request".to_owned(),
        },
        summary: view.summary,
        options: view.options,
        created_at: view.created_at as f64,
        expires_at: view.expires_at as f64,
    }
}

/// A control that changed one run, or why it did not. The person reads the route's own words; the
/// cause is for the log.
fn handled<T>(what: &str, result: Result<T, String>) -> bool {
    match result {
        Ok(_) => true,
        Err(error) => {
            eprintln!("aiden remote: a phone could not {what} an agent: {error}");
            false
        }
    }
}

/// The ports `ChatProgressService` reads and steers this window's helpers with.
pub(super) fn agent_ports(runtime: &Arc<DesktopRemoteRuntime>) -> AgentProgressPorts {
    let helpers = Helpers { deps: runtime.deps.clone() };
    let resume_enabled = helpers.deps.subagents.upgrade().is_some_and(|subagents| subagents.workflow_resume_enabled());
    AgentProgressPorts {
        read_agents: Some({
            let helpers = helpers.clone();
            Arc::new(move |chat_id: String| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let runs = helpers.runtime()?.saved_runs(&chat_id).await.map_err(HostError::msg)?;
                    let runs = runs
                        .iter()
                        .map(|run| {
                            let text = serde_json::to_string(run).map_err(|error| HostError::msg(error.to_string()))?;
                            aiden_json::parse(&text).map_err(|error| HostError::msg(error.to_string()))
                        })
                        .collect::<Result<Vec<Value>, HostError>>()?;
                    Ok(AgentSnapshotList::Untrusted(runs))
                })
            })
        }),
        public_turn_id: Some(public_turn_id(Arc::downgrade(runtime))),
        stop_agent: Some({
            let helpers = helpers.clone();
            Arc::new(move |chat_id: String, run_id: String| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let Some(runtime) = helpers.runtime_for(&chat_id)? else { return Ok(false) };
                    Ok(handled("stop", runtime.stop_for_chat(&chat_id, &run_id).await))
                })
            })
        }),
        steer_agent: Some({
            let helpers = helpers.clone();
            Arc::new(move |chat_id: String, run_id: String, instruction: String| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let Some(runtime) = helpers.runtime_for(&chat_id)? else { return Ok(false) };
                    Ok(handled("steer", runtime.manage_steer(&chat_id, &run_id, &instruction).await))
                })
            })
        }),
        retry_agent: Some(rerun(&helpers, "retry")),
        detach_agent: Some(rerun(&helpers, "detach")),
        discard_agent_worktree: Some({
            let helpers = helpers.clone();
            Arc::new(move |chat_id: String, run_id: String, confirmed: bool| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let Some(runtime) = helpers.runtime_for(&chat_id)? else { return Ok(false) };
                    let discarded = runtime.manage_discard_worktree(&chat_id, &run_id, confirmed).await;
                    Ok(handled("discard the worktree of", discarded))
                })
            })
        }),
        read_agent_questions: Some({
            let helpers = helpers.clone();
            Arc::new(move |chat_id: String| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let pending = helpers.runtime()?.escalation_registry().list_pending_for_chat(&chat_id);
                    Ok(pending.into_iter().map(question).collect())
                })
            })
        }),
        // The window's own answer: never for a Bot's, an owned or an ephemeral chat, nor in a
        // workspace without access.
        answer_agent_question: Some({
            let helpers = helpers.clone();
            Arc::new(move |chat_id: String, run_id: String, question_id: String, reply: String| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let Some(runtime) = helpers.runtime_for(&chat_id)? else { return Ok(false) };
                    Ok(runtime.answer_escalation(&chat_id, &run_id, &question_id, &reply).unwrap_or(false))
                })
            })
        }),
        resume_workflow: resume_enabled.then(|| {
            Arc::new(move |chat_id: String, workflow_id: String| {
                let helpers = helpers.clone();
                Box::pin(async move {
                    let Some(runtime) = helpers.runtime_for(&chat_id)? else { return Ok(false) };
                    let Some((workspace_id, permission)) = runtime.person_chat_workspace(&chat_id) else {
                        return Ok(false);
                    };
                    if permission.is_none_or(|permission| permission == "none") {
                        return Ok(false);
                    }
                    let resumed = crate::subagent_panel_resume::resume_workflow(
                        &runtime,
                        &helpers.deps.stores,
                        &helpers.deps.ui,
                        (&chat_id, &workspace_id),
                        &workflow_id,
                    )
                    .await;
                    Ok(handled("resume the workflow of", resumed))
                }) as BoxFut<'static, aiden_remote_host::HostResult<bool>>
            }) as aiden_remote_host::chat_progress_agents::ResumeWorkflowFn
        }),
    }
}

/// Retry and Detach, which both answer with the run they started.
fn rerun(helpers: &Helpers, action: &'static str) -> aiden_remote_host::chat_progress_agents::RetryAgentFn {
    let helpers = helpers.clone();
    Arc::new(move |chat_id: String, run_id: String| {
        let helpers = helpers.clone();
        Box::pin(async move {
            let Some(runtime) = helpers.runtime_for(&chat_id)? else { return Ok(false) };
            Ok(handled(action, runtime.manage_rerun(&chat_id, &run_id, action).await))
        })
    })
}

/// `streams.turnIdFor(chatId, generationId)`: a turn a phone started keeps the id it was given, so
/// the phone can match the roster with its `turnStart`.
fn public_turn_id(runtime: Weak<DesktopRemoteRuntime>) -> aiden_remote_host::chat_progress_agents::PublicTurnIdFn {
    Arc::new(move |chat_id: &str, generation_id: &str| {
        let served = lock(&runtime.upgrade()?.served).clone();
        served?.streams.as_ref()?.turn_id_for(chat_id, generation_id)
    })
}
