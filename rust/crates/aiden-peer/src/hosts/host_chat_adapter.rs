//! 1:1 Rust port of `renderer/lib/hosts/host-chat-adapter.ts` and `renderer/shared/chat-intent.ts`.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_slash::catalog::SkillInvocationV1;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hosts::remote_chat_mapper::RemoteMessagesWindow;
use crate::types::{
    PeerBlockedReason, PeerOperationError, PeerOperationErrorDetails, PeerRunEvent, PeerRunStreamState,
    PeerRunSubscription,
};

/// `HostChatCapability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HostChatCapability {
    #[serde(rename = "messagesWindow")]
    MessagesWindow,
    #[serde(rename = "observe")]
    Observe,
    #[serde(rename = "markRead")]
    MarkRead,
    #[serde(rename = "send")]
    Send,
    #[serde(rename = "cancel")]
    Cancel,
    #[serde(rename = "respondApproval")]
    RespondApproval,
    #[serde(rename = "answerQuestion")]
    AnswerQuestion,
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "rename")]
    Rename,
    #[serde(rename = "remove")]
    Remove,
    #[serde(rename = "attach")]
    Attach,
    #[serde(rename = "skills")]
    Skills,
    #[serde(rename = "fork")]
    Fork,
    #[serde(rename = "forkSummary")]
    ForkSummary,
    #[serde(rename = "contextPressure")]
    ContextPressure,
    #[serde(rename = "triage")]
    Triage,
    #[serde(rename = "inboxSignals")]
    InboxSignals,
    #[serde(rename = "createChat")]
    CreateChat,
    #[serde(rename = "browseFolders")]
    BrowseFolders,
    #[serde(rename = "createWorkspace")]
    CreateWorkspace,
    #[serde(rename = "botChats")]
    BotChats,
    #[serde(rename = "localPanels")]
    LocalPanels,
}

impl HostChatCapability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MessagesWindow => "messagesWindow",
            Self::Observe => "observe",
            Self::MarkRead => "markRead",
            Self::Send => "send",
            Self::Cancel => "cancel",
            Self::RespondApproval => "respondApproval",
            Self::AnswerQuestion => "answerQuestion",
            Self::Steer => "steer",
            Self::Rename => "rename",
            Self::Remove => "remove",
            Self::Attach => "attach",
            Self::Skills => "skills",
            Self::Fork => "fork",
            Self::ForkSummary => "forkSummary",
            Self::ContextPressure => "contextPressure",
            Self::Triage => "triage",
            Self::InboxSignals => "inboxSignals",
            Self::CreateChat => "createChat",
            Self::BrowseFolders => "browseFolders",
            Self::CreateWorkspace => "createWorkspace",
            Self::BotChats => "botChats",
            Self::LocalPanels => "localPanels",
        }
    }
}

impl AsRef<str> for HostChatCapability {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// `HostAvailability` / `SidebarHostAvailability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostAvailability {
    Online,
    Connecting,
    Offline,
    Blocked,
}

/// `HostChatStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatStatus {
    pub availability: HostAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<PeerBlockedReason>,
    pub generation: i64,
}

/// `HostChatError`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
}

impl From<PeerOperationError> for HostChatError {
    fn from(err: PeerOperationError) -> Self {
        Self {
            code: err.code,
            message: err.message,
            status: err.status,
            remote_code: err.remote_code,
            retryable: err.retryable,
        }
    }
}

/// `FENCED_ERROR`.
pub fn fenced_error() -> HostChatError {
    HostChatError {
        code: "fenced".to_owned(),
        message: "The connection to that computer changed before this response arrived.".to_owned(),
        status: None,
        remote_code: None,
        retryable: None,
    }
}

/// `HostChatResult<T>`.
pub type HostChatResult<T> = Result<T, HostChatError>;

/// `HostChatWindowRequest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostChatWindowRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// `HostChatObserver`.
pub trait HostChatObserver: Send + Sync {
    fn on_subscription(&self, subscription: PeerRunSubscription);
    fn on_event(&self, event: PeerRunEvent);
    fn on_state(&self, state: PeerRunStreamState);
    fn on_error(&self, _error: HostChatError) {}
}

/// `HostTurnModel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostTurnModel {
    pub provider_id: String,
    pub model_id: String,
}

