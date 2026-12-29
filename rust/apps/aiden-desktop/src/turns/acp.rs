//! Desktop ACP harness chat route (`main/services/acp/*` + `generation-host.ts`):
//!
//! Routes turns whose model uses an ACP harness API (`antigravity-acp`) through
//! [`aiden_acp::provider::AcpHarnessProvider`] and [`aiden_acp::runtime::AcpHarnessRuntime`],
//! adapts the desktop's timeline projector, approval cards, and `ask_user_question` coordinator
//! to [`aiden_acp::generation_host::AcpGenerationHost`], uses [`AcpScratchDirectories`] for
//! folderless chats, and cancels the live ACP turn cleanly on stop.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use aiden_acp::antigravity::AntigravityService;
use aiden_acp::client_files::capture_root_identity;
use aiden_acp::generation_host::{
    AcpGenerationHostOptions, GenerationApprovalPort, GenerationApprovalPrompt, GenerationApprovalScope,
    GenerationQuestionPort, GenerationTimelinePort, GenerationToolApprovalOutcome, create_acp_generation_host,
};
use aiden_acp::harness::AcpHostPermission;
use aiden_acp::host::AcpTurnHost;
use aiden_acp::provider::AcpHarnessProvider;
use aiden_acp::scratch_directory::AcpScratchDirectories;
use aiden_agent_core::{AgentError, AssistantEventStream, StreamRequest};
use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass, effective_approval_mode, workspace_approval_policy};
use aiden_chats::store::ChatStore;
use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionResponse};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    ApprovalDecision, ApprovalOutcome, ApprovalPrompt, GenerationEvent, GenerationEventBody, GenerationOwner,
};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{JsString, Value};
use aiden_pi_ai::{AssistantMessageEvent, Context, SimpleStreamOptions, TranscriptContext, transcript};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use async_trait::async_trait;
use futures_util::StreamExt as _;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::app::{UiEvent, UiSender};
use crate::subagent_tools::approval_cards::CardAsker;
use crate::turns::Event;
use crate::turns::extensions::DesktopExtensions;

mod background_cards;
pub use background_cards::BackgroundCardChange;

const DEFAULT_CHAT_WORKSPACE_ID: &str = "default-chat";

/// What one yes-or-no card of a helper asks.
pub struct BoolApproval {
    /// The helper.
    pub asker: CardAsker,
    /// The helper's tool call.
    pub tool_call_id: String,
    /// The tool.
    pub tool_name: String,
    /// The card's headline.
    pub summary: String,
    /// What the card decides on (`ApprovalPrompt.details`): the command, the diff, the arguments.
    pub details: Option<Value>,
}

/// Who waits for the answer of an open card.
struct PendingCard {
    answer: oneshot::Sender<ApprovalDecision>,
    stream_id: String,
    /// A background helper asks: the run's end does not end the question.
    background: bool,
    /// The card of a helper that a person can move to the background.
    helper: Option<background_cards::HelperCard>,
}

/// Shared registry of pending ACP permission approval cards so [`crate::app::App::decide`]
/// answers them with the same desktop approval UI as native tool calls.
#[derive(Default)]
pub struct DesktopAcpApprovals {
    pending: Mutex<HashMap<String, PendingCard>>,
    scopes: Mutex<HashMap<(String, String), GenerationApprovalScope>>,
    /// The paired phones' streams: a card of a phone's own run is asked on that phone too.
    phones: OnceLock<Weak<crate::remote_api::DesktopRemoteMirror>>,
    background: background_cards::BackgroundCards,
}

/// An asked card. However the asker stops waiting (an answer, Stop, a deadline that drops it), the
/// card leaves every screen with it.
struct OpenCard<'a> {
    approvals: &'a DesktopAcpApprovals,
    ui: UiSender,
    owner: GenerationOwner,
    stream_id: String,
    approval_id: String,
    outcome: ApprovalOutcome,
}

impl Drop for OpenCard<'_> {
    fn drop(&mut self) {
        self.approvals.remove(&self.approval_id);
        if self.approvals.close_background_card(&self.approval_id, self.outcome) {
            return;
        }
        let approval_id = std::mem::take(&mut self.approval_id);
        let body = GenerationEventBody::ApprovalWithdrawn { approval_id, outcome: self.outcome };
        let event = GenerationEvent { owner: self.owner.clone(), stream_id: self.stream_id.clone(), body };
        self.approvals.publish(&self.ui, event);
    }
}

