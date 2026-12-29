//! A chat's delegated agents (`/chats/{chatId}/agents*` and `/chats/{chatId}/workflows/*`): the
//! roster a phone reads, and the controls, question replies and workflow resume it may send.

use aiden_json::Value;
use aiden_remote_host::ports::{AgentRequest, ChatProgressPort};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::agent_roster::{
    parse_agent_discard_worktree_request, parse_agent_question_answer_request, parse_agent_steer_request,
};
use aiden_remote_proto::routes::RouteLabel;
use aiden_remote_proto::{Capability, ErrorCode};

use crate::chats::ChatAccess;
use crate::devices::{self, Device};
use crate::http::{Reply, endpoint_unavailable, invalid, is_safe_id, require_no_query, url_search_params};
use crate::router::{
    Ctx, Request, Router, begin_chat_mutation, header_value, read_json_body, require_chat_access, require_empty_object,
};
use aiden_remote_proto::routes::RouteMatch;

fn denied(message: &str) -> HostError {
    HostError::service(ErrorCode::CapabilityDenied, message, 403)
}

/// `chatAgentsQuery(query)`: nothing, or one `turnId`.
fn chat_agents_query(query: &str) -> HostResult<Option<String>> {
    if query.is_empty() {
        return Ok(None);
    }
    let bad = || invalid("The chat agent roster query is invalid.");
    let params = url_search_params(query);
    if params.len() != 1 || params[0].0 != "turnId" {
        return Err(bad());
    }
    let turn_id = &params[0].1;
    if !is_safe_id(turn_id) || turn_id.len() > 128 {
        return Err(bad());
    }
    Ok(Some(turn_id.clone()))
}

/// `hasBody(request)` with the empty-object requirement for retry/detach/workflow-resume.
async fn optional_empty_body(request: &mut Request) -> HostResult<()> {
    let has_body = header_value(request, "content-type").is_some()
        || header_value(request, "content-length").is_some_and(|value| value != "0")
        || header_value(request, "transfer-encoding").is_some();
    if !has_body {
        return Ok(());
    }
    let body = read_json_body(request, 64).await?;
    require_empty_object(&body)
}

fn negotiated(device: &Device) -> HostResult<()> {
    // Targeting an agent requires being able to see it: every control is gated on the same
    // negotiated read grant as the roster.
    if !device.accepts_progress || !device.has(Capability::AgentsRead) {
        return Err(devices::capability_denied());
    }
    Ok(())
}

impl Router {
    fn progress_port(&self) -> HostResult<&dyn ChatProgressPort> {
        self.extensions().progress_port.as_deref().ok_or_else(endpoint_unavailable)
    }

    /// The port, while this host serves `capability` (`agentControlSupported` and its siblings).
    fn agent_port(&self, capability: Capability) -> HostResult<&dyn ChatProgressPort> {
        let port = self.progress_port()?;
        if !self.extensions().progress.contains(&capability) {
            return Err(endpoint_unavailable());
        }
        Ok(port)
    }