/// `HostChatSendInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostChatSendInput {
    pub saved_intent: Option<bool>,
    pub text: String,
    pub idempotency_key: String,
    pub attachment_ids: Option<Vec<String>>,
    pub skill: Option<SkillInvocationV1>,
    pub model: Option<HostTurnModel>,
    pub thinking_level: Option<String>,
}

/// `RemoteContextPressure`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteContextPressure {
    pub context_tokens: f64,
    pub context_window: f64,
    pub input_budget_tokens: f64,
    pub reserved_tokens: f64,
    pub percent_of_window: f64,
    pub percent_of_usable_input: f64,
    pub should_compact: bool,
    pub message_tokens: f64,
    pub static_tokens: f64,
    pub source: String,
    pub computed_at: f64,
}

/// `HostChatAttachmentUpload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HostChatAttachmentUpload {
    #[serde(rename_all = "camelCase")]
    Image { name: String, mime_type: String, data: String },
    #[serde(rename_all = "camelCase")]
    Text { name: String, mime_type: String, text: String },
}

impl HostChatAttachmentUpload {
    pub fn name(&self) -> &str {
        match self {
            Self::Image { name, .. } | Self::Text { name, .. } => name,
        }
    }
}

/// `HostStagedAttachment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostStagedAttachment {
    pub id: String,
    pub name: String,
    pub size: u64,
}

/// `HostChatTurnReceipt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatTurnReceipt {
    pub turn_id: String,
    pub stream_id: String,
}

/// `HostChatCancelInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatCancelInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_intent: Option<bool>,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// `HostChatApprovalInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChatApprovalInput {
    pub saved_intent: Option<bool>,
    pub run_id: Option<String>,
    pub approval_id: String,
    pub decision: String,
    pub scope: Option<ToolApprovalScope>,
    pub form_fill_excluded_orders: Option<Vec<usize>>,
    pub source: Option<String>,
    pub idempotency_key: Option<String>,
}

/// `HostChatApprovalResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "resolution", rename_all = "lowercase")]
pub enum HostChatApprovalResult {
    Applied,
    Elsewhere {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<String>,
    },
}

/// `HostChatQuestionInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChatQuestionInput {
    pub source: Option<String>,
    pub saved_intent: Option<bool>,
    pub run_id: Option<String>,
    pub prompt_id: String,
    pub response: AskUserQuestionResponse,
    pub idempotency_key: Option<String>,
}

/// `HostChatQuestionResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostChatQuestionResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// `ChatRunInputMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatRunInputMode {
    Steer,
    FollowUp,
}

impl ChatRunInputMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::FollowUp => "follow-up",
        }
    }
}

/// `ChatRunInputAdmissionResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRunInputAdmissionResult {
    pub admitted: bool,
    #[serde(default)]
    pub committed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

/// `HostChatInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_intent: Option<bool>,
    pub run_id: String,
    pub mode: ChatRunInputMode,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_source: Option<String>,
}

/// `HostChatRenameInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostChatRenameInput {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// `HostChatForkSummaryInput`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostChatForkSummaryInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// `HostChatForkInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatForkInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_intent: Option<bool>,
    pub message_id: String,
    pub position: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<HostChatForkSummaryInput>,
    pub revision: String,
    pub idempotency_key: String,
}

/// `HostForkedChatPrefill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostForkedChatPrefill {
    pub text: String,
    pub attachment_ids: Vec<String>,
}

/// `HostForkedChat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostForkedChat {
    pub id: String,
    pub title: String,
    pub forked_from: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill: Option<HostForkedChatPrefill>,
}

/// `HostChatLineage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostChatLineage {
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<Value>,
}

/// `PeerAttachmentContent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerAttachmentContent {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// `HostChatControlError`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostChatControlError {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    pub remote_code: Option<String>,
    pub retryable: Option<bool>,
    pub details: Option<PeerOperationErrorDetails>,
    pub reconciled: Option<Value>,
}

impl HostChatControlError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            remote_code: None,
            retryable: None,
            details: None,
            reconciled: None,
        }
    }

    pub fn from_error(err: HostChatError) -> Self {
        Self {
            code: err.code,
            message: err.message,
            status: err.status,
            remote_code: err.remote_code,
            retryable: err.retryable,
            details: None,
            reconciled: None,
        }
    }

    pub fn from_peer_error(err: PeerOperationError) -> Self {
        Self {
            code: err.code,
            message: err.message,
            status: err.status,
            remote_code: err.remote_code,
            retryable: err.retryable,
            details: err.details,
            reconciled: None,
        }
    }
}