impl DesktopAcpApprovals {
    /// Connects the paired phones' streams (once, when Remote access is set up).
    pub fn attach_phones(&self, phones: &Arc<crate::remote_api::DesktopRemoteMirror>) {
        drop(self.phones.set(Arc::downgrade(phones)));
    }

    fn phones(&self) -> Option<Arc<crate::remote_api::DesktopRemoteMirror>> {
        self.phones.get().and_then(Weak::upgrade)
    }

    /// Shows or withdraws a card in the window and, for a phone's own run, on that phone.
    fn publish(&self, ui: &UiSender, event: GenerationEvent) {
        if let Some(phones) = self.phones() {
            phones.publish_generation(&event);
        }
        ui.send(UiEvent::Turns(Event::Generation(Box::new(event))));
    }

    /// Resolves a pending ACP approval card. Returns `true` if `approval_id` belonged to an ACP turn.
    pub fn resolve(&self, approval_id: &str, decision: ApprovalDecision) -> bool {
        let card = self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(approval_id);
        card.is_some_and(|card| card.answer.send(decision).is_ok())
    }

    /// Sends a real desktop [`ApprovalPrompt`] card for a subagent or ACP action and resolves via
    /// [`Self::resolve`] (`App::decide`), withdrawing the card on answer or cancellation.
    pub async fn request_bool_approval(
        &self,
        ui: &UiSender,
        ids: &Arc<dyn IdSource>,
        owner: &GenerationOwner,
        card: BoolApproval,
        cancel: CancellationToken,
    ) -> Result<bool, String> {
        let BoolApproval { asker, tool_call_id, tool_name, summary, details } = card;
        let CardAsker { chat_id, stream_id, .. } = asker.clone();
        let approval_id = format!("subagent-approval-{}", ids.uuid());
        let prompt = ApprovalPrompt {
            approval_id: approval_id.clone(),
            tool_call_id,
            tool_name,
            summary: JsString::from(summary),
            details,
            preview: None,
            reading: None,
            scopes: Some(vec![ToolApprovalScope::Once]),
            auto_would_judge: false,
        };
        let (answer, answered) = oneshot::channel::<ApprovalDecision>();
        let background = self.register_helper_card(ui, asker, answer, &prompt);
        if !background && self.run_ended(&stream_id) {
            // main: a card asked for a generation that ended fails at once.
            self.remove(&approval_id);
            return Ok(false);
        }
        let mut open = OpenCard {
            approvals: self,
            ui: ui.clone(),
            owner: owner.clone(),
            stream_id: stream_id.clone(),
            approval_id,
            outcome: ApprovalOutcome::Cancelled,
        };
        if background {
            self.open_background_card(ui, chat_id, prompt);
        } else {
            let body = GenerationEventBody::Approval(prompt);
            self.publish(ui, GenerationEvent { owner: owner.clone(), stream_id, body });
        }

        let decision = tokio::select! {
            decision = answered => decision.ok(),
            () = cancel.cancelled() => None,
        };
        open.outcome = match decision {
            Some(ApprovalDecision::Allow { .. }) => ApprovalOutcome::Allowed,
            Some(ApprovalDecision::Deny) => ApprovalOutcome::Denied,
            Some(ApprovalDecision::Detached) => ApprovalOutcome::Detached,
            None => ApprovalOutcome::Cancelled,
        };
        Ok(open.outcome == ApprovalOutcome::Allowed)
    }

    /// The run ended: every card asked for it is refused, except those of background helpers.
    fn release_stream(&self, stream_id: &str) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, card| card.background || card.stream_id != stream_id);
    }

    fn register(&self, approval_id: String, card: PendingCard) {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).insert(approval_id, card);
    }

    fn remove(&self, approval_id: &str) {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(approval_id);
    }

    fn record_scope(&self, stream_id: String, public_tool_call_id: String, scope: GenerationApprovalScope) {
        self.scopes.lock().unwrap_or_else(PoisonError::into_inner).insert((stream_id, public_tool_call_id), scope);
    }

    fn take_scope(&self, stream_id: &str, public_tool_call_id: &str) -> Option<GenerationApprovalScope> {
        self.scopes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(stream_id.to_owned(), public_tool_call_id.to_owned()))
    }
}

