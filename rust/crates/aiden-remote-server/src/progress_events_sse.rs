//! The live chat-progress reply (`GET /chats/{id}/progress/events`,
//! `AidenRemoteChatProgressService::openEvents`).
//!
//! The progress service owns the snapshot revisions, the per-device stream caps and the resumable
//! cursors; this adapter hands its cursor to the shared SSE pump and sets the protocol's
//! `aiden-progress-resumed` header.

use std::future::Future;
use std::pin::Pin;

use aiden_json::Value;
use aiden_remote_host::HostResult;
use aiden_remote_host::chat_progress::{ChatProgressService, ProgressCursor, ProgressPull};
use aiden_remote_host::chat_progress_agents::AgentRosterProjectionOptions;
use aiden_remote_host::ports::{AgentRequest, ChatProgressPort};
use aiden_remote_host::streams::service::Pull;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use tokio_util::sync::CancellationToken;

use crate::http::Reply;
use crate::sse::{SseCursor, SseTiming, open_cursor_sse_demand};

/// The router's [`ChatProgressPort`] over a host's [`ChatProgressService`]: the desktop and
/// `aiden serve` wire the same adapter, so `/chats/{id}/tasks`, the delegated-agent routes and the
/// progress SSE route read the projection the running turns publish into.
pub struct ServiceProgressPort {
    /// The projection and its live streams.
    pub service: std::sync::Arc<ChatProgressService>,
}

impl ChatProgressPort for ServiceProgressPort {
    fn task_snapshot<'a>(&'a self, device_id: &'a str, chat_id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async move { self.service.task_snapshot(device_id, chat_id).await.map(Some) })
    }

    fn open_stream<'a>(
        &'a self,
        device_id: &'a str,
        chat_id: &'a str,
        grants: &'a [Capability],
        after: u64,
        epoch: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Option<Box<dyn ProgressCursor>>>> {
        Box::pin(async move {
            let stream = self.service.open_events(device_id, chat_id, grants, after, epoch).await?;
            Ok(Some(Box::new(stream) as Box<dyn ProgressCursor>))
        })
    }

    fn agent_roster<'a>(
        &'a self,
        asked: AgentRequest<'a>,
        turn_id: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&asked);
        Box::pin(
            async move { self.service.agent_roster(asked.device_id, asked.chat_id, turn_id, options).await.map(Some) },
        )
    }

    fn supports_agent_interrupt(&self) -> bool {
        self.service.supports_agent_interrupt()
    }

    fn interrupt_agent<'a>(&'a self, to: AgentRequest<'a>) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&to);
        Box::pin(
            async move { self.service.interrupt_agent(to.device_id, to.chat_id, to.agent_id, options).await.map(Some) },
        )
    }

    fn steer_agent<'a>(&'a self, to: AgentRequest<'a>, instruction: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&to);
        Box::pin(async move {
            self.service.steer_agent(to.device_id, to.chat_id, to.agent_id, instruction, options).await.map(Some)
        })
    }

    fn retry_agent<'a>(&'a self, to: AgentRequest<'a>) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&to);
        Box::pin(
            async move { self.service.retry_agent(to.device_id, to.chat_id, to.agent_id, options).await.map(Some) },
        )
    }

    fn detach_agent<'a>(&'a self, to: AgentRequest<'a>) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&to);
        Box::pin(
            async move { self.service.detach_agent(to.device_id, to.chat_id, to.agent_id, options).await.map(Some) },
        )
    }

    fn discard_agent_worktree<'a>(
        &'a self,
        to: AgentRequest<'a>,
        confirmed: bool,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&to);
        Box::pin(async move {
            self.service
                .discard_agent_worktree(to.device_id, to.chat_id, to.agent_id, confirmed, options)
                .await
                .map(Some)
        })
    }

    fn answer_agent_question<'a>(
        &'a self,
        to: AgentRequest<'a>,
        question_id: &'a str,
        reply: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&to);
        Box::pin(async move {
            self.service
                .answer_agent_question(to.device_id, to.chat_id, to.agent_id, question_id, reply, options)
                .await
                .map(Some)
        })
    }

    fn resume_workflow<'a>(
        &'a self,
        asked: AgentRequest<'a>,
        workflow_id: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        let options = roster_options(&asked);
        Box::pin(async move {
            self.service.resume_workflow(asked.device_id, asked.chat_id, workflow_id, options).await.map(Some)
        })
    }
}

fn roster_options(asked: &AgentRequest<'_>) -> AgentRosterProjectionOptions {
    AgentRosterProjectionOptions::from_grants(asked.grants)
}

/// The progress grants a host with this service offers (`advertisedServerCapabilities`): tasks
/// always; the roster and every display-only opt-in of it when runs can be read; the controls,
/// questions and workflow resume only while something answers them.
pub fn served_progress(service: &ChatProgressService) -> Vec<Capability> {
    let mut served = vec![Capability::TasksRead];
    if !service.supports_agent_roster() {
        return served;
    }
    served.extend([Capability::AgentsRead, Capability::AgentsWorktrees, Capability::AgentsBackgroundV1]);
    if service.supports_agent_control() {
        served.push(Capability::AgentsControlV1);
    }
    if service.supports_agent_questions() {
        served.push(Capability::AgentsQuestionsV1);
    }
    served.extend([
        Capability::AgentsAcceptanceV1,
        Capability::AgentsCustomV1,
        Capability::AgentsUsageV1,
        Capability::AgentsWatchdogV1,
        Capability::AgentsWorkflowsV1,
    ]);
    if service.supports_workflow_resume() {
        served.push(Capability::AgentsWorkflowResumeV1);
    }
    served
}

struct ProgressSseCursor(Box<dyn ProgressCursor>);

impl SseCursor for ProgressSseCursor {
    fn pull(&mut self) -> Pull {
        match self.0.pull() {
            ProgressPull::Frames(frames) => Pull::Frames(frames),
            ProgressPull::Wait => Pull::Wait,
            ProgressPull::Abort => Pull::Abort,
        }
    }

    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.0.changed()
    }

    fn close(&mut self, _finished: bool) {
        self.0.close();
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// The reply for one progress subscription.
pub fn open_progress_sse(cursor: Box<dyn ProgressCursor>, timing: SseTiming, shutdown: CancellationToken) -> Reply {
    let resumed = cursor.resumed();
    open_cursor_sse_demand(
        Box::new(ProgressSseCursor(cursor)),
        timing,
        shutdown,
        None,
        vec![("aiden-progress-resumed".to_owned(), if resumed { "true" } else { "false" }.to_owned())],
    )
}
