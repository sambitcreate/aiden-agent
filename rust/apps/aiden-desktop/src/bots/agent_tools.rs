//! Adapters from the Bot services' own tools to the [`AgentTool`]s a Bot turn calls
//! (`bot-runtime/bot-tool-candidates.ts` and the candidates each service exports in TS).
//!
//! Each candidate is bound per call: it reads the calling conversation, keeps its identity in the
//! durable task memo and writes its cards through that conversation. A call with no conversation is
//! refused, never answered as if it had worked.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, SpecTool, ToolFailure, ToolUpdates};
use aiden_bot_runtime::bot_compaction::durable_to_memory_entry;
use aiden_bot_runtime::bot_execution::bot_execution_runtime;
use aiden_bot_runtime::bot_proactive_tools::{entry_brings_outside_content, extract_user_text};
use aiden_bot_runtime::bot_session_service::BotSessionService;
use aiden_bot_runtime::bot_tool_assembly::{
    BotImageAttachment, VisionAnalysisAuthority, VisionDependencies, image_attachments_from_entries, inspect_image_tool,
};
use aiden_bot_runtime::durable_harness::{DurableConversation, EntryRecord};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::live_projection::{BOT_PEER_MESSAGE_ENTRY_KIND, BOT_SHARED_IMAGE_ENTRY_KIND};
use aiden_bot_runtime::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, to_aiden, to_serde};
use aiden_bots::managed_workspace::BotManagedWorkspaceIncarnation;
use aiden_bots::memory::recall::create_bot_recall_tool;
use aiden_bots::memory::transcript::{ContentPart, MemoryTool, SubmissionRecord};
use aiden_bots::messages::candidate::{MessageBotOfferDeps, message_bot_offer};
use aiden_bots::messages::shared::BotMessageCancel;
use aiden_bots::messages::tool::MessageBotToolCall;
use aiden_bots::open_work::host_origin::{RoutineOriginLookupPorts, create_bot_open_work_routine_origin};
use aiden_bots::open_work::provenance::{BotRoutineInputOrigin, BotToolCallEntry, BotToolCallSubmission};
use aiden_bots::open_work::service::BotOpenWorkService;
use aiden_bots::open_work::store::BotOpenWorkOrigin;
use aiden_bots::open_work::tool::{
    BotOpenWorkCallContext, BotOpenWorkTool, BotOpenWorkToolArgs, BotOpenWorkToolPorts, open_work_tool_declaration,
};
use aiden_bots::runtime_authority::BotRuntimeEffectiveAuthority;
use aiden_bots::settings_changes::{
    BotSettingsChangeService, UpdateBotTool, UpdateBotToolCall, UpdateBotToolDeps, UpdateBotToolEntry,
    update_bot_owner_started, update_bot_tool_declaration,
};
use aiden_bots::share_image_tool::{BotShareImageToolOptions, bot_share_image_tool};
use aiden_bots::skills::{BotSkillProposalService, execute_propose_skill_tool, propose_skill_tool_declaration};
use aiden_bots::workspace_chats::tool::{BotWorkspaceChatsCall, BotWorkspaceChatsDeps, BotWorkspaceChatsTool};
use aiden_json::Object;
use aiden_pi_ai::types::Content;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

type Outcome = Result<AgentToolResult, ToolFailure>;
type Run = Arc<dyn Fn(String, Object, CancelSignal) -> BoxFuture<'static, Outcome> + Send + Sync>;

/// One tool's declaration with the code a call runs.
#[derive(Clone)]
struct HostTool {
    name: String,
    label: String,
    description: String,
    parameters: aiden_json::Value,
    run: Run,
}

impl HostTool {
    /// The declaration alone: what a call without its conversation gets.
    fn declared(name: &str, label: &str, description: &str, parameters: aiden_json::Value, refusal: &str) -> Self {
        let refusal = refusal.to_owned();
        Self {
            name: name.to_owned(),
            label: label.to_owned(),
            description: description.to_owned(),
            parameters,
            run: Arc::new(move |_, _, _| {
                let refusal = refusal.clone();
                Box::pin(async move { Err(ToolFailure(refusal)) })
            }),
        }
    }