/// Bridges [`crate::turns::generation::PiRuntime`] to the desktop's ACP harness runtime.
#[derive(Clone)]
pub struct DesktopAcpBridge {
    pub antigravity: Arc<AntigravityService>,
    pub provider: Arc<AcpHarnessProvider>,
    pub scratch: Arc<AcpScratchDirectories>,
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub chat_workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    pub ui: UiSender,
    pub approvals: Arc<DesktopAcpApprovals>,
    pub extensions: Arc<DesktopExtensions>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdSource>,
    pub owner: GenerationOwner,
    /// The paired-phone stream mirror (`DesktopGenerationSink`'s other half): a phone-started
    /// ACP turn's timeline reaches its Remote journal like any other turn's (`chat:timeline`).
    pub remote_mirror: Option<Arc<crate::remote_api::DesktopRemoteMirror>>,
}

struct DesktopAcpApprovalPort {
    dropped_calls: Arc<aiden_chat_orchestration::service::DroppedCalls>,
    approvals: Arc<DesktopAcpApprovals>,
    ui: UiSender,
    ids: Arc<dyn IdSource>,
    owner: GenerationOwner,
}

#[async_trait]
impl GenerationApprovalPort for DesktopAcpApprovalPort {
    async fn request_approval(
        &self,
        prompt: GenerationApprovalPrompt,
        cancel: CancellationToken,
    ) -> GenerationToolApprovalOutcome {
        let approval_id = format!("acp-approval-{}", self.ids.uuid());
        let (tx, rx) = oneshot::channel::<ApprovalDecision>();
        let asker = PendingCard { answer: tx, stream_id: prompt.stream_id.clone(), background: false, helper: None };
        self.approvals.register(approval_id.clone(), asker);

        let scopes = prompt.scopes.map(|list| {
            list.into_iter()
                .map(|s| match s {
                    GenerationApprovalScope::Once => ToolApprovalScope::Once,
                    GenerationApprovalScope::Chat => ToolApprovalScope::Chat,
                })
                .collect()
        });

        let card = GenerationEvent {
            owner: self.owner.clone(),
            stream_id: prompt.stream_id.clone(),
            body: GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: approval_id.clone(),
                tool_call_id: prompt.tool_call_id.clone(),
                tool_name: prompt.tool_name,
                summary: JsString::from(prompt.summary),
                details: None,
                preview: None,
                reading: None,
                scopes,
                auto_would_judge: false,
            }),
        };
        self.approvals.publish(&self.ui, card);

        let (outcome, withdrawn_outcome) = tokio::select! {
            res = rx => match res {
                Ok(ApprovalDecision::Allow { scope }) => {
                    let recorded = match scope {
                        ToolApprovalScope::Chat | ToolApprovalScope::Always | ToolApprovalScope::Workspace => {
                            GenerationApprovalScope::Chat
                        }
                        ToolApprovalScope::Once => GenerationApprovalScope::Once,
                    };
                    self.approvals.record_scope(
                        prompt.stream_id.clone(),
                        prompt.tool_call_id.clone(),
                        recorded,
                    );
                    (GenerationToolApprovalOutcome::Allowed, ApprovalOutcome::Allowed)
                }
                Ok(ApprovalDecision::Deny) => (GenerationToolApprovalOutcome::Denied, ApprovalOutcome::Denied),
                Ok(ApprovalDecision::Detached) => (GenerationToolApprovalOutcome::Detached, ApprovalOutcome::Detached),
                Err(_) => (GenerationToolApprovalOutcome::Cancelled, ApprovalOutcome::Cancelled),
            },
            () = cancel.cancelled() => {
                self.approvals.remove(&approval_id);
                (GenerationToolApprovalOutcome::Cancelled, ApprovalOutcome::Cancelled)
            }
        };

        let withdrawn = GenerationEventBody::ApprovalWithdrawn { approval_id, outcome: withdrawn_outcome };
        let event = GenerationEvent { owner: self.owner.clone(), stream_id: prompt.stream_id, body: withdrawn };
        self.approvals.publish(&self.ui, event);

        outcome
    }

    fn tool_call_dropped(&self, tool_call_id: &str) {
        self.dropped_calls.drop_call(tool_call_id);
    }

    fn take_approval_scope(&self, stream_id: &str, public_tool_call_id: &str) -> Option<GenerationApprovalScope> {
        self.approvals.take_scope(stream_id, public_tool_call_id)
    }
}

