//! The tools a durable Bot on `aiden serve` is offered, what each call must pass first, and what it
//! runs (`currentTools`, `checkPolicy` and `requestApproval` in `packages/cli/src/bot-durable.ts`).

use aiden_bot_runtime::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use aiden_bot_runtime::bot_approvals::BotApprovalRequest;
use aiden_bot_runtime::bot_extension::{
    BOT_CODEMODE_TOOL_NAME, BotRuntimePolicyDecision, BotRuntimeRequirement, BotRuntimeToolCheck, bot_memory_agent_tool,
};
use aiden_bot_runtime::bot_tool_policy::composio_service_call_requires_foreground;
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tools::host::{HostTool, Outcome, failed, recall_candidate};
use aiden_bot_runtime::tools::{
    BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, error_tool_result, text_result,
};
use aiden_bots::ingress::bot_turn_attended;
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::memory::tool::BotMemoryToolOptions;
use aiden_bots::messages::shared::{BotMessageTurnKind, bot_message_turn_of};
use aiden_bots::system_prompt::BOT_ROUTINES_TOOL_NAME;
use aiden_bots::wake_ups::BOT_WAKE_UP_TOOL_NAME;
use aiden_mcp::identity::has_mcp_agent_tool_name_shape;

use super::super::*;
use super::access::BotAccess;
use crate::bot_routines_proactive::{
    CLI_ROUTINE_APPROVAL_REFUSED, CLI_ROUTINE_STEP_APPROVAL_REFUSED, check_cli_routine_mcp_call,
    routine_task_id_from_request,
};

/// main's words for a tool the Bot lost since it was offered (`bot-durable.ts:426,432`).
const TOOL_GONE: &str = "This Bot tool is no longer available.";
const CONNECTION_CHANGED: &str = "The connection tool changed before invocation.";
const ANALYZE_IMAGE: &str = "analyze_image";
const SUBAGENTS: &str = "subagents";
const MESSAGE_BOT: &str = "message_bot";

/// A token that ends with `signal`.
fn token_of(signal: &BotSignal) -> CancellationToken {
    let token = CancellationToken::new();
    let ended = token.clone();
    signal.add_listener(move || ended.cancel());
    token
}

fn answered(text: String, is_error: bool) -> AgentToolResult {
    if is_error { error_tool_result(text, Value::Null) } else { text_result(text) }
}

/// The one routine every input of a turn belongs to.
pub(in crate::serve_startup) fn single_routine(request_ids: &[Option<String>]) -> Option<&str> {
    let mut tasks = request_ids.iter().map(|id| id.as_deref().and_then(routine_task_id_from_request));
    let first = tasks.next()??;
    tasks.all(|task| task == Some(first)).then_some(first)
}

/// One offered tool: its declaration, and how a call finds its code.
fn offered(bots: &Arc<CliBots>, bot_id: &str, tool: Tool, label: &str) -> BotToolCandidate {
    let shape = HostTool::declared(&tool.name, label, &tool.description, tool.parameters, TOOL_GONE);
    let (bots, bot_id, name) = (Arc::downgrade(bots), bot_id.to_owned(), tool.name);
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Unsafe), move |call| {
        let (bots, bot_id, name) = (bots.clone(), bot_id.clone(), name.clone());
        shape.running(move |_, arguments, _| {
            let (bots, bot_id, name, call) = (bots.upgrade(), bot_id.clone(), name.clone(), call.clone());
            async move {
                let bots = bots.ok_or_else(|| failed("Aiden is stopping."))?;
                bots.run_bot_tool(&bot_id, &name, &call, &arguments_to_serde(&arguments)).await
            }
        })
    })
}

fn tool(name: &str, description: &str, parameters: aiden_json::Value) -> Tool {
    Tool { name: name.to_owned(), description: description.to_owned(), parameters, constrained_sampling: None }
}