    fn running<F>(&self, run: impl Fn(String, Object, CancelSignal) -> F + Send + Sync + 'static) -> Arc<dyn AgentTool>
    where
        F: Future<Output = Outcome> + Send + 'static,
    {
        Arc::new(Self { run: Arc::new(move |id, args, signal| Box::pin(run(id, args, signal))), ..self.clone() })
    }
}

#[async_trait::async_trait]
impl AgentTool for HostTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(&self, id: &str, arguments: Object, signal: CancelSignal, _updates: ToolUpdates) -> Outcome {
        (self.run)(id.to_owned(), arguments, signal).await
    }
}

fn failed(error: impl std::fmt::Display) -> ToolFailure {
    ToolFailure(error.to_string())
}

fn stopped(signal: &BotSignal) -> ToolFailure {
    ToolFailure(signal.reason_or("This operation was aborted"))
}

/// The calling conversation. A pause or delete holds the Bot's lane while it waits for this call to
/// end, so the wait gives up as soon as the call is stopped.
async fn conversation(
    sessions: &BotSessionService,
    bot_id: &str,
    call: &BotToolCall,
) -> Result<DurableConversation, ToolFailure> {
    tokio::select! {
        biased;
        () = call.signal.cancelled() => Err(stopped(&call.signal)),
        opened = sessions.conversation(bot_id) => opened.map_err(failed),
    }
}

/// Runs a synchronous service call off the async workers: it may take file locks or wait for a lane.
async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, ToolFailure> {
    tokio::task::spawn_blocking(work).await.map_err(failed)?.map_err(ToolFailure)
}

fn entry_appender(call: &BotToolCall) -> impl Fn(&str, Value) -> Result<(), String> + Send + Sync + Clone + 'static {
    let append = call.append_entry.clone();
    move |kind: &str, data: Value| {
        let append = append.as_ref().ok_or_else(|| "The owning Bot conversation is unavailable.".to_owned())?;
        append(kind, data).map_err(|error| error.message().to_owned())
    }
}

/// `botRecallCandidate`: searches this Bot's own committed conversation.
pub fn recall_candidate(bot_id: &str, sessions: &BotSessionService) -> BotToolCandidate {
    let declaration =
        create_bot_recall_tool(Arc::new(|| Ok(Vec::new())), Arc::new(|ids: &[String]| vec![None; ids.len()]))
            .declaration();
    let shape = HostTool::declared(
        &declaration.name,
        "Recall",
        &declaration.description,
        to_aiden(&declaration.parameters),
        "Recall needs a Bot conversation.",
    );
    let (bot_id, sessions) = (bot_id.to_owned(), sessions.clone());
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Safe), move |call| {
        let (bot_id, sessions) = (bot_id.clone(), sessions.clone());
        shape.running(move |id, arguments, _signal| {
            let (bot_id, sessions, call) = (bot_id.clone(), sessions.clone(), call.clone());
            async move {
                let conversation = conversation(&sessions, &bot_id, &call).await?;
                let params = arguments_to_serde(&arguments);
                let output = off_thread(move || recall(&conversation, &id, &params)).await?;
                Ok(output)
            }
        })
    })
}

fn recall(conversation: &DurableConversation, id: &str, params: &Value) -> Result<AgentToolResult, String> {
    let entries: Vec<_> =
        conversation.all_entries().map_err(|e| e.to_string())?.iter().map(durable_to_memory_entry).collect();
    let records = conversation.clone();
    let tool: Arc<dyn MemoryTool> = create_bot_recall_tool(
        Arc::new(move || Ok(entries.clone())),
        Arc::new(move |ids: &[String]| {
            ids.iter()
                .map(|id| {
                    let record = records.submission_by_request(id).ok().flatten()?;
                    Some(SubmissionRecord {
                        kind: record.sub_type,
                        entry: record.entry.map(|entry| entry.to_string()),
                        status: record.status,
                        answer: record.answer.map(|entry| entry.to_string()),
                    })
                })
                .collect()
        }),
    );
    let signal = aiden_bots::memory::transcript::CancelSignal::new();
    let output = tool.execute(id, params, &signal).map_err(|error| error.to_string())?;
    let content = output
        .content
        .into_iter()
        .map(|part| match part {
            ContentPart::Text { text } => Content::text(text),
            ContentPart::Thinking { thinking } => Content::text(thinking),
            ContentPart::ToolCall { name, .. } => Content::text(name),
        })
        .collect();
    Ok(AgentToolResult {
        content,
        details: serde_json::to_value(&output.details).ok().as_ref().map(to_aiden),
        is_error: output.is_error.then_some(true),
        ..AgentToolResult::default()
    })
}