struct DesktopAcpQuestionPort {
    extensions: Arc<DesktopExtensions>,
    chat_id: String,
    stream_id: String,
}

#[async_trait]
impl GenerationQuestionPort for DesktopAcpQuestionPort {
    async fn request_question(
        &self,
        tool_call_id: &str,
        questions: Vec<AskUserQuestion>,
        cancel: CancellationToken,
    ) -> AskUserQuestionResponse {
        self.extensions.ask_question_direct(&self.chat_id, &self.stream_id, tool_call_id, questions, cancel).await
    }
}

fn workspace_record<'a>(local_doc: Option<&'a Value>, workspace_id: &str) -> Option<&'a Value> {
    local_doc
        .and_then(|doc| doc.get("workspaces"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|ws| ws.get("id").and_then(Value::as_str) == Some(workspace_id))
}

fn effective_acp_permission(stores: &PortableConfigStores, workspace_id: &str, has_folder: bool) -> AcpHostPermission {
    if !has_folder {
        return AcpHostPermission::None;
    }
    let settings_doc = stores.settings.load().ok();
    let local_doc = stores.local.load().ok();
    let ws = workspace_record(local_doc.as_ref(), workspace_id);
    let settings_inner = settings_doc.as_ref().and_then(|d| d.get("settings"));
    let global_mode = effective_approval_mode(settings_inner, true);
    let policy = workspace_approval_policy(ws, global_mode);
    if policy.chat_only {
        return AcpHostPermission::None;
    }
    let full = policy.mode == ApprovalMode::Never
        && policy.mac_grants.contains(&MacGrantClass::Shell)
        && policy.mac_grants.contains(&MacGrantClass::Files);
    if full { AcpHostPermission::Full } else { AcpHostPermission::Ask }
}

impl DesktopAcpBridge {
    /// Streams one chat turn through the ACP harness runtime (`AcpHarnessProvider::stream`),
    /// projecting tool activity into the desktop timeline and routing permission requests to
    /// real approval cards via `classify_antigravity_permission`.
    pub fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let chat_id = request.session_id.clone().unwrap_or_else(|| format!("acp-chat-{}", self.ids.uuid()));
        let stream_id =
            self.extensions.active_stream_id(&chat_id).unwrap_or_else(|| format!("acp-stream-{}", self.ids.uuid()));

