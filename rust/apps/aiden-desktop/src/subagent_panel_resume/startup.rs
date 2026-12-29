//! Workflows that the last quit or crash cut off go on by themselves when the person opens Aiden
//! again within 24 hours (`runDesktopStartupWorkflowAutoResume`, `background-subagent-main.ts`).

use std::sync::Arc;

use aiden_chat_orchestration::notice_delivery::AgentNoticePost;
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};
use aiden_subagent_tools::workflow::resume_service::{
    PreparedWorkflowResumeV2, WorkflowResumeMode, run_startup_workflow_auto_resume,
};
use aiden_subagents::model_selection::parse_subagent_model_settings;

use super::PanelResumeEvent;
use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::subagents_ui::SubagentsEvent;

const NEEDS_APPROVAL: &str = "Remaining workflow steps require fresh human approval before resuming.";

/// Starts the resume in the background: after the run store marked what the last start left
/// running, and only on an attended start with the setting on (`autoResumeOnReopen`). It hands a
/// workflow to a turn in its own chat and starts nothing else.
pub fn resume_interrupted_workflows(app: &App, handle: &tokio::runtime::Handle) {
    let runtime = Arc::clone(&app.services.subagents);
    if runtime.subagent_tools.run_store_v2.is_none() {
        return;
    }
    let setting = app.services.stores.settings.load().ok().and_then(|doc| {
        let settings = doc.get("settings")?.get("subagentModels")?;
        parse_subagent_model_settings(&serde_json::to_value(settings).ok()?)?.auto_resume_on_reopen
    });
    let (ui, handoffs) = (app.services.ui.clone(), super::handoffs(&runtime, &app.services.ui));
    handle.spawn(async move {
        runtime.runs_reconciled().await;
        let result = run_startup_workflow_auto_resume(crate::subagents_ui::startup_resume_options(
            &runtime,
            setting != Some(false),
            Arc::new(move |prepared| {
                let handoffs = Arc::clone(&handoffs);
                Box::pin(async move { handoffs.hand_off(prepared, WorkflowResumeMode::AutoResume).await })
            }),
            Arc::new(move |prepared| {
                needs_attention(&ui, &prepared);
                Box::pin(async {})
            }),
        ))
        .await;
        for rejected in result.rejected {
            let message = aiden_shared::redaction::redact_diagnostic_text(&rejected.message);
            eprintln!("subagents: Workflow \"{}\" did not resume: {message}", rejected.workflow_id);
        }
    });
}

/// Tells the window that a workflow waits for approval.
pub(super) fn needs_attention(ui: &UiSender, prepared: &PreparedWorkflowResumeV2) {
    let event = PanelResumeEvent::NeedsAttention(Box::new(prepared.clone()));
    ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::PanelResume(event))));
}

/// `surfaceWorkflowNeedsAttention`: the chat's row asks for approval, and a notice in the chat
/// says which workflow waits. The notice wakes nobody.
pub(super) fn surface_needs_attention(app: &mut App, prepared: &PreparedWorkflowResumeV2) {
    let workflow = &prepared.workflow;
    let (id, chat_id) = (&workflow.workflow_id, &workflow.chat_id);
    app.subagents_ui.paused_workflows.insert(id.clone(), chat_id.clone());
    let summary = prepared.pending_approval_reason.as_deref().unwrap_or(NEEDS_APPROVAL);
    let title = "Workflow needs approval to resume";
    let Ok(notice) = agent_notice(AgentNoticeSource::Subagent, AgentNoticeTone::Info, title, summary, false) else {
        return;
    };
    let label = workflow.descriptor.label.as_deref().unwrap_or(id);
    let post = AgentNoticePost {
        chat_id: chat_id.clone(),
        notice: notice.to_value(),
        text: format!(
            "Workflow \"{label}\" (workflowId: {id}) is paused waiting for fresh approval before resuming: {summary}"
        ),
        wake: false,
    };
    crate::notice_delivery::post(app, post, |_| {});
}