impl fmt::Display for HostChatControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostChatControlError {}

pub fn is_outcome_unknown(error: &HostChatControlError) -> bool {
    error.code == "outcome_unknown"
}

pub fn is_revision_conflict(error: &HostChatControlError) -> bool {
    error.remote_code.as_deref() == Some("revision_conflict")
        || (error.remote_code.is_none() && error.status == Some(409))
}

pub fn host_result_value<T>(result: HostChatResult<T>) -> Result<T, HostChatControlError> {
    result.map_err(HostChatControlError::from_error)
}

/// Unsubscribe handle returned by observer / status subscriptions.
pub type Unsubscribe = Box<dyn FnOnce() + Send + Sync>;

/// `HostChatAdapter` trait.
#[async_trait]
pub trait HostChatAdapter: Send + Sync {
    fn host_id(&self) -> &str;
    fn capabilities(&self) -> BTreeSet<HostChatCapability>;
    async fn ready(&self);
    fn status(&self) -> HostChatStatus;
    fn on_status(&self, listener: Arc<dyn Fn(HostChatStatus) + Send + Sync>) -> Unsubscribe;
    fn on_chat_changed(&self, listener: Arc<dyn Fn(String) + Send + Sync>) -> Unsubscribe;
    async fn get_messages_window(
        &self,
        chat_id: &str,
        request: HostChatWindowRequest,
    ) -> HostChatResult<RemoteMessagesWindow>;
    async fn attachment_content(
        &self,
        _chat_id: &str,
        _attachment_id: &str,
    ) -> Option<HostChatResult<PeerAttachmentContent>> {
        None
    }
    fn observe(&self, chat_id: &str, observer: Arc<dyn HostChatObserver>) -> Unsubscribe;
    async fn mark_read(&self, chat_id: &str, through_message_id: Option<&str>) -> HostChatResult<()>;
    async fn send(&self, chat_id: &str, input: HostChatSendInput) -> Result<HostChatTurnReceipt, HostChatControlError>;
    async fn cancel(&self, chat_id: &str, input: HostChatCancelInput) -> Result<bool, HostChatControlError>;
    async fn respond_approval(
        &self,
        chat_id: &str,
        input: HostChatApprovalInput,
    ) -> Result<HostChatApprovalResult, HostChatControlError>;
    async fn answer_question(
        &self,
        chat_id: &str,
        input: HostChatQuestionInput,
    ) -> Result<HostChatQuestionResult, HostChatControlError>;
    async fn submit_input(
        &self,
        chat_id: &str,
        input: HostChatInput,
    ) -> Result<ChatRunInputAdmissionResult, HostChatControlError>;
    async fn rename(&self, chat_id: &str, input: HostChatRenameInput) -> Result<(), HostChatControlError>;
    async fn remove(&self, chat_id: &str, revision: Option<&str>) -> Result<(), HostChatControlError>;
    async fn upload_attachment(
        &self,
        _chat_id: &str,
        _upload: HostChatAttachmentUpload,
    ) -> Option<Result<HostStagedAttachment, HostChatControlError>> {
        None
    }
    async fn remove_attachment(&self, _chat_id: &str, _attachment_id: &str) -> Result<(), HostChatControlError> {
        Ok(())
    }
    fn supports_upload_attachment(&self) -> bool {
        false
    }
    async fn fork(
        &self,
        _chat_id: &str,
        _input: HostChatForkInput,
    ) -> Option<Result<HostForkedChat, HostChatControlError>> {
        None
    }
    async fn fork_summary(
        &self,
        _chat_id: &str,
        _action: &str,
    ) -> Option<Result<HostChatLineage, HostChatControlError>> {
        None
    }
    async fn cancel_fork_summary(&self, _chat_id: &str) -> Option<Result<bool, HostChatControlError>> {
        None
    }
    async fn fork_lineage(&self, _chat_id: &str) -> Option<HostChatResult<HostChatLineage>> {
        None
    }
    async fn context_pressure(
        &self,
        _chat_id: &str,
        _model: Option<HostTurnModel>,
    ) -> Option<HostChatResult<Option<RemoteContextPressure>>> {
        None
    }
    fn dispose(&self) {}
}