        let bound_ws = self.chat_workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(&chat_id).cloned();
        let meta_ws_id = self
            .chats
            .get_meta(&chat_id)
            .ok()
            .flatten()
            .and_then(|meta| meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned));
        let workspace_id = bound_ws
            .as_ref()
            .map(|(id, _)| id.clone())
            .or(meta_ws_id)
            .unwrap_or_else(|| DEFAULT_CHAT_WORKSPACE_ID.to_owned());

        let local_doc = self.stores.local.load().ok();
        let ws = workspace_record(local_doc.as_ref(), &workspace_id);
        let folder = bound_ws.map(|(_, folder)| folder).or_else(|| {
            ws.and_then(|w| w.get("folderPath").and_then(Value::as_str)).filter(|s| !s.is_empty()).map(PathBuf::from)
        });
        let folder_path = folder.as_ref().map(|p| p.to_string_lossy().into_owned());
        let folder_identity = folder.as_ref().and_then(|p| capture_root_identity(p).ok());
        let scratch_dir = self.scratch.directory_for(&chat_id).to_string_lossy().into_owned();
        let has_folder = folder_identity.is_some();

        let ui_timeline = self.ui.clone();
        let owner_timeline = self.owner.clone();
        let stream_id_timeline = stream_id.clone();
        let clock_timeline = Arc::clone(&self.clock);
        let mirror_timeline = self.remote_mirror.clone();
        let projector = GenerationTimelineProjector::new(
            stream_id.clone(),
            Box::new(move |timeline: &Value| {
                let event = GenerationEvent {
                    owner: owner_timeline.clone(),
                    stream_id: stream_id_timeline.clone(),
                    body: GenerationEventBody::Timeline { timeline: timeline.clone() },
                };
                if let Some(mirror) = &mirror_timeline {
                    mirror.publish_generation(&event);
                }
                ui_timeline.send(UiEvent::Turns(Event::Generation(Box::new(event))));
            }),
            Box::new(move || clock_timeline.now_ms() as f64),
        );
        let timeline: Arc<dyn GenerationTimelinePort> = Arc::new(Mutex::new(projector));

        let approvals: Arc<dyn GenerationApprovalPort> = Arc::new(DesktopAcpApprovalPort {
            dropped_calls: Arc::clone(&self.extensions.dropped_calls),
            approvals: Arc::clone(&self.approvals),
            ui: self.ui.clone(),
            ids: Arc::clone(&self.ids),
            owner: self.owner.clone(),
        });
        let questions: Arc<dyn GenerationQuestionPort> = Arc::new(DesktopAcpQuestionPort {
            extensions: Arc::clone(&self.extensions),
            chat_id: chat_id.clone(),
            stream_id: stream_id.clone(),
        });

        let stores_perm = Arc::clone(&self.stores);
        let ws_id_perm = workspace_id.clone();
        let cancel_for_stopped = request.signal.clone();
        let host = create_acp_generation_host(AcpGenerationHostOptions {
            chat_id: chat_id.clone(),
            stream_id,
            label: aiden_acp::antigravity::ANTIGRAVITY_LABEL.to_owned(),
            folder_path,
            folder_identity,
            scratch_dir,
            permission: Arc::new(move || effective_acp_permission(&stores_perm, &ws_id_perm, has_folder)),
            timeline,
            stopped_by_user: Some(Arc::new(move || cancel_for_stopped.is_cancelled())),
            approvals,
            questions: Some(questions),
            on_file_write: None,
            clock: Some(Arc::clone(&self.clock)),
        });

        let registration = self.antigravity.hosts.register(host as Arc<dyn AcpTurnHost>);
        let context = Context { system_prompt: None, messages: request.messages, tools: None };
        let transcript_ctx = TranscriptContext { messages: transcript::normalize_context(&context) };
        let options = SimpleStreamOptions {
            reasoning: request.reasoning,
            session_id: Some(chat_id),
            ..SimpleStreamOptions::default()
        };

        let mut events = self.provider.stream(&request.model, &transcript_ctx, &options);
        let abort_handle = events.abort_handle();
        let signal = request.signal.clone();
        let watch_abort = abort_handle.clone();
        tokio::spawn(async move {
            signal.cancelled().await;
            watch_abort.abort();
        });

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
        std::thread::spawn(move || {
            let _registration = registration;
            while let Some(event) = events.next_event() {
                if tx.send(event).is_err() {
                    abort_handle.abort();
                    break;
                }
            }
        });

        let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) });
        Ok(stream.boxed())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aiden_acp::antigravity::classify_antigravity_permission;
    use aiden_acp::generation_host::{
        GenerationApprovalPort, GenerationApprovalPrompt, GenerationApprovalScope, GenerationToolApprovalOutcome,
    };
    use aiden_acp::harness::{AcpHostPermission, AcpPermissionClassification};
    use aiden_acp::protocol::{
        PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate, ToolKind,
    };
    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{IdSource, RandomIds};
    use aiden_generation_core::contracts::{
        ApprovalDecision, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
    };
    use aiden_json::{Object, Value};
    use aiden_shared::tool_approval_scope::ToolApprovalScope;
    use tokio_util::sync::CancellationToken;

    use super::{BoolApproval, DesktopAcpApprovalPort, DesktopAcpApprovals, effective_acp_permission};
    use crate::app::{UiEvent, UiSender, WakeSlot};
    use crate::turns::Event;

    #[tokio::test]
    async fn desktop_acp_approvals_routes_permission_and_bool_cards_to_ui_and_resolves() {
        let (ui, rx) = UiSender::channel(WakeSlot::default());
        let ids: Arc<dyn IdSource> = Arc::new(RandomIds);
        let approvals = Arc::new(DesktopAcpApprovals::default());
        let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "desktop".to_owned() };

        // 1. Classify an Antigravity shell permission request and route through DesktopAcpApprovalPort.
        let mut raw_input = Object::new();
        raw_input.insert("command", Value::from("npm test"));
        let classified = classify_antigravity_permission(&RequestPermissionRequest {
            session_id: "sess-1".to_owned(),
            tool_call: ToolCallUpdate {
                tool_call_id: "tc-1".to_owned(),
                title: Some("Run command".to_owned()),
                kind: Some(ToolKind::Execute),
                status: None,
                content: None,
                locations: None,
                raw_input: Some(Value::Object(raw_input)),
                raw_output: None,
                detail: None,
                meta: None,
            },
            options: vec![
                PermissionOption {
                    option_id: "allow-once".to_owned(),
                    name: "Allow once".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                    meta: None,
                },
                PermissionOption {
                    option_id: "reject-once".to_owned(),
                    name: "Reject".to_owned(),
                    kind: PermissionOptionKind::RejectOnce,
                    meta: None,
                },
            ],
        });
        assert!(matches!(classified, AcpPermissionClassification::Approval { warning: None }));

        let port = DesktopAcpApprovalPort {
            dropped_calls: Arc::default(),
            approvals: Arc::clone(&approvals),
            ui: ui.clone(),
            ids: Arc::clone(&ids),
            owner: owner.clone(),
        };
        let approvals_bg = Arc::clone(&approvals);
        let cancel = CancellationToken::new();
        let req_fut = port.request_approval(
            GenerationApprovalPrompt {
                stream_id: "stream-acp-1".to_owned(),
                tool_call_id: "tc-1".to_owned(),
                tool_name: "run_command".to_owned(),
                summary: "Run command: npm test".to_owned(),
                scopes: Some(vec![GenerationApprovalScope::Once]),
            },
            cancel,
        );
        let resolver = tokio::task::spawn_blocking(move || {
            let ev = rx.recv().expect("approval event");
            let UiEvent::Turns(Event::Generation(ge)) = ev else {
                panic!("expected generation event");
            };
            let GenerationEventBody::Approval(prompt) = ge.body else {
                panic!("expected approval card");
            };
            assert_eq!(prompt.tool_name, "run_command");
            assert!(
                approvals_bg.resolve(&prompt.approval_id, ApprovalDecision::Allow { scope: ToolApprovalScope::Once })
            );
            rx
        });
        let outcome = req_fut.await;
        let rx = resolver.await.unwrap();
        assert_eq!(outcome, GenerationToolApprovalOutcome::Allowed);
        assert_eq!(port.take_approval_scope("stream-acp-1", "tc-1"), Some(GenerationApprovalScope::Once));

        // Drain the ApprovalWithdrawn event from the first approval.
        let withdrawn = rx.recv().expect("withdrawn event");
        assert!(matches!(
            withdrawn,
            UiEvent::Turns(Event::Generation(ge)) if matches!(ge.body, GenerationEventBody::ApprovalWithdrawn { .. })
        ));

        // 2. Boolean approval for subagent brokers (deny path).
        let approvals_bg2 = Arc::clone(&approvals);
        let bool_fut = approvals.request_bool_approval(
            &ui,
            &ids,
            &owner,
            BoolApproval {
                asker: crate::subagent_tools::approval_cards::CardAsker::turn("chat-sub-1", "stream-sub-1"),
                tool_call_id: "tc-2".to_owned(),
                tool_name: "write_file".to_owned(),
                summary: "Write src/lib.rs".to_owned(),
                details: Some(aiden_json::json!({ "kind": "subagent-workspace-write" })),
            },
            CancellationToken::new(),
        );
        let resolver2 = tokio::task::spawn_blocking(move || {
            let ev = rx.recv().expect("bool approval event");
            let UiEvent::Turns(Event::Generation(ge)) = ev else {
                panic!("expected generation event");
            };
            let GenerationEventBody::Approval(prompt) = ge.body else {
                panic!("expected approval card");
            };
            assert_eq!(prompt.tool_name, "write_file");
            assert!(prompt.details.is_some(), "the card must carry what it decides on");
            assert!(approvals_bg2.resolve(&prompt.approval_id, ApprovalDecision::Deny));
        });
        let allowed = bool_fut.await.unwrap();
        resolver2.await.unwrap();
        assert!(!allowed);
    }

    #[test]
    fn effective_acp_permission_maps_folder_and_workspace_policy() {
        let dir = tempfile::tempdir().unwrap();
        let roots = ConfigRoots {
            portable: dir.path().join("config"),
            user_data: dir.path().join("user_data"),
            home: dir.path().join("home"),
        };
        let stores = PortableConfigStores::new(roots, StoreHooks::default());
        assert_eq!(effective_acp_permission(&stores, "ws-1", false), AcpHostPermission::None);
        assert_eq!(effective_acp_permission(&stores, "ws-1", true), AcpHostPermission::Ask);
    }
}