fn first_message_role(entry: &EntryRecord) -> Option<String> {
    entry.model.first()?.get("role")?.as_str().map(str::to_owned)
}

/// `botOpenWorkCandidate`.
pub fn open_work_candidate(
    bot_id: &str,
    sessions: &BotSessionService,
    service: &Arc<BotOpenWorkService>,
    routines: Arc<dyn RoutineOriginLookupPorts>,
    peers: Option<Arc<dyn DesktopBotPeerHost>>,
) -> BotToolCandidate {
    let declaration = open_work_tool_declaration();
    let shape = HostTool::declared(
        &declaration.name,
        "Open work",
        &declaration.description,
        to_aiden(&declaration.parameters),
        "Open work needs a Bot conversation.",
    );
    let (bot_id, sessions, service) = (bot_id.to_owned(), sessions.clone(), Arc::clone(service));
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Safe), move |call| {
        let (bot_id, sessions, service) = (bot_id.clone(), sessions.clone(), Arc::clone(&service));
        let (routines, peers) = (Arc::clone(&routines), peers.clone());
        shape.running(move |_id, arguments, _signal| {
            let (bot_id, sessions, service) = (bot_id.clone(), sessions.clone(), Arc::clone(&service));
            let (routines, peers, call) = (Arc::clone(&routines), peers.clone(), call.clone());
            async move {
                let args: BotOpenWorkToolArgs =
                    serde_json::from_value(arguments_to_serde(&arguments)).map_err(failed)?;
                let conversation = conversation(&sessions, &bot_id, &call).await?;
                // The run's own claim says whether a peer's final answer started it.
                let peer = bot_execution_runtime().and_then(|run| run.claim().peer.clone());
                let is_peer_return = peer.as_ref().is_some_and(|peer| peer.kind == "return");
                // Resolved here: only the run's own task knows its claim.
                let peer_origin = match &peers {
                    Some(peers) if peer.is_some() => Some(peers.open_work_origin(&bot_id, &call).await),
                    _ => None,
                };
                let text = off_thread(move || {
                    open_work(&bot_id, &conversation, &call, &service, &*routines, peer_origin, is_peer_return, &args)
                })
                .await?;
                Ok(AgentToolResult::text(text))
            }
        })
    })
}

