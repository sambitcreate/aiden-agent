//! The Subagents panel's Resume (`environment-panel.tsx` `onResumeWorkflow` →
//! `subagentsApi.resumeWorkflow` → `subagents:manage { action: "resume_workflow" }` → main's
//! `installWorkflowResumeHandler`): an explicit resume is prepared against the chat's live
//! authority, then handed to a chat turn that runs `subagent({ action: "resume_workflow" })`
//! (`workflowResumeHandoffs.handOff` over `createWorkflowResumeTurnDelivery` /
//! `startWorkflowResumeTurnMain`). The handoff succeeds once that turn takes the workflow's claim.

use std::sync::Arc;
use std::time::Duration;

use aiden_config::PortableConfigStores;
use aiden_subagent_tools::workflow::resume_service::{
    AgentNoticePost, QueueIntoRunResult, StartTurnResult, WorkflowResumeHandoffs, WorkflowResumeMode,
    WorkflowResumeTurnDeps, create_workflow_resume_turn_delivery, start_workflow_resume_turn,
};
use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::subagents_ui::{DesktopSubagentRuntime, SubagentsEvent};

/// How long one look at the resume turn waits before looking again (`WORKFLOW_RESUME_TURN_PROBE_MS`).
const WORKFLOW_RESUME_TURN_PROBE_MS: u64 = 60_000;
const TURN_POLL: Duration = Duration::from_millis(200);

/// A question the resume handoff asks the UI thread, which owns the chat's turns.
pub enum PanelResumeEvent {
    /// `startResumeTurn(chatId, post, workflowId)`: append the notice and run a turn for it.
    StartTurn {
        chat_id: String,
        post: Option<AgentNoticePost>,
        /// The workflow this resume turn may resume (`workflowResumeGrant`).
        workflow_id: String,
        reply: oneshot::Sender<StartTurnResult>,
    },
    /// Whether a turn holds the chat (`queueIntoResumingRun`'s busy probe).
    RunningTurn { chat_id: String, reply: oneshot::Sender<Option<String>> },
    /// Whether the turn `stream_id` in `chat_id` ended.
    TurnSettled { chat_id: String, stream_id: String, reply: oneshot::Sender<bool> },
}

impl std::fmt::Debug for PanelResumeEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StartTurn { chat_id, .. } => f.debug_struct("StartTurn").field("chat_id", chat_id).finish(),
            Self::RunningTurn { chat_id, .. } => f.debug_struct("RunningTurn").field("chat_id", chat_id).finish(),
            Self::TurnSettled { chat_id, stream_id, .. } => {
                f.debug_struct("TurnSettled").field("chat_id", chat_id).field("stream_id", stream_id).finish()
            }
        }
    }
}

/// `subagentsApi.resumeWorkflow(chatId, workflowId)` from the panel's Resume button. Failures stay
/// silent in the panel, as in React (`void onResumeWorkflow(...)`); they are logged.
pub fn resume_workflow_from_panel(app: &mut App, workflow_id: &str) {
    let Some((chat_id, workspace_id)) = app.subagents_ui.owner.clone() else { return };
    let Some(bg) = app.services.background.as_ref() else { return };
    let runtime = Arc::clone(&app.services.subagents);
    let (stores, ui) = (Arc::clone(&app.services.stores), app.services.ui.clone());
    let workflow_id = workflow_id.to_owned();
    bg.runtime.spawn(async move {
        let resumed = resume_workflow(&runtime, &stores, &ui, (&chat_id, &workspace_id), &workflow_id).await;
        if let Err(error) = resumed {
            eprintln!("subagents: Workflow \"{workflow_id}\" could not resume: {error}");
        }
    });
}

/// `subagents:manage { action: "resume_workflow" }`, from the panel or a paired phone: prepares
/// the resume and hands it to a chat turn. Returns once that turn holds the workflow.
pub(crate) async fn resume_workflow(
    runtime: &Arc<DesktopSubagentRuntime>,
    stores: &PortableConfigStores,
    ui: &UiSender,
    (chat_id, workspace_id): (&str, &str),
    workflow_id: &str,
) -> Result<(), String> {
    let root = workspace_root(stores, workspace_id);
    let prepared = crate::subagents_ui::prepare_panel_resume(runtime, chat_id, workspace_id, root, workflow_id).await?;
    if prepared.status == "needs_attention" {
        // `surfaceWorkflowNeedsAttention`: the workflow's record already reads needs-attention.
        prepared.release_claim().await;
        return Ok(());
    }
    let result = handoffs(runtime, ui).hand_off(prepared.clone(), WorkflowResumeMode::ExplicitResume).await;
    prepared.release_claim().await;
    result.map(drop).map_err(|error| error.to_string())
}

/// The workspace's folder while its access is on (`subagent_workspace_root` in the turn's tools).
fn workspace_root(stores: &PortableConfigStores, workspace_id: &str) -> Option<std::path::PathBuf> {
    let local = stores.local.load().ok()?;
    let record = local
        .get("workspaces")?
        .as_array()?
        .iter()
        .find(|w| w.get("id").and_then(aiden_json::Value::as_str) == Some(workspace_id))?
        .clone();
    if record.get("permission").and_then(aiden_json::Value::as_str) == Some("none") {
        return None;
    }
    record.get("folderPath").and_then(aiden_json::Value::as_str).filter(|p| !p.is_empty()).map(std::path::PathBuf::from)
}