/// `SavedChatRequest`: locally persisted request for safe cross-restart replay.
#[derive(Debug, Clone, PartialEq)]
pub enum SavedChatRequest {
    Send(HostChatSendInput),
    Cancel { run_id: String, idempotency_key: String },
    RespondApproval(HostChatApprovalInput),
    AnswerQuestion(HostChatQuestionInput),
    SubmitInput(HostChatInput),
    Fork { input: HostChatForkInput, signature: String },
}

/// `SkillInvocationV1` as a host takes it. A host refuses one without its version.
pub(crate) fn skill_invocation_json(skill: &SkillInvocationV1) -> Value {
    serde_json::json!({
        "version": 1,
        "invocationId": skill.invocation_id,
        "displayName": skill.display_name,
        "source": skill.source,
    })
}

impl SavedChatRequest {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Send(_) => "send",
            Self::Cancel { .. } => "cancel",
            Self::RespondApproval(_) => "respondApproval",
            Self::AnswerQuestion(_) => "answerQuestion",
            Self::SubmitInput(_) => "submitInput",
            Self::Fork { .. } => "fork",
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Send(i) => Some(&i.text),
            Self::SubmitInput(i) => Some(&i.text),
            _ => None,
        }
    }

    pub fn attachment_ids(&self) -> Option<&[String]> {
        match self {
            Self::Send(i) => i.attachment_ids.as_deref(),
            _ => None,
        }
    }

    /// Serializes to the wire JSON shape stored by `PeerIntentStore`.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Send(input) => {
                let mut obj = serde_json::Map::new();
                obj.insert("text".into(), Value::String(input.text.clone()));
                obj.insert("idempotencyKey".into(), Value::String(input.idempotency_key.clone()));
                if let Some(ids) = &input.attachment_ids {
                    obj.insert("attachmentIds".into(), serde_json::json!(ids));
                }
                if let Some(skill) = &input.skill {
                    obj.insert("skill".into(), skill_invocation_json(skill));
                }
                if let Some(model) = &input.model {
                    obj.insert("model".into(), serde_json::json!(model));
                }
                if let Some(level) = &input.thinking_level {
                    obj.insert("thinkingLevel".into(), Value::String(level.clone()));
                }
                serde_json::json!({ "kind": "send", "input": Value::Object(obj) })
            }
            Self::Cancel { run_id, idempotency_key } => serde_json::json!({
                "kind": "cancel",
                "input": { "runId": run_id, "idempotencyKey": idempotency_key }
            }),
            Self::RespondApproval(input) => {
                let mut obj = serde_json::Map::new();
                if let Some(run_id) = &input.run_id {
                    obj.insert("runId".into(), Value::String(run_id.clone()));
                }
                obj.insert("approvalId".into(), Value::String(input.approval_id.clone()));
                obj.insert("decision".into(), Value::String(input.decision.clone()));
                if let Some(scope) = input.scope {
                    obj.insert("scope".into(), Value::String(scope.as_str().to_owned()));
                }
                if let Some(key) = &input.idempotency_key {
                    obj.insert("idempotencyKey".into(), Value::String(key.clone()));
                }
                serde_json::json!({ "kind": "respondApproval", "input": Value::Object(obj) })
            }
            Self::AnswerQuestion(input) => {
                let answers: Vec<Value> = input
                    .response
                    .answers
                    .iter()
                    .map(|a| match a {
                        aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Option {
                            question_index,
                            answer,
                        } => serde_json::json!({
                            "questionIndex": question_index,
                            "kind": "option",
                            "answer": answer
                        }),
                        aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Custom {
                            question_index,
                            answer,
                        } => serde_json::json!({
                            "questionIndex": question_index,
                            "kind": "custom",
                            "answer": answer
                        }),
                        aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Multi {
                            question_index,
                            selected,
                        } => serde_json::json!({
                            "questionIndex": question_index,
                            "kind": "multi",
                            "selected": selected
                        }),
                    })
                    .collect();
                let mut obj = serde_json::Map::new();
                if let Some(run_id) = &input.run_id {
                    obj.insert("runId".into(), Value::String(run_id.clone()));
                }
                obj.insert("promptId".into(), Value::String(input.prompt_id.clone()));
                obj.insert(
                    "response".into(),
                    serde_json::json!({
                        "promptId": input.response.prompt_id,
                        "cancelled": input.response.cancelled,
                        "answers": answers,
                        "timedOut": input.response.timed_out,
                    }),
                );
                if let Some(key) = &input.idempotency_key {
                    obj.insert("idempotencyKey".into(), Value::String(key.clone()));
                }
                serde_json::json!({ "kind": "answerQuestion", "input": Value::Object(obj) })
            }
            Self::SubmitInput(input) => serde_json::json!({ "kind": "submitInput", "input": input }),
            Self::Fork { input, signature } => serde_json::json!({
                "kind": "fork",
                "signature": signature,
                "input": input
            }),
        }
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let kind = obj.get("kind")?.as_str()?;
        let input = obj.get("input")?;
        match kind {
            "send" => {
                let i = input.as_object()?;
                let text = i.get("text")?.as_str()?.to_owned();
                let idempotency_key = i.get("idempotencyKey")?.as_str()?.to_owned();
                let attachment_ids = i
                    .get("attachmentIds")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
                let skill = i.get("skill").and_then(Value::as_object).and_then(|s| {
                    let source = match s.get("source")?.as_str()? {
                        "configured" => "configured",
                        "workspace" => "workspace",
                        _ => "global",
                    };
                    Some(SkillInvocationV1 {
                        invocation_id: s.get("invocationId")?.as_str()?.to_owned(),
                        display_name: s.get("displayName")?.as_str()?.to_owned(),
                        source,
                    })
                });
                let model = i.get("model").and_then(|v| serde_json::from_value(v.clone()).ok());
                let thinking_level = i.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned);
                Some(Self::Send(HostChatSendInput {
                    saved_intent: None,
                    text,
                    idempotency_key,
                    attachment_ids,
                    skill,
                    model,
                    thinking_level,
                }))
            }
            "cancel" => {
                let i = input.as_object()?;
                Some(Self::Cancel {
                    run_id: i.get("runId")?.as_str()?.to_owned(),
                    idempotency_key: i.get("idempotencyKey")?.as_str()?.to_owned(),
                })
            }
            "respondApproval" => {
                let i = input.as_object()?;
                let scope = i.get("scope").and_then(Value::as_str).and_then(|s| {
                    aiden_shared::tool_approval_scope::parse_tool_approval_scope(&aiden_json::Value::from(s))
                });
                Some(Self::RespondApproval(HostChatApprovalInput {
                    saved_intent: None,
                    run_id: i.get("runId").and_then(Value::as_str).map(str::to_owned),
                    approval_id: i.get("approvalId")?.as_str()?.to_owned(),
                    decision: i.get("decision")?.as_str()?.to_owned(),
                    scope,
                    form_fill_excluded_orders: None,
                    source: None,
                    idempotency_key: i.get("idempotencyKey").and_then(Value::as_str).map(str::to_owned),
                }))
            }
            "answerQuestion" => {
                let i = input.as_object()?;
                let prompt_id = i.get("promptId")?.as_str()?.to_owned();
                let run_id = i.get("runId").and_then(Value::as_str).map(str::to_owned);
                let idempotency_key = i.get("idempotencyKey").and_then(Value::as_str).map(str::to_owned);
                let resp = i.get("response")?.as_object()?;
                let cancelled = resp.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
                let timed_out = resp.get("timedOut").and_then(Value::as_bool).unwrap_or(false);
                let resp_prompt_id = resp.get("promptId").and_then(Value::as_str).unwrap_or(&prompt_id).to_owned();
                let mut answers = Vec::new();
                if let Some(arr) = resp.get("answers").and_then(Value::as_array) {
                    for item in arr {
                        let a = item.as_object()?;
                        let qi = a.get("questionIndex")?.as_u64()? as usize;
                        match a.get("kind").and_then(Value::as_str) {
                            Some("option") => {
                                answers.push(aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Option {
                                    question_index: qi,
                                    answer: a.get("answer")?.as_str()?.to_owned(),
                                });
                            }
                            Some("custom") => {
                                answers.push(aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Custom {
                                    question_index: qi,
                                    answer: a.get("answer")?.as_str()?.to_owned(),
                                });
                            }
                            Some("multi") => {
                                let selected: Vec<String> = a
                                    .get("selected")?
                                    .as_array()?
                                    .iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect();
                                answers.push(aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Multi {
                                    question_index: qi,
                                    selected,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                Some(Self::AnswerQuestion(HostChatQuestionInput {
                    source: None,
                    saved_intent: None,
                    run_id,
                    prompt_id,
                    response: AskUserQuestionResponse { prompt_id: resp_prompt_id, cancelled, answers, timed_out },
                    idempotency_key,
                }))
            }
            "submitInput" => Some(Self::SubmitInput(serde_json::from_value(input.clone()).ok()?)),
            "fork" => {
                let signature = obj.get("signature")?.as_str()?.to_owned();
                let fork_input: HostChatForkInput = serde_json::from_value(input.clone()).ok()?;
                Some(Self::Fork { input: fork_input, signature })
            }
            _ => None,
        }
    }
}

/// `SavedChatIntent`.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedChatIntent {
    pub host_id: String,
    pub chat_id: String,
    pub idempotency_key: String,
    pub created_at: i64,
    pub request: SavedChatRequest,
}

impl SavedChatIntent {
    /// Wire JSON matching `main/services/peer-intent-store.ts`.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "hostId": self.host_id,
            "chatId": self.chat_id,
            "idempotencyKey": self.idempotency_key,
            "createdAt": self.created_at,
            "request": self.request.to_json(),
        })
    }

    /// Parses wire JSON produced by [`Self::to_json`].
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            host_id: obj.get("hostId")?.as_str()?.to_owned(),
            chat_id: obj.get("chatId")?.as_str()?.to_owned(),
            idempotency_key: obj.get("idempotencyKey")?.as_str()?.to_owned(),
            created_at: obj.get("createdAt")?.as_i64()?,
            request: SavedChatRequest::from_json(obj.get("request")?)?,
        })
    }
}