#[expect(clippy::too_many_arguments, reason = "each is one host port of the call")]
fn open_work(
    bot_id: &str,
    conversation: &DurableConversation,
    call: &BotToolCall,
    service: &Arc<BotOpenWorkService>,
    routines: &dyn RoutineOriginLookupPorts,
    peer_origin: Option<Result<BotOpenWorkOrigin, String>>,
    is_peer_return: bool,
    args: &BotOpenWorkToolArgs,
) -> Result<String, String> {
    call.assert_active().map_err(|e| e.message().to_owned())?;
    let request_ids = call.request_ids().map_err(|e| e.message().to_owned())?;
    // An input the host never named has no accepted source to file work under.
    let request_ids: Vec<String> = request_ids.into_iter().map(Option::unwrap_or_default).collect();
    let submissions = request_ids
        .iter()
        .map(|id| {
            let record = conversation.submission_by_request(id).map_err(|e| e.to_string())?;
            Ok(record.map_or_else(
                || BotToolCallSubmission {
                    id: 0,
                    kind: String::new(),
                    status: "missing".to_owned(),
                    request_id: id.clone(),
                    entry: 0,
                },
                |record| BotToolCallSubmission {
                    id: record.id,
                    kind: record.sub_type,
                    status: record.status,
                    request_id: record.request_id.unwrap_or_default(),
                    entry: record.entry.unwrap_or_default(),
                },
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let entries = conversation
        .all_entries()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|entry| BotToolCallEntry {
            id: entry.id,
            first_message_role: first_message_role(&entry),
            text: extract_user_text(&entry.model),
            kind: entry.kind,
            data: entry.data,
        })
        .collect();
    let mut context = BotOpenWorkCallContext::new(request_ids, submissions, entries);
    context.is_peer_return = is_peer_return;
    let memo_call = call.clone();
    context.durable_memo = Some(Arc::new(move |name, candidate| {
        memo_call.require_memo(name, candidate).map_err(|e| e.message().to_owned())
    }));
    let routine_origin = |bot: &str, request: &str, _submission: &str, stored: Option<&BotRoutineInputOrigin>| {
        create_bot_open_work_routine_origin(routines, bot, request, stored)
    };
    let peer = move |_bot: &str| {
        peer_origin.clone().unwrap_or_else(|| Err("This input is not protected peer work.".to_owned()))
    };
    let tool = BotOpenWorkTool::new(
        bot_id,
        BotOpenWorkToolPorts {
            service: Arc::clone(service),
            routine_origin: &routine_origin,
            peer_origin: Some(&peer),
        },
    );
    if call.signal.aborted() {
        return Err(call.signal.reason_or("This operation was aborted"));
    }
    tool.execute(&context, args)
}

fn tool_result_names(entry: &EntryRecord) -> Vec<String> {
    entry
        .model
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("toolResult"))
        .filter_map(|message| message.get("toolName").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// `updateBotCandidate`. Never replayed: a change applies once.
pub fn update_bot_candidate(bot_id: &str, service: &Arc<BotSettingsChangeService>) -> BotToolCandidate {
    let declaration = update_bot_tool_declaration();
    let shape = HostTool::declared(
        &declaration.name,
        "Update Bot",
        &declaration.description,
        to_aiden(&declaration.parameters),
        "update_bot needs its calling Bot conversation.",
    );
    let (bot_id, service) = (bot_id.to_owned(), Arc::clone(service));
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Unsafe), move |call| {
        let (bot_id, service) = (bot_id.clone(), Arc::clone(&service));
        shape.running(move |_id, arguments, _signal| {
            let (bot_id, service) = (bot_id.clone(), Arc::clone(&service));
            let call = call.clone();
            async move {
                // Read before leaving this task: the execution scope is task-local.
                let scope = bot_execution_runtime().map(|runtime| vec![Some(runtime.claim().request_id.clone())]);
                let input = arguments_to_serde(&arguments);
                let text = off_thread(move || {
                    let append = entry_appender(&call);
                    let owner_started = || {
                        let run = call.request_ids().map_err(|e| e.message().to_owned())?;
                        Ok(update_bot_owner_started(scope.as_deref(), Some(&run)))
                    };
                    let tool = UpdateBotTool::new(
                        bot_id,
                        UpdateBotToolDeps { service: &service, owner_started: &owner_started },
                    );
                    let bound = UpdateBotToolCall {
                        // The whole history, not the active context: a summary still says what a page said.
                        entries: &|| {
                            let read = call.full_entries.as_ref().ok_or("This Bot conversation can't be read.")?;
                            Ok(read()
                                .map_err(|e| e.message().to_owned())?
                                .iter()
                                .map(|entry| UpdateBotToolEntry {
                                    tool_result_names: tool_result_names(entry),
                                    outside_input: entry_brings_outside_content(entry),
                                })
                                .collect())
                        },
                        cancelled: &|| call.signal.aborted(),
                        append_entry: &append,
                    };
                    tool.execute(Some(&bound), &input)
                })
                .await?;
                Ok(AgentToolResult::text(text))
            }
        })
    })
}

/// `shareImageCandidate`: the picture goes into the Bot's chat, read from its own pinned folder.
pub fn share_image_candidate(authority: &BotRuntimeEffectiveAuthority) -> BotToolCandidate {
    let root = PathBuf::from(&authority.working_directory);
    let identity = BotManagedWorkspaceIncarnation {
        device: authority.managed_home.incarnation.device.clone(),
        inode: authority.managed_home.incarnation.inode.clone(),
    };
    let options = move |share| BotShareImageToolOptions {
        workspace_root: root.clone(),
        expected_workspace_identity: Some(identity.clone()),
        share,
    };
    let schema = bot_share_image_tool(options(Arc::new(|_, _| Err("Sharing needs a Bot conversation.".to_owned()))));
    BotToolCandidate::bound(Arc::new(SpecTool(schema)), Some(BotToolReplay::Unsafe), move |call| {
        let append = entry_appender(&call);
        Arc::new(SpecTool(bot_share_image_tool(options(Arc::new(move |image, _caption| {
            append(
                BOT_SHARED_IMAGE_ENTRY_KIND,
                json!({
                    "id": image.id,
                    "name": image.name,
                    "mimeType": image.mime_type,
                    "size": image.size,
                    "data": image.data,
                }),
            )
        })))))
    })
}

/// `botMessageOffer`: `message_bot`, when the person's switch and this Bot's own setting allow it.
pub fn message_bot_offer_candidate(
    bot_id: &str,
    deps: &MessageBotOfferDeps,
) -> Result<Option<BotToolCandidate>, String> {
    let Some(offer) = message_bot_offer(bot_id, deps)? else {
        return Ok(None);
    };
    let shape = HostTool::declared(
        offer.tool.name(),
        offer.tool.label(),
        offer.tool.description(),
        offer.tool.parameters(),
        "The owning Bot run is unavailable.",
    );
    let bind = offer.bind;
    Ok(Some(BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Safe), move |call| {
        let bind = Arc::clone(&bind);
        shape.running(move |_id, arguments, _signal| {
            let (bind, call) = (Arc::clone(&bind), call.clone());
            async move {
                let cancel = BotMessageCancel::new();
                let stop = cancel.clone();
                let listener = call.signal.add_listener(move || stop.cancel());
                if call.signal.aborted() {
                    cancel.cancel();
                }
                let signal = call.signal.clone();
                let result = off_thread(move || {
                    let (memo_call, ids_call) = (call.clone(), call.clone());
                    let tool = bind(MessageBotToolCall {
                        memo: Arc::new(move |name, candidate| {
                            memo_call
                                .require_memo(name, to_serde(candidate))
                                .map(|value| to_aiden(&value))
                                .map_err(|e| e.message().to_owned())
                        }),
                        run_request_ids: Arc::new(move || ids_call.request_ids().map_err(|e| e.message().to_owned())),
                        signal: Some(cancel),
                        task_id: call.task_id.clone(),
                    });
                    tool.execute(&aiden_json::Value::Object(arguments))
                })
                .await;
                signal.remove_listener(listener);
                let result = result?;
                Ok(AgentToolResult {
                    content: result.content.into_iter().map(|part| Content::text(part.text)).collect(),
                    details: Some(result.details),
                    is_error: result.is_error.then_some(true),
                    ..AgentToolResult::default()
                })
            }
        })
    })))
}