/// The process's one `workflowResumeHandoffs`, over this app's turn starter.
fn handoffs(runtime: &Arc<DesktopSubagentRuntime>, ui: &UiSender) -> Arc<WorkflowResumeHandoffs> {
    let ui = ui.clone();
    runtime.workflow_resume_handoffs(move |store| {
        let start_ui = ui.clone();
        let settled_ui = ui.clone();
        let deliver = create_workflow_resume_turn_delivery(
            Arc::new(move |post: AgentNoticePost, workflow_id: String| {
                let deps = UiTurnDeps { ui: start_ui.clone() };
                Box::pin(async move { start_workflow_resume_turn(&deps, &post, &workflow_id).await })
            }),
            Arc::new(move |stream_id: String| {
                let ui = settled_ui.clone();
                Box::pin(async move { wait_turn_settled(&ui, &stream_id).await })
            }),
            None,
        );
        WorkflowResumeHandoffs::new(
            store,
            deliver,
            Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
            None,
        )
    })
}

async fn ask<T>(ui: &UiSender, make: impl FnOnce(oneshot::Sender<T>) -> PanelResumeEvent) -> Option<T> {
    let (tx, rx) = oneshot::channel();
    ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::PanelResume(make(tx)))));
    rx.await.ok()
}

/// `turnSettled(streamId)`: waits up to one probe for the run to end.
async fn wait_turn_settled(ui: &UiSender, stream_id: &str) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(WORKFLOW_RESUME_TURN_PROBE_MS);
    loop {
        let settled = ask(ui, |reply| PanelResumeEvent::TurnSettled {
            chat_id: String::new(),
            stream_id: stream_id.to_owned(),
            reply,
        })
        .await
        .unwrap_or(true);
        if settled || tokio::time::Instant::now() >= deadline {
            return settled;
        }
        tokio::time::sleep(TURN_POLL).await;
    }
}

struct UiTurnDeps {
    ui: UiSender,
}

#[async_trait]
impl WorkflowResumeTurnDeps for UiTurnDeps {
    /// The desktop's running turns never admit a resume notice mid-run (TS
    /// `admitWorkflowResumeNotice` needs a turn that declared `resume_workflow` for this
    /// workflow): a running turn holds the chat.
    async fn queue_into_resuming_run(&self, post: &AgentNoticePost, _workflow_id: &str) -> QueueIntoRunResult {
        let chat_id = post.chat_id.clone();
        match ask(&self.ui, |reply| PanelResumeEvent::RunningTurn { chat_id, reply }).await {
            Some(Some(holder)) => QueueIntoRunResult::Busy { holder: Some(holder) },
            _ => QueueIntoRunResult::NoRun,
        }
    }

    async fn start_resume_turn(
        &self,
        chat_id: &str,
        post: Option<&AgentNoticePost>,
        workflow_id: &str,
    ) -> StartTurnResult {
        let chat_id = chat_id.to_owned();
        let post = post.cloned();
        let workflow_id = workflow_id.to_owned();
        ask(&self.ui, |reply| PanelResumeEvent::StartTurn { chat_id, post, workflow_id, reply })
            .await
            .unwrap_or(StartTurnResult::Busy)
    }
}

/// The UI thread's answers.
pub fn handle(app: &mut App, event: PanelResumeEvent) {
    match event {
        PanelResumeEvent::RunningTurn { chat_id, reply } => {
            let holder = app.turns.live.get(&chat_id).map(|live| live.stream_id.clone().unwrap_or_default());
            drop(reply.send(holder));
        }
        PanelResumeEvent::TurnSettled { stream_id, reply, .. } => {
            let running = app.turns.live.values().any(|live| live.stream_id.as_deref() == Some(stream_id.as_str()));
            // The waiter may have left; nothing to report then.
            let _delivered = reply.send(!running).is_ok();
        }
        PanelResumeEvent::StartTurn { chat_id, post, workflow_id, reply } => {
            // `startResumeTurn: (chatId, post, id) => startTurn(chatId, post,
            // workflowResumeGeneration(id))`: an unattended follow-up whose only extra permission
            // is resuming that one workflow.
            let post = post.map(|post| aiden_chat_orchestration::notice_delivery::AgentNoticePost {
                notice: aiden_json::parse(&serde_json::to_string(&post.notice).unwrap_or_default())
                    .unwrap_or(aiden_json::Value::Null),
                chat_id: post.chat_id,
                text: post.text,
                wake: post.wake,
            });
            let result = match crate::notice_delivery::start_follow_up_turn(
                app,
                &chat_id,
                post.as_ref(),
                crate::notice_delivery::workflow_resume_generation(&workflow_id),
            ) {
                aiden_chat_orchestration::notice_delivery::StartTurnResult::Started { stream_id, message_id } => {
                    StartTurnResult::Started { stream_id, message_id }
                }
                aiden_chat_orchestration::notice_delivery::StartTurnResult::Busy => StartTurnResult::Busy,
                aiden_chat_orchestration::notice_delivery::StartTurnResult::Unavailable { reason, message_id } => {
                    StartTurnResult::Unavailable { reason, message_id }
                }
            };
            drop(reply.send(result));
        }
    }
}