/// Output of `replay_chat_request`.
#[derive(Debug, Clone, PartialEq)]
pub enum ReplayOutcome {
    Send(HostChatTurnReceipt),
    Cancel(bool),
    RespondApproval(HostChatApprovalResult),
    AnswerQuestion(HostChatQuestionResult),
    SubmitInput(ChatRunInputAdmissionResult),
    Fork(HostForkedChat),
}

/// `replayChatRequest`.
pub async fn replay_chat_request(
    adapter: &dyn HostChatAdapter,
    chat_id: &str,
    request: &SavedChatRequest,
    saved_intent: bool,
) -> Result<ReplayOutcome, HostChatControlError> {
    match request {
        SavedChatRequest::Send(input) => {
            let mut input = input.clone();
            input.saved_intent = Some(saved_intent);
            adapter.send(chat_id, input).await.map(ReplayOutcome::Send)
        }
        SavedChatRequest::Cancel { run_id, idempotency_key } => adapter
            .cancel(
                chat_id,
                HostChatCancelInput {
                    saved_intent: Some(saved_intent),
                    run_id: run_id.clone(),
                    idempotency_key: Some(idempotency_key.clone()),
                },
            )
            .await
            .map(ReplayOutcome::Cancel),
        SavedChatRequest::RespondApproval(input) => {
            let mut input = input.clone();
            input.saved_intent = Some(saved_intent);
            adapter.respond_approval(chat_id, input).await.map(ReplayOutcome::RespondApproval)
        }
        SavedChatRequest::AnswerQuestion(input) => {
            let mut input = input.clone();
            input.saved_intent = Some(saved_intent);
            adapter.answer_question(chat_id, input).await.map(ReplayOutcome::AnswerQuestion)
        }
        SavedChatRequest::SubmitInput(input) => {
            let mut input = input.clone();
            input.saved_intent = Some(saved_intent);
            adapter.submit_input(chat_id, input).await.map(ReplayOutcome::SubmitInput)
        }
        SavedChatRequest::Fork { input, .. } => {
            let mut input = input.clone();
            input.saved_intent = Some(saved_intent);
            match adapter.fork(chat_id, input).await {
                Some(res) => res.map(ReplayOutcome::Fork),
                None => Err(HostChatControlError::new("unsupported", "Forking is unavailable on this computer.")),
            }
        }
    }
}