/// One bounded message a Bot asks its approved-peer host to send (`botPeerCandidate` send).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopPeerSendRequest {
    /// Approved pair id.
    pub peer_id: String,
    /// `"request" | "question" | "status" | "fyi"`.
    pub kind: String,
    /// Short task title.
    pub title: String,
    /// Message text.
    pub text: String,
    /// Correlated exchange id for a follow-up.
    pub exchange_id: Option<String>,
}

/// What the peer host accepted for one sent message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopPeerAccepted {
    /// Exchange id.
    pub exchange_id: String,
    /// Exchange revision.
    pub revision: String,
    /// Exchange state.
    pub state: String,
    /// Whether this call replayed an existing accepted intent.
    pub replayed: bool,
    /// Recipient Bot id.
    pub peer_bot_id: String,
    /// Recipient display name.
    pub peer_name: String,
    /// Message kind.
    pub kind: String,
    /// Creation timestamp (ms).
    pub at: i64,
}

/// The desktop peer host behind the `message_peer` tool. The app's one
/// `DesktopBotPeersService` owns the actual approved pairs, source token, delivery and wake.
#[async_trait::async_trait]
pub trait DesktopBotPeerHost: Send + Sync {
    /// The Bot's approved peer catalog (`BotPeerService::catalog`).
    async fn discover(&self, bot_id: &str) -> Result<Value, String>;
    /// Accept one bounded send under a host-issued source token, then wake delivery.
    async fn accept(
        &self,
        bot_id: &str,
        call: BotToolCall,
        request: DesktopPeerSendRequest,
    ) -> Result<DesktopPeerAccepted, String>;
    /// The exchange a peer-started run may file Open Work under (`botPeerOpenWorkOrigin`).
    async fn open_work_origin(&self, bot_id: &str, call: &BotToolCall) -> Result<BotOpenWorkOrigin, String>;
}