impl CliBots {
    /// Every tool `bot_id` is offered now.
    pub(in crate::serve_startup) async fn bot_tools(
        self: &Arc<Self>,
        bot_id: &str,
    ) -> Result<Vec<BotToolCandidate>, String> {
        let access = self.bot_access(bot_id, None).await?;
        let mut tools = Vec::new();
        for spec in &access.specs {
            let declared = tool(&spec.name, &spec.description, spec.parameters.clone());
            tools.push(offered(self, bot_id, declared, &spec.label));
        }
        for (handle, _) in &access.mcp {
            let description = handle.remote_descriptor.description.as_deref().unwrap_or(&handle.label);
            let declared = tool(&handle.name, description, serde_to_aiden_json(&handle.parameters));
            tools.push(offered(self, bot_id, declared, &handle.label).mcp());
        }
        for skill in &access.skills {
            let description = format!("{}: {}", skill.label, skill.description);
            let declared =
                tool(&skill.tool_name, &description, aiden_json::json!({ "type": "object", "properties": {} }));
            tools.push(offered(self, bot_id, declared, &skill.label));
        }
        if access.vision.is_some() {
            let declared = tool(
                ANALYZE_IMAGE,
                "Analyze an image attachment from this Bot conversation using the granted vision model.",
                aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "attachmentIndex": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["prompt"]
                }),
            );
            tools.push(offered(self, bot_id, declared, "Analyze image"));
        }
        if access.subagents {
            let declared = tool(
                SUBAGENTS,
                "Delegate a read-only investigation helper sharing this turn's 60-minute budget.",
                aiden_json::json!({
                    "type": "object",
                    "properties": { "prompt": { "type": "string" }, "task": { "type": "string" } }
                }),
            );
            tools.push(offered(self, bot_id, declared, "Helper"));
        }
        if !access.codemode {
            // Its place is taken, so the runtime adds none of its own; the model is never told of it.
            let refused = "Tool codemode is not granted to this Bot.";
            let shape = HostTool::declared(BOT_CODEMODE_TOOL_NAME, "Code", refused, aiden_json::json!({}), refused);
            tools.push(BotToolCandidate::new(Arc::new(shape), Some(BotToolReplay::Safe)));
        }
        let (owner, scheduling) = (Arc::downgrade(self), bot_id.to_owned());
        let options = BotMemoryToolOptions::new().with_can_schedule(Arc::new(move || {
            Ok(owner.upgrade().is_some_and(|bots| bots.plans_routines(&scheduling)))
        }));
        let memory = Arc::clone(&self.host.memory).as_access();
        tools.push(BotToolCandidate::new(bot_memory_agent_tool(bot_id, memory, options), Some(BotToolReplay::Safe)));
        tools.push(recall_candidate(bot_id, &self.bot_service));
        tools.extend(self.planning_tools(bot_id));
        if access.messages_bots {
            let declared = tool(
                MESSAGE_BOT,
                "Send a message to another Bot and get its reply.",
                // main/services/bot-messages/tool.ts:16-31
                aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "bot": { "type": "string", "description": "The Bot's id or name." },
                        "message": { "type": "string" }
                    }
                }),
            );
            tools.push(offered(self, bot_id, declared, "Message a Bot"));
        }
        Ok(tools)
    }

    /// Whether this call may run, and whether the person is asked first.
    pub(in crate::serve_startup) async fn check_bot_tool(
        &self,
        bot_id: &str,
        call: BotRuntimeToolCheck,
    ) -> Result<BotRuntimePolicyDecision, String> {
        let name = call.tool_name.as_str();
        (self.make_authority_revalidator(bot_id))()?;
        match name {
            BOT_ROUTINES_TOOL_NAME if !self.may_schedule(bot_id) => {
                return Ok(BotRuntimePolicyDecision::block("Schedules are off for this Bot."));
            }
            BOT_WAKE_UP_TOOL_NAME if !(self.may_schedule(bot_id) && self.wakes_itself(bot_id)) => {
                return Ok(BotRuntimePolicyDecision::block("Wake-ups are off for this Bot turn."));
            }
            _ => {}
        }
        let attended = bot_turn_attended(&call.request_ids);
        if has_mcp_agent_tool_name_shape(name) {
            let access = self.bot_access(bot_id, Some(name)).await?;
            let Some((handle, _)) = access.mcp.iter().find(|(handle, _)| handle.name == name) else {
                return Ok(BotRuntimePolicyDecision::block(CONNECTION_CHANGED));
            };
            if attended {
                let summary = format!("Allow {}?", handle.label);
                return Ok(BotRuntimePolicyDecision::ask(BotRuntimeRequirement::summary(summary)));
            }
            return Ok(match self.routine_may_read(bot_id, &call, handle).await? {
                Ok(()) => BotRuntimePolicyDecision::allow(),
                Err(refusal) => BotRuntimePolicyDecision::block(refusal),
            });
        }
        if !self.bot_approval_rules(bot_id)?.asks(name) {
            return Ok(BotRuntimePolicyDecision::allow());
        }
        if !attended {
            return Ok(BotRuntimePolicyDecision::block(CLI_ROUTINE_STEP_APPROVAL_REFUSED));
        }
        let summary = daemon_approval_summary(name, &call.args);
        Ok(BotRuntimePolicyDecision::ask(BotRuntimeRequirement::summary(summary)))
    }

    /// Whether the routine that runs has the person's word for this read (`bot-durable.ts:578-640`).
    async fn routine_may_read(
        &self,
        bot_id: &str,
        call: &BotRuntimeToolCheck,
        handle: &McpAgentToolHandle,
    ) -> Result<Result<(), &'static str>, String> {
        if handle.remote_descriptor == bot_composio_service_descriptor()
            && composio_service_call_requires_foreground(&call.args)
        {
            return Ok(Err("Composio connection setup needs the person in the foreground."));
        }
        let Some(task_id) = single_routine(&call.request_ids) else { return Ok(Err(CLI_ROUTINE_APPROVAL_REFUSED)) };
        let routine_inputs = match &call.has_routine_inputs {
            Some(check) => check().await?,
            None => false,
        };
        // Asked at every call: the person can take a read back while the turn runs.
        let approved = if routine_inputs { self.approved_reads(bot_id, task_id).await } else { None };
        let live = handle.live_remote_descriptor().await.unwrap_or(None);
        let descriptor = live.as_ref().unwrap_or(&handle.remote_descriptor);
        Ok(check_cli_routine_mcp_call(approved.as_deref(), &handle.server_id, descriptor, &call.args))
    }

    /// Shows the person one question and waits for the answer.
    pub(in crate::serve_startup) async fn ask_person(
        self: &Arc<Self>,
        request: BotApprovalRequest,
    ) -> Result<BotApprovalDecision, String> {
        let (bot_id, wait_id) = (request.bot_id.clone(), request.wait_id.clone());
        let (answer, answers) = tokio::sync::oneshot::channel::<bool>();
        let pending = PendingBotApproval {
            wait_id: wait_id.clone(),
            bot_id: bot_id.clone(),
            summary: request.summary.clone(),
            created_at: self.clock.now_ms(),
            responder: Arc::new(Mutex::new(Some(answer))),
        };
        self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).insert(wait_id.clone(), pending);
        self.signals.set_needs_you(&bot_id, true).await;
        self.bot_changed(&bot_id);
        // A server that stops ends the turn, which waits for Resume and asks again. Nobody declined.
        let stopped = async {
            match &request.signal {
                Some(signal) => signal.cancelled().await,
                None => self.stopping.cancelled().await,
            }
        };
        let interrupted = || "Bot turn interrupted while waiting for approval.".to_owned();
        let answer = tokio::select! {
            () = stopped => Err(interrupted()),
            answer = answers => answer.map_err(|_| interrupted()),
        };
        self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).remove(&wait_id);
        self.signals.set_needs_you(&bot_id, false).await;
        self.bot_changed(&bot_id);
        Ok(BotApprovalDecision {
            id: wait_id,
            authorization_fingerprint: request.authorization_fingerprint,
            answer: if answer? { BotApprovalAnswer::Allow } else { BotApprovalAnswer::Deny },
            source: BotApprovalSource::Person,
        })
    }

    /// Runs one call that passed its checks, with what the Bot may use now.
    async fn run_bot_tool(self: &Arc<Self>, bot_id: &str, name: &str, call: &BotToolCall, args: &Value) -> Outcome {
        let cancel = token_of(&call.signal);
        let mut access = self.bot_access(bot_id, Some(name)).await.map_err(failed)?;
        (access.admission.revalidate_before_effect)().map_err(failed)?;
        if has_mcp_agent_tool_name_shape(name) {
            return run_connection_tool(&access, name, call, args, &cancel).await;
        }
        if let Some(spec) = access.specs.iter().find(|spec| spec.name == name) {
            let ran = execute_spec_tool_protected(spec, &access.admission, &call.call_id, args, &cancel).await;
            return Ok(ran.map_or_else(|error| answered(format!("Error: {error}"), true), |text| answered(text, false)));
        }
        if let Some(skill) = access.skills.iter().find(|skill| skill.tool_name == name) {
            let now = fs::read_to_string(&skill.path).map_err(|_| failed("Bot skill is no longer available."))?;
            return Ok(if now.contains(&skill.instructions) {
                answered(skill.instructions.clone(), false)
            } else {
                answered("Error: Bot skill changed before invocation.".to_owned(), true)
            });
        }
        match name {
            ANALYZE_IMAGE => match access.vision.take() {
                Some(vision) => self.analyze_image(&access, vision, call, args).await,
                None => Err(failed(TOOL_GONE)),
            },
            SUBAGENTS if access.subagents => self.ask_helper(bot_id, access, call, args, cancel).await,
            MESSAGE_BOT if access.messages_bots => self.message_bot(bot_id, call, args, &cancel).await,
            _ => Err(failed(TOOL_GONE)),
        }
    }

    async fn message_bot(
        self: &Arc<Self>,
        bot_id: &str,
        call: &BotToolCall,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Outcome {
        let text = |keys: [&str; 2]| keys.iter().find_map(|key| args.get(*key)).and_then(Value::as_str).unwrap_or("");
        // A Bot that used the tool on an earlier version may repeat its old argument names.
        let (to, message) = (text(["bot", "toBotId"]), text(["message", "text"]));
        if to.is_empty() || message.is_empty() {
            return Err(failed("Sending needs both \"bot\" and \"message\"."));
        }
        // How many Bot messages led to this turn.
        let ids = call.request_ids().map_err(failed)?;
        let hops = ids.iter().map(|id| match bot_message_turn_of(id.as_deref()) {
            BotMessageTurnKind::Message { hop, .. } => u32::from(hop),
            _ => 0,
        });
        let depth = hops.max().unwrap_or(0);
        let sent = tokio::select! {
            sent = self.send_bot_message(bot_id, to, message, depth, true) => sent,
            () = cancel.cancelled() => return Err(failed("Bot turn interrupted.")),
        };
        Ok(match sent {
            Ok(sent) => {
                let reply = sent.pointer("/reply/reply").and_then(Value::as_str).unwrap_or("");
                answered(format!("<bot_reply from=\"{to}\">{reply}</bot_reply>"), false)
            }
            Err(error) => answered(format!("Error: {error}"), true),
        })
    }

    /// Asks the granted vision model about one of the conversation's images.
    async fn analyze_image(
        &self,
        access: &BotAccess,
        (provider_id, model_id): (String, String),
        call: &BotToolCall,
        args: &Value,
    ) -> Outcome {
        let prompt = args.get("prompt").and_then(Value::as_str).unwrap_or("Describe this image.");
        let index = args.get("attachmentIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut entries = call.full_entries.as_ref().map_or_else(|| Ok(Vec::new()), |read| read()).map_err(failed)?;
        entries.reverse();
        let parts = entries.iter().flat_map(|entry| &entry.model).filter(|message| message["role"] == "user");
        let mut images = parts
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .filter(|part| part["type"] == "image");
        let Some(image) = images.nth(index) else {
            return Ok(answered("Error: No image attachment found at the requested index.".to_owned(), true));
        };
        let Some(data) = image["data"].as_str() else {
            return Ok(answered("Error: Attachment has no image data.".to_owned(), true));
        };
        let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone()).map_err(failed)?;
        runtime.bind_authority(Arc::clone(&access.admission.revalidate_before_effect));
        let resolved = runtime.resolve_runtime_for_provider_or_custom(&provider_id, &model_id).map_err(failed)?;
        let mime_type = image["mimeType"].as_str().unwrap_or("image/png").to_owned();
        let context = Context {
            system_prompt: Some("Analyze the attached image carefully and concisely.".to_owned()),
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Blocks(vec![
                    Content::text(prompt.to_owned()),
                    Content::Image(ImageContent { data: data.to_owned(), mime_type }),
                ]),
                timestamp: self.clock.now_ms() as f64,
            })],
            tools: None,
        };
        let message = self.ask_model(resolved, context, &call.signal).await.map_err(failed)?;
        let texts = message.content.iter().filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        });
        Ok(answered(texts.collect::<Vec<_>>().join("\n"), false))
    }

    /// Hands a read-only task to a helper. Every helper of one turn shares one clock.
    async fn ask_helper(
        self: &Arc<Self>,
        bot_id: &str,
        access: BotAccess,
        call: &BotToolCall,
        args: &Value,
        cancel: CancellationToken,
    ) -> Outcome {
        let run = call.input_ids().map_err(failed)?;
        let helper = self.host.helper(bot_id, &run, || self.new_helper(bot_id, access));
        let task = args.get("prompt").or_else(|| args.get("task")).and_then(Value::as_str);
        let done = helper.invoke(task.unwrap_or("Investigate the workspace."), Vec::new(), cancel).await;
        let done = done.map_err(failed)?;
        let text = if done.summary.is_empty() {
            done.warning.unwrap_or_else(|| "Helper completed.".to_owned())
        } else {
            done.summary
        };
        Ok(answered(text, matches!(done.status, SubagentTaskStatus::Failed)))
    }

    fn new_helper(&self, bot_id: &str, access: BotAccess) -> BotSubagentTool {
        let readers = access.specs.iter().filter(|spec| SUBAGENT_READ_TOOL_NAMES.contains(&spec.name.as_str()));
        let read_tools = readers.map(|spec| helper_tool(spec.clone(), access.admission.clone())).collect();
        let (provider_id, model_id, resolved) = access.model;
        let stream: Arc<dyn aiden_agent_core::StreamFn> = Arc::new(CliModelStreamFn::new(resolved.clone()));
        let revalidate = self.make_authority_revalidator(bot_id);
        let ended = self.helper_hooks(bot_id, access.working_dir.clone());
        let helpers = create_bot_subagent_tool(
            Arc::clone(&self.clock),
            self.agent_dir.clone(),
            access.working_dir,
            provider_id,
            model_id,
            Some(resolved.model),
            Some(stream),
            read_tools,
            move || revalidate(),
            self.env.iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect(),
        );
        helpers.when_ended(ended)
    }
}