    /// The delegated-agent routes. The reply is always the roster as this device may read it.
    pub(crate) async fn agent_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        (path, query): (&str, &str),
        found: &RouteMatch,
    ) -> HostResult<Reply> {
        let label = found.spec.label;
        let chat_id = found.param("chatId").unwrap_or_default();
        let agent_id = found.param("agentId").unwrap_or_default();
        if label == RouteLabel::ChatAgents {
            ctx.route = label;
            let turn_id = chat_agents_query(query)?;
            let device = self.authenticate(request, ctx, &[Capability::ChatRead], path).await?;
            let port = self.agent_port(Capability::AgentsRead)?;
            negotiated(&device)?;
            require_chat_access(self.chats()?, &device, chat_id, ChatAccess::Read, "chat").await?;
            let asked = target(&device, chat_id, "");
            let roster = port.agent_roster(asked, turn_id.as_deref()).await?.ok_or_else(endpoint_unavailable)?;
            return self.json(request, 200, &roster);
        }
        require_no_query(query)?;
        ctx.route = label;
        let device = self.authenticate(request, ctx, &[Capability::ChatWrite], path).await?;
        let chats = self.chats()?;
        let to = target(&device, chat_id, agent_id);
        let roster = match label {
            RouteLabel::ChatAgentInterrupt => {
                let port = self.progress_port()?;
                negotiated(&device)?;
                let _turn = begin_chat_mutation(chats, &device, chat_id, "chat").await?;
                port.interrupt_agent(to).await?
            }
            RouteLabel::ChatAgentQuestionAnswer => {
                let port = self.agent_port(Capability::AgentsQuestionsV1)?;
                negotiated(&device)?;
                if !device.has(Capability::AgentsQuestionsV1) {
                    return Err(denied("This device does not have access to delegated agent questions."));
                }
                let body = read_json_body(request, 16_384).await?;
                let answer = parse_agent_question_answer_request(Some(&body), "Agent question answer request")
                    .map_err(|error| invalid(error.message()))?;
                let question_id = found.param("questionId").unwrap_or_default();
                let _turn = begin_chat_mutation(chats, &device, chat_id, "chat").await?;
                port.answer_agent_question(to, question_id, &answer.reply).await?
            }
            RouteLabel::ChatWorkflowResume => {
                let port = self.agent_port(Capability::AgentsWorkflowResumeV1)?;
                negotiated(&device)?;
                if !device.has(Capability::AgentsWorkflowsV1) || !device.has(Capability::AgentsWorkflowResumeV1) {
                    return Err(denied("This device does not have access to workflow resume."));
                }
                optional_empty_body(request).await?;
                let workflow_id = found.param("workflowId").unwrap_or_default();
                let _turn = begin_chat_mutation(chats, &device, chat_id, "chat").await?;
                port.resume_workflow(to, workflow_id).await?
            }
            _ => self.agent_control(request, &device, to, label).await?,
        };
        self.json(request, 200, &roster.ok_or_else(endpoint_unavailable)?)
    }

    async fn agent_control(
        &self,
        request: &mut Request,
        device: &Device,
        to: AgentRequest<'_>,
        label: RouteLabel,
    ) -> HostResult<Option<Value>> {
        let port = self.agent_port(Capability::AgentsControlV1)?;
        negotiated(device)?;
        if !device.has(Capability::AgentsControlV1) {
            return Err(denied("This device does not have access to delegated agent controls."));
        }
        let chats = self.chats()?;
        match label {
            RouteLabel::ChatAgentSteer => {
                let body = read_json_body(request, 16_384).await?;
                let steer = parse_agent_steer_request(Some(&body), "Agent steer request")
                    .map_err(|error| invalid(error.message()))?;
                let _turn = begin_chat_mutation(chats, device, to.chat_id, "chat").await?;
                port.steer_agent(to, &steer.instruction).await
            }
            RouteLabel::ChatAgentRetry => {
                optional_empty_body(request).await?;
                let _turn = begin_chat_mutation(chats, device, to.chat_id, "chat").await?;
                port.retry_agent(to).await
            }
            RouteLabel::ChatAgentDetach => {
                optional_empty_body(request).await?;
                if !device.has(Capability::AgentsBackgroundV1) {
                    return Err(denied("Detaching an agent to the background requires agents:background-v1."));
                }
                let _turn = begin_chat_mutation(chats, device, to.chat_id, "chat").await?;
                port.detach_agent(to).await
            }
            _ => {
                if !device.has(Capability::AgentsWorktrees) {
                    return Err(denied("Discarding a worktree requires agents:worktrees."));
                }
                let body = read_json_body(request, 256).await?;
                let discard = parse_agent_discard_worktree_request(Some(&body), "Agent discard worktree request")
                    .map_err(|error| invalid(error.message()))?;
                let _turn = begin_chat_mutation(chats, device, to.chat_id, "chat").await?;
                port.discard_agent_worktree(to, discard.confirmed).await
            }
        }
    }
}

fn target<'a>(device: &'a Device, chat_id: &'a str, agent_id: &'a str) -> AgentRequest<'a> {
    AgentRequest { device_id: &device.id, chat_id, agent_id, grants: &device.capabilities }
}