const BOT_PEER_DESCRIPTION: &str = "List only this Bot's owner-approved peers and their routing descriptions. Send a bounded explicit request under the receiving Bot's own current rules. Acceptance means queued or waiting, never completed. Interim question/status/FYI needs a correlated exchange. Status/FYI is a quiet exchange-log update and does not start a model. The host returns the terminal result; never label arbitrary text as a terminal result. Do not send secrets or unrelated conversation history.";

/// `botPeerCandidate`: `message_peer`, bound to the calling Bot task.
pub fn message_peer_candidate(bot_id: &str, host: Arc<dyn DesktopBotPeerHost>) -> BotToolCandidate {
    let parameters = aiden_json::json!({
        "type": "object",
        "properties": {
            "action": { "anyOf": [{ "const": "list" }, { "const": "send" }] },
            "peerId": { "type": "string" },
            "kind": { "anyOf": [
                { "const": "request" }, { "const": "question" }, { "const": "status" }, { "const": "fyi" }
            ] },
            "title": { "type": "string", "maxLength": 160 },
            "text": { "type": "string", "maxLength": 8192 },
            "exchangeId": { "type": "string" }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    let shape = HostTool::declared(
        aiden_bots::ingress::BOT_PEER_TOOL_NAME,
        "Message a Bot",
        BOT_PEER_DESCRIPTION,
        parameters,
        "Messaging needs its actual calling Bot task.",
    );
    let bot_id = bot_id.to_owned();
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Safe), move |call| {
        let (bot_id, host) = (bot_id.clone(), Arc::clone(&host));
        shape.running(move |_id, arguments, _signal| {
            let (bot_id, host, call) = (bot_id.clone(), Arc::clone(&host), call.clone());
            async move {
                let args = arguments_to_serde(&arguments);
                match args.get("action").and_then(Value::as_str) {
                    Some("list") => {
                        let catalog = host.discover(&bot_id).await.map_err(failed)?;
                        Ok(AgentToolResult {
                            content: vec![Content::text(catalog.to_string())],
                            details: None,
                            is_error: None,
                            ..AgentToolResult::default()
                        })
                    }
                    Some("send") => {
                        let field = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
                        let request = DesktopPeerSendRequest {
                            peer_id: field("peerId").ok_or_else(|| failed("peerId is required."))?,
                            kind: field("kind").unwrap_or_else(|| "request".to_owned()),
                            title: field("title").ok_or_else(|| failed("title is required."))?,
                            text: field("text").ok_or_else(|| failed("text is required."))?,
                            exchange_id: field("exchangeId"),
                        };
                        let accepted = host.accept(&bot_id, call.clone(), request).await.map_err(failed)?;
                        let row = json!({
                            "exchangeId": accepted.exchange_id,
                            "direction": "sent",
                            "peerBotId": accepted.peer_bot_id,
                            "peerName": accepted.peer_name,
                            "messageKind": accepted.kind,
                            "at": accepted.at,
                        });
                        let append = call
                            .append_entry
                            .as_ref()
                            .ok_or_else(|| failed("The owning Bot conversation is unavailable."))?;
                        append(BOT_PEER_MESSAGE_ENTRY_KIND, row).map_err(|error| failed(error.message().to_owned()))?;
                        let body = json!({
                            "accepted": true,
                            "exchangeId": accepted.exchange_id,
                            "revision": accepted.revision,
                            "state": accepted.state,
                            "replayed": accepted.replayed,
                        });
                        Ok(AgentToolResult {
                            content: vec![Content::text(body.to_string())],
                            details: None,
                            is_error: None,
                            ..AgentToolResult::default()
                        })
                    }
                    _ => Err(failed("action must be list or send.")),
                }
            }
        })
    })
}

/// A tool whose whole call is one synchronous service function returning JSON and whether it failed.
pub fn json_candidate(
    (name, label, description, parameters): (&str, &str, &str, &Value),
    replay: BotToolReplay,
    execute: impl Fn(&BotToolCall, &Value) -> Result<(Value, bool), String> + Send + Sync + 'static,
) -> BotToolCandidate {
    let shape =
        HostTool::declared(name, label, description, to_aiden(parameters), "This tool needs a Bot conversation.");
    let execute = Arc::new(execute);
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(replay), move |call| {
        let execute = Arc::clone(&execute);
        shape.running(move |_id, arguments, _signal| {
            let (execute, call) = (Arc::clone(&execute), call.clone());
            async move {
                let input = arguments_to_serde(&arguments);
                let (body, is_error) = off_thread(move || execute(&call, &input)).await?;
                Ok(AgentToolResult {
                    content: vec![Content::text(body.to_string())],
                    details: Some(to_aiden(&body)),
                    is_error: is_error.then_some(true),
                    ..AgentToolResult::default()
                })
            }
        })
    })
}