fn helper_tool(spec: ToolSpec, admission: BotToolAdmissionPort) -> AssembledChildTool {
    AssembledChildTool {
        name: spec.name.clone(),
        label: spec.name.clone(),
        description: spec.description.clone(),
        parameters: aiden_json_to_serde(&spec.parameters),
        execute: Arc::new(move |call_id: String, args| {
            let (spec, admission) = (spec.clone(), admission.clone());
            Box::pin(async move {
                let cancel = CancellationToken::new();
                let text = execute_spec_tool_protected(&spec, &admission, &call_id, &args, &cancel).await?;
                Ok(AgentToolResult { content: vec![Content::text(text)], ..AgentToolResult::default() })
            })
        }),
    }
}

/// Runs a connection's tool only while it is the tool the person granted.
async fn run_connection_tool(
    access: &BotAccess,
    name: &str,
    call: &BotToolCall,
    args: &Value,
    cancel: &CancellationToken,
) -> Outcome {
    let Some((handle, stored)) = access.mcp.iter().find(|(handle, _)| handle.name == name) else {
        return Err(failed(CONNECTION_CHANGED));
    };
    let live = handle.live_remote_descriptor().await.unwrap_or(None);
    if !bot_mcp_live_tool_matches_grant(stored, live.as_ref()) {
        return Err(failed(CONNECTION_CHANGED));
    }
    let ran = tokio::select! {
        ran = handle.execute(&call.call_id, args.clone()) => ran,
        () = cancel.cancelled() => return Err(failed("Bot turn interrupted.")),
    };
    Ok(ran.map_or_else(|error| answered(format!("Error: {error}"), true), |value| answered(value.to_string(), false)))
}