/// Adds an entry to the calling conversation, for tools built with [`json_candidate`].
pub fn append_to_call(call: &BotToolCall, kind: &str, data: Value) -> Result<(), String> {
    entry_appender(call)(kind, data)
}

/// `proposeSkillCandidate`: the Bot's `propose_skill` tool. The card is appended to the calling
/// conversation, like a routine proposal, and the shared suggestion budget caps daily offers.
pub fn propose_skill_candidate(bot_id: &str, service: &Arc<BotSkillProposalService>) -> BotToolCandidate {
    let declaration = propose_skill_tool_declaration();
    let shape = HostTool::declared(
        &declaration.name,
        "Propose Skill",
        &declaration.description,
        to_aiden(&declaration.parameters),
        "Proposing a skill needs a Bot conversation.",
    );
    let (bot_id, service) = (bot_id.to_owned(), Arc::clone(service));
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Unsafe), move |call| {
        let (bot_id, service, call) = (bot_id.clone(), Arc::clone(&service), call.clone());
        shape.running(move |_id, arguments, _signal| {
            let (bot_id, service, call) = (bot_id.clone(), Arc::clone(&service), call.clone());
            async move {
                let params = arguments_to_serde(&arguments);
                let (body, is_error) = tokio::task::spawn_blocking(move || {
                    let append = |kind: &str, data: Value| append_to_call(&call, kind, data);
                    execute_propose_skill_tool(&service, &bot_id, &params, &append)
                })
                .await
                .map_err(failed)?
                .map_err(failed)?;
                Ok(AgentToolResult {
                    content: vec![Content::text(body.to_string())],
                    details: Some(to_aiden(&body)),
                    is_error: is_error.then_some(true),
                    ..AgentToolResult::default()
                })
            }
        })
    })
}

/// The calling durable call as [`BotWorkspaceChatsCall`].
struct BoundWorkspaceChatsCall {
    call: BotToolCall,
}

#[async_trait::async_trait]
impl BotWorkspaceChatsCall for BoundWorkspaceChatsCall {
    fn call_id(&self) -> &str {
        &self.call.call_id
    }

    fn task_id(&self) -> Option<&str> {
        self.call.task_id.as_deref()
    }

    async fn run_request_ids(&self) -> Result<Vec<Option<String>>, String> {
        self.call.request_ids().map_err(|error| error.message().to_owned())
    }
}

/// `botWorkspaceChatsCandidate`: `workspace_chats`, bound to the calling Bot conversation.
pub fn workspace_chats_candidate(deps: BotWorkspaceChatsDeps) -> BotToolCandidate {
    let declared = Arc::new(BotWorkspaceChatsTool::new(deps.clone(), None));
    BotToolCandidate::bound(declared, Some(BotToolReplay::Unsafe), move |call| {
        Arc::new(BotWorkspaceChatsTool::new(deps.clone(), Some(Arc::new(BoundWorkspaceChatsCall { call }))))
    })
}

/// A boxed send future used by vision revalidation and runtime resolution.
pub type VisionBoxFuture<T> = Pin<Box<dyn std::future::Future<Output = T> + Send>>;

/// One `inspect_image` tool bound to the calling Bot conversation's attached images.
struct BoundVisionTool {
    call: BotToolCall,
    bot_id: String,
    sessions: BotSessionService,
    authority: VisionAnalysisAuthority,
    revalidate: Arc<dyn Fn() -> VisionBoxFuture<Result<(), String>> + Send + Sync>,
    dependencies: VisionDependencies,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for BoundVisionTool {
    fn name(&self) -> &str {
        "inspect_image"
    }

    fn label(&self) -> &str {
        "Inspect Image"
    }

    fn description(&self) -> &str {
        "Inspect one image attached to this conversation. Use the exact image reference shown in the user message and ask a focused question about what you need to know."
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(&self, id: &str, arguments: Object, signal: CancelSignal, updates: ToolUpdates) -> Outcome {
        let conversation = conversation(&self.sessions, &self.bot_id, &self.call).await?;
        let entries = conversation.all_entries().map_err(failed)?;
        let attachments: Vec<BotImageAttachment> = image_attachments_from_entries(&entries);
        let tool = inspect_image_tool(
            attachments,
            self.authority.clone(),
            Arc::clone(&self.revalidate),
            self.dependencies.clone(),
        );
        // Stopping the Bot's run stops this call too.
        let stop = signal.child();
        let listener = self.call.signal.add_listener({
            let stop = stop.clone();
            move || stop.cancel()
        });
        let outcome = tool.execute(id, arguments, stop, updates).await;
        self.call.signal.remove_listener(listener);
        outcome
    }
}

/// `visionCandidate`: companion vision `inspect_image`, when a vision provider is configured and
/// the Bot's own model does not take images. Reads the person's images from the calling
/// conversation at call time.
pub fn vision_candidate(
    bot_id: &str,
    sessions: &BotSessionService,
    authority: &BotRuntimeEffectiveAuthority,
    revalidate: Arc<dyn Fn() -> VisionBoxFuture<Result<(), String>> + Send + Sync>,
    dependencies: VisionDependencies,
) -> Option<BotToolCandidate> {
    let vision = authority.vision_provider.as_ref()?;
    let info = VisionAnalysisAuthority {
        provider_id: vision.source_provider_id.clone(),
        model_id: vision.source_model_id.clone(),
    };
    let declaration = inspect_image_tool(Vec::new(), info.clone(), Arc::clone(&revalidate), dependencies.clone());
    let parameters = declaration.parameters().clone();
    let (bot_id, sessions) = (bot_id.to_owned(), sessions.clone());
    Some(BotToolCandidate::bound(declaration, Some(BotToolReplay::Safe), move |call| {
        Arc::new(BoundVisionTool {
            call,
            bot_id: bot_id.clone(),
            sessions: sessions.clone(),
            authority: info.clone(),
            revalidate: Arc::clone(&revalidate),
            dependencies: dependencies.clone(),
            parameters: parameters.clone(),
        })
    }))
}
