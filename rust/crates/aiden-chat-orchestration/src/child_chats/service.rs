//! What a lead chat can do with the chats it starts (`main/services/chat-orchestration/child-chats.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::run_approval::ApprovalCeiling;
use aiden_goals::prompts::fence_as_data;
use aiden_json::Value;
use aiden_shared::child_chats::{
    CHILD_CHATS_TOOL_NAME, ChildChatsSendMode, StartedChatOutcome, StartedChatReason, StartedChatState,
    StartedChatView, limits,
};
use async_trait::async_trait;
use sha2::{Digest as _, Sha256};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::audience::chat_audience;
use super::links::{ChatLink, ChatLinkRunEnd, ChatLinkStore};
use super::result_schema::{check_result, compile_result_schema};
use super::run_core::{
    ChatRunCore, ChatRunCoreServices, ChatRunDoneOutcome, ChatRunFailureReason, ChatRunSnapshot, RunCoreError,
    StreamState, WatchEvent, last_assistant_message, project_run_message,
};
use super::settlement::Settlement;
use super::work_ledger::ChildChatWorkLedger;
use crate::host_runs::HostRunState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedChildChat {
    pub id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedWorktreeChat {
    pub revision: u64,
    pub workspace_id: Option<String>,
    pub branch: String,
}

/// `AidenRemoteNewWorktreeOptions`: what a started chat asks of its worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChildWorktreeOptions {
    /// The coordinator key (the chat's start key + `:worktree`), so a replay finds the same worktree.
    pub key: String,
    /// A lead in a managed worktree stacks the new one on it instead of refusing.
    pub stack_on_worktree: bool,
    pub base_ref: Option<String>,
    pub branch_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedChildTurn {
    pub stream_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitInputOutcome {
    Admitted,
    Rejected { reason: Option<String> },
}

#[async_trait]
pub trait ChildChatServices: ChatRunCoreServices {
    async fn create_chat(
        &self,
        audience: &str,
        key: &str,
        workspace_id: &str,
        model_id: Option<&str>,
    ) -> Result<CreatedChildChat, RunCoreError>;

    async fn move_to_new_worktree(
        &self,
        audience: &str,
        chat_id: &str,
        revision: u64,
        key: &str,
        text: &str,
        options: &ChildWorktreeOptions,
    ) -> Result<MovedWorktreeChat, RunCoreError>;

    async fn rename_chat(&self, chat_id: &str, revision: u64, title: &str) -> Result<u64, RunCoreError>;

    async fn remove_chat(&self, chat_id: &str, revision: u64) -> Result<(), RunCoreError>;

    async fn start_turn(
        &self,
        audience: &str,
        chat_id: &str,
        key: &str,
        text: &str,
    ) -> Result<StartedChildTurn, RunCoreError>;

    async fn cancel_stream(&self, audience: &str, chat_id: &str, run_id: &str, key: &str) -> Result<(), RunCoreError>;

    async fn submit_input(
        &self,
        audience: &str,
        run_id: &str,
        mode: &str,
        text: &str,
        key: &str,
    ) -> Result<SubmitInputOutcome, RunCoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatLead {
    pub workspace_id: Option<String>,
    pub title: String,
    pub ceiling: ApprovalCeiling,
    pub bot_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatPlace {
    pub workspace_id: String,
    pub ceiling: ApprovalCeiling,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatRunEnded {
    pub lead_chat_id: String,
    pub chat_id: String,
    pub run_id: String,
    pub end: ChatLinkRunEnd,
}

/// How a finished stream reads to the lead.
pub fn child_run_end(state: StreamState) -> Option<ChatLinkRunEnd> {
    match state {
        StreamState::Done => Some(ChatLinkRunEnd::Done),
        StreamState::Cancelled => Some(ChatLinkRunEnd::Stopped),
        StreamState::Error => Some(ChatLinkRunEnd::Failed),
        StreamState::Interrupted => Some(ChatLinkRunEnd::Interrupted),
        StreamState::Streaming | StreamState::WaitingForApproval => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildChatError {
    Refusal(String),
    Remote(String),
    Internal(String),
}

impl ChildChatError {
    pub fn refusal(msg: impl Into<String>) -> Self {
        Self::Refusal(msg.into())
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Refusal(s) | Self::Remote(s) | Self::Internal(s) => s,
        }
    }
}

impl From<RunCoreError> for ChildChatError {
    fn from(value: RunCoreError) -> Self {
        if value.remote_service_error { Self::Remote(value.message) } else { Self::Internal(value.message) }
    }
}

impl std::fmt::Display for ChildChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ChildChatError {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildChatSendOptions {
    pub tainted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildChatWorkspaceMode {
    Same,
    NewWorktree,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildChatStartRequest {
    pub title: String,
    pub task: String,
    pub model: Option<String>,
    pub place: Option<String>,
    pub workspace: ChildChatWorkspaceMode,
    pub base_ref: Option<String>,
    pub branch_name: Option<String>,
    pub result_schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildChatStartOutcome {
    Started { chat_id: String, title: String, run_id: String, branch: Option<String> },
    Failed { title: String, error: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatApprovalView {
    pub tool_name: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildChatView {
    pub chat_id: String,
    pub title: String,
    pub state: StartedChatState,
    pub run_id: Option<String>,
    pub took_over: bool,
    pub answer_in: Option<String>,
    pub approval: Option<ChildChatApprovalView>,
    pub outcome: Option<StartedChatOutcome>,
    pub reason: Option<StartedChatReason>,
    pub reply: Option<String>,
    pub result: Option<Value>,
    pub branch: Option<String>,
}

impl ChildChatView {
    pub fn to_started_chat_view(&self) -> StartedChatView {
        StartedChatView {
            chat_id: self.chat_id.clone(),
            title: self.title.clone(),
            state: self.state,
            took_over: self.took_over,
            outcome: self.outcome,
            reason: self.reason,
            branch: self.branch.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartedChatRunTrust {
    pub tainted: bool,
    pub judge_trusted: bool,
}

/// How far a started chat's next run may trust what it was told.
pub fn started_chat_run_trust(link: Option<&ChatLink>) -> StartedChatRunTrust {
    let Some(link) = link else {
        return StartedChatRunTrust { tainted: false, judge_trusted: true };
    };
    if !link.lead_tainted {
        return StartedChatRunTrust { tainted: false, judge_trusted: true };
    }
    StartedChatRunTrust { tainted: true, judge_trusted: person_took_over(link) }
}

/// Whether the person wrote in a started chat after the lead's last message.
pub fn person_took_over(link: &ChatLink) -> bool {
    link.took_over_at.is_some_and(|at| at > link.lead_sent_at.unwrap_or(0))
}

fn call_digest(lead_chat_id: &str, call_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{lead_chat_id}\0{call_key}").as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// The key a lead's start of one chat uses; a replay of the same call finds the same chat.
pub fn child_chat_key(lead_chat_id: &str, call_key: &str, index: usize) -> String {
    format!("agent-chat:{}:{index}", call_digest(lead_chat_id, call_key))
}

fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildChatDelivery {
    NewTurn,
    Steered,
    Queued,
}

impl ChildChatDelivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewTurn => "new_turn",
            Self::Steered => "steered",
            Self::Queued => "queued",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatSendOutcome {
    pub chat_id: String,
    pub run_id: String,
    pub delivered: ChildChatDelivery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatReadOutcome {
    pub chat_id: String,
    pub title: String,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChatStopOutcome {
    pub chat_id: String,
    pub stopped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildChatWaitUntil {
    Any,
    All,
}

pub type ServicesProvider = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Arc<dyn ChildChatServices>, ChildChatError>> + Send>> + Send + Sync,
>;
pub type LeadProvider =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<ChildChatLead, ChildChatError>> + Send>> + Send + Sync>;
pub type PlaceProvider = Arc<
    dyn Fn(ChildChatLead, String) -> Pin<Box<dyn Future<Output = Result<ChildChatPlace, ChildChatError>> + Send>>
        + Send
        + Sync,
>;
pub type DiscardWorktreeFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub type AnswerInFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>;
pub type OnChangedFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type OnRunEndedFn = Arc<dyn Fn(ChildChatRunEnded) + Send + Sync>;

pub struct ChildChatsDeps {
    pub services: ServicesProvider,
    pub links: Arc<ChatLinkStore>,
    pub lead: LeadProvider,
    pub place: Option<PlaceProvider>,
    pub answer_in: AnswerInFn,
    /// A turn the lead started ended, and so did what it left running in the background.
    pub on_run_ended: Option<OnRunEndedFn>,
    pub discard_worktree: Option<DiscardWorktreeFn>,
    pub on_changed: Option<OnChangedFn>,
    /// The background work of started chats. Without it a chat is done when its turn is.
    pub work: Option<ChildChatWorkLedger>,
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

pub struct ChildChats {
    deps: ChildChatsDeps,
    core: ChatRunCore,
    followed: Arc<Mutex<HashSet<String>>>,
    settlement: Arc<Settlement>,
}

impl ChildChats {
    pub fn new(deps: ChildChatsDeps) -> Self {
        let answer_in = deps.answer_in.clone();
        let core = ChatRunCore::new(
            answer_in,
            Arc::new(|| "Aiden no longer tracks that turn. Read the chat for its result.".to_owned()),
        );
        let settlement = Settlement::new(
            deps.work.clone(),
            Arc::clone(&deps.links),
            deps.on_run_ended.clone(),
            deps.on_changed.clone(),
        );
        Self { deps, core, followed: Arc::new(Mutex::new(HashSet::new())), settlement }
    }

    /// The person wrote in a started chat, and its link says so: a turn of it that waits for its
    /// background work reads as ended now, and the lead follows no more of that work.
    pub fn person_took_over(&self, chat_id: &str) {
        self.settlement.person_took_over(chat_id);
    }

    pub async fn start(
        &self,
        lead_chat_id: &str,
        call_key: &str,
        requests: &[ChildChatStartRequest],
        options: ChildChatSendOptions,
    ) -> Result<Vec<ChildChatStartOutcome>, ChildChatError> {
        self.deps.links.restore().await;
        for request in requests {
            if let Some(schema) = &request.result_schema {
                compile_result_schema(schema)
                    .map_err(|err| ChildChatError::refusal(format!("“{}”: {err}", request.title)))?;
            }
        }
        let services = (self.deps.services)().await?;
        let audience = chat_audience(lead_chat_id).map_err(ChildChatError::refusal)?;
        let lead = (self.deps.lead)(lead_chat_id.to_owned()).await?;
        let mut outcomes = Vec::with_capacity(requests.len());

        for (index, request) in requests.iter().enumerate() {
            let key = child_chat_key(lead_chat_id, call_key, index);
            let trimmed: String = request.title.trim().chars().take(limits::TITLE_CHARS).collect();
            let title = if trimmed.is_empty() { "Started chat".to_owned() } else { trimmed };
            let attempt = async {
                let mut link = match self.deps.links.by_key(lead_chat_id, &key) {
                    Some(existing) => {
                        if options.tainted && !existing.lead_tainted {
                            self.mark_lead_tainted(&existing).await
                        } else {
                            existing
                        }
                    }
                    None => {
                        let place = self.place_for(&lead, request).await?;
                        self.create_child(
                            &services,
                            &audience,
                            &lead,
                            &place,
                            lead_chat_id,
                            &key,
                            &title,
                            request,
                            options,
                        )
                        .await?
                    }
                };
                let run_id = match link.run_id.clone() {
                    Some(existing) => existing,
                    None => {
                        let text = first_message(&lead, &request.task, link.result_schema.as_ref());
                        let id = self.start_turn(&services, &link, &format!("{key}:turn"), &text).await?;
                        link.run_id = Some(id.clone());
                        id
                    }
                };
                Ok::<ChildChatStartOutcome, ChildChatError>(ChildChatStartOutcome::Started {
                    chat_id: link.child_chat_id,
                    title: link.title,
                    run_id,
                    branch: link.branch,
                })
            }
            .await;

            match attempt {
                Ok(outcome) => outcomes.push(outcome),
                Err(err) => {
                    let msg = err.message();
                    let error =
                        if msg.is_empty() { "Aiden could not start that chat.".to_owned() } else { msg.to_owned() };
                    outcomes.push(ChildChatStartOutcome::Failed { title, error });
                }
            }
        }
        Ok(outcomes)
    }

    async fn place_for(
        &self,
        lead: &ChildChatLead,
        request: &ChildChatStartRequest,
    ) -> Result<ChildChatPlace, ChildChatError> {
        if lead.bot_id.is_none() {
            if let Some(place) = &request.place
                && lead.workspace_id.as_deref() != Some(place.as_str())
            {
                return Err(ChildChatError::refusal(
                    "A chat starts other chats only in its own workspace or a new worktree of it.",
                ));
            }
            let workspace_id = lead
                .workspace_id
                .clone()
                .ok_or_else(|| ChildChatError::refusal("This chat has no workspace to start chats in."))?;
            return Ok(ChildChatPlace { workspace_id, ceiling: lead.ceiling.clone() });
        }
        let place = request
            .place
            .clone()
            .ok_or_else(|| ChildChatError::refusal("Name the workspace to start this chat in."))?;
        let resolver =
            self.deps.place.as_ref().ok_or_else(|| ChildChatError::refusal("Bots can't start chats here."))?;
        resolver(lead.clone(), place).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_child(
        &self,
        services: &Arc<dyn ChildChatServices>,
        audience: &str,
        lead: &ChildChatLead,
        place: &ChildChatPlace,
        lead_chat_id: &str,
        key: &str,
        title: &str,
        request: &ChildChatStartRequest,
        options: ChildChatSendOptions,
    ) -> Result<ChatLink, ChildChatError> {
        let created = services.create_chat(audience, key, &place.workspace_id, request.model.as_deref()).await?;
        let mut revision = created.revision;
        let mut worktree_id: Option<String> = None;

        let finish: Result<ChatLink, ChildChatError> = async {
            let mut branch: Option<String> = None;
            if request.workspace == ChildChatWorkspaceMode::NewWorktree {
                let worktree_key = format!("{key}:worktree");
                let options = ChildWorktreeOptions {
                    key: worktree_key.clone(),
                    stack_on_worktree: true,
                    base_ref: request.base_ref.clone(),
                    branch_name: request.branch_name.clone(),
                };
                let moved = services
                    .move_to_new_worktree(audience, &created.id, revision, &worktree_key, title, &options)
                    .await?;
                revision = moved.revision;
                worktree_id = moved.workspace_id;
                branch = Some(moved.branch);
            }
            if let Ok(new_rev) = services.rename_chat(&created.id, revision, title).await {
                revision = new_rev;
            }
            let link = ChatLink {
                child_chat_id: created.id.clone(),
                lead_chat_id: lead_chat_id.to_owned(),
                lead_bot_id: lead.bot_id.clone(),
                key: key.to_owned(),
                title: title.to_owned(),
                created_at: (self.deps.now)(),
                ceiling: place.ceiling.clone(),
                lead_sent_at: None,
                lead_tainted: options.tainted,
                child_tainted: false,
                took_over_at: None,
                run_id: None,
                owed: None,
                delivered: Vec::new(),
                branch,
                result_schema: request.result_schema.clone(),
                result: None,
            };
            self.deps.links.add(link).await.map_err(ChildChatError::Internal)
        }
        .await;

        match finish {
            Ok(link) => Ok(link),
            Err(err) => {
                drop(services.remove_chat(&created.id, revision).await);
                if let Some(wt_id) = worktree_id
                    && wt_id != place.workspace_id
                    && let Some(discard) = &self.deps.discard_worktree
                {
                    discard(wt_id).await;
                }
                Err(err)
            }
        }
    }

    pub async fn send(
        &self,
        lead_chat_id: &str,
        call_key: &str,
        chat_id: &str,
        text: &str,
        mode: ChildChatsSendMode,
        options: ChildChatSendOptions,
    ) -> Result<ChildChatSendOutcome, ChildChatError> {
        let mut link = self.owned(lead_chat_id, chat_id).await?;
        if person_took_over(&link) {
            return Err(ChildChatError::refusal(format!(
                "The person has written in “{}” since your last message, so it is theirs now. Read it, or ask the person before sending more.",
                link.title
            )));
        }
        if options.tainted && !link.lead_tainted {
            link = self.mark_lead_tainted(&link).await;
        }
        let services = (self.deps.services)().await?;
        let audience = chat_audience(lead_chat_id).map_err(ChildChatError::refusal)?;
        let key = format!("agent-chat:{}:send", call_digest(lead_chat_id, call_key));
        if let Some(run_id) = link.run_id.as_deref()
            && self.live(&services, &audience, run_id)
        {
            let effective_mode =
                if mode == ChildChatsSendMode::Queue || link.result_schema.is_some() { "queue" } else { "steer" };
            match services.submit_input(&audience, run_id, effective_mode, text, &key).await? {
                SubmitInputOutcome::Admitted => {
                    let now = (self.deps.now)();
                    drop(
                        self.deps
                            .links
                            .update(&link.child_chat_id, |draft| {
                                draft.lead_sent_at = Some(now);
                            })
                            .await,
                    );
                    return Ok(ChildChatSendOutcome {
                        chat_id: link.child_chat_id,
                        run_id: run_id.to_owned(),
                        delivered: if effective_mode == "queue" {
                            ChildChatDelivery::Queued
                        } else {
                            ChildChatDelivery::Steered
                        },
                    });
                }
                SubmitInputOutcome::Rejected { reason } => {
                    if reason.as_deref() != Some("run_not_active") {
                        let shown = reason.as_deref().unwrap_or("rejected");
                        return Err(ChildChatError::refusal(format!(
                            "“{}” could not take that message now ({shown}). Wait for it, then send again.",
                            link.title
                        )));
                    }
                }
            }
        }
        let run_id = self.start_turn(&services, &link, &format!("{key}:turn"), text).await?;
        Ok(ChildChatSendOutcome { chat_id: link.child_chat_id, run_id, delivered: ChildChatDelivery::NewTurn })
    }

    pub async fn wait(
        &self,
        lead_chat_id: &str,
        chat_ids: &[String],
        timeout: Duration,
        until: ChildChatWaitUntil,
        signal: CancellationToken,
    ) -> Result<Vec<ChildChatView>, ChildChatError> {
        let mut links = Vec::with_capacity(chat_ids.len());
        for chat_id in chat_ids {
            links.push(self.owned(lead_chat_id, chat_id).await?);
        }
        let services = (self.deps.services)().await?;
        let audience = chat_audience(lead_chat_id).map_err(ChildChatError::refusal)?;
        let stop = signal.child_token();

        let wait_all = async {
            let futs = links.iter().map(|link| {
                let services = services.clone();
                let audience = audience.clone();
                let stop = stop.clone();
                async move {
                    if link.run_id.is_none() {
                        return;
                    }
                    if let Some(snapshot) = self.until_ended(&services, &audience, link, stop.clone()).await
                        && snapshot.is_ended()
                        && until == ChildChatWaitUntil::Any
                    {
                        stop.cancel();
                    }
                }
            });
            futures_util::future::join_all(futs).await;
        };

        drop(tokio::time::timeout(timeout, wait_all).await);
        stop.cancel();

        let mut views = Vec::with_capacity(links.len());
        for link in links {
            let link = self.deps.links.get(&link.child_chat_id).unwrap_or(link);
            let view = self.view(&services, &audience, &link, true).await;
            if let Some(run_id) = &view.run_id
                && matches!(view.state, StartedChatState::Done | StartedChatState::Failed)
            {
                self.mark_told(&view.chat_id, run_id).await;
            }
            views.push(view);
        }
        Ok(views)
    }

    pub async fn read(
        &self,
        lead_chat_id: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<ChildChatReadOutcome, ChildChatError> {
        let link = self.owned(lead_chat_id, chat_id).await?;
        let services = (self.deps.services)().await?;
        let window = services.messages_window(&link.child_chat_id, limit).await?;
        let messages = window
            .iter()
            .map(|msg| {
                let projected = project_run_message(msg);
                let cut = if projected.truncated { " (cut)" } else { "" };
                let label = format!("{} message in “{}” at {}{cut}", projected.role, link.title, projected.created_at);
                fence_as_data(&label, &projected.text)
            })
            .collect();
        Ok(ChildChatReadOutcome { chat_id: link.child_chat_id, title: link.title, messages })
    }

    pub fn child_tainted(&self, chat_id: &str) -> bool {
        self.deps.links.get(chat_id).is_some_and(|l| l.child_tainted)
    }

    pub async fn list(&self, lead_chat_id: &str) -> Result<Vec<ChildChatView>, ChildChatError> {
        self.deps.links.restore().await;
        let links = self.deps.links.children_of(lead_chat_id);
        if links.is_empty() {
            return Ok(Vec::new());
        }
        let services = (self.deps.services)().await?;
        let audience = chat_audience(lead_chat_id).map_err(ChildChatError::refusal)?;
        let mut views = Vec::with_capacity(links.len());
        for link in &links {
            views.push(self.view(&services, &audience, link, false).await);
        }
        Ok(views)
    }

    pub async fn interrupted_starts(&self, lead_chat_id: &str, call_keys: &[String]) -> Option<String> {
        self.deps.links.restore().await;
        interrupted_starts_note(&self.deps.links, lead_chat_id, call_keys)
    }

    pub async fn stop(&self, lead_chat_id: &str, chat_id: &str) -> Result<ChildChatStopOutcome, ChildChatError> {
        let link = self.owned(lead_chat_id, chat_id).await?;
        if person_took_over(&link) {
            return Err(ChildChatError::refusal(format!(
                "The person has written in “{}” since your last message, so it is theirs now and only they can stop it. Read it, or ask the person.",
                link.title
            )));
        }
        let hold = self.settlement.take(chat_id);
        let held_run = hold.as_ref().map(|hold| hold.run_id.clone());
        let work = self.deps.work.as_ref();
        let active = work.and_then(|work| work.active_run(chat_id)).map(|run| run.run_id);
        let current = active.clone().or_else(|| held_run.clone()).or_else(|| link.run_id.clone());
        let mut runs: Vec<String> = Vec::new();
        for run in [link.run_id, held_run, active].into_iter().flatten() {
            if !runs.contains(&run) {
                runs.push(run);
            }
        }

        let mut stopped = false;
        if let Err(error) = self.stop_turns(lead_chat_id, chat_id, &runs, &mut stopped).await {
            if let Some(hold) = hold {
                self.settlement.put_back(chat_id, hold);
            }
            return Err(error);
        }
        if let Some(work) = work {
            stopped |= work.stop_chat_work(chat_id, current.as_deref()).await;
        }
        if !stopped && hold.is_none() {
            return Ok(ChildChatStopOutcome { chat_id: chat_id.to_owned(), stopped: false });
        }
        // The lead stopped it, so its end is no news to the lead.
        for run_id in &runs {
            self.mark_told(chat_id, run_id).await;
        }
        self.settlement.wake(chat_id);
        self.settlement.changed(lead_chat_id);
        Ok(ChildChatStopOutcome { chat_id: chat_id.to_owned(), stopped: true })
    }

    /// Cancels the turns among `runs` that still stream to the lead. Each counts as told once its
    /// stop went through: a failed one leaves the turn running, and its real end must be told.
    async fn stop_turns(
        &self,
        lead_chat_id: &str,
        chat_id: &str,
        runs: &[String],
        stopped: &mut bool,
    ) -> Result<(), ChildChatError> {
        let services = (self.deps.services)().await?;
        let audience = chat_audience(lead_chat_id).map_err(ChildChatError::refusal)?;
        for run_id in runs.iter().filter(|run_id| self.live(&services, &audience, run_id)) {
            services.cancel_stream(&audience, chat_id, run_id, &format!("agent-chat-stop:{run_id}")).await?;
            self.mark_told(chat_id, run_id).await;
            *stopped = true;
        }
        Ok(())
    }

    pub async fn stop_all(&self, lead_chat_id: &str, strict: bool) -> Result<Vec<String>, ChildChatError> {
        self.deps.links.restore().await;
        let mut stopped = Vec::new();
        let mut failure: Option<ChildChatError> = None;
        for link in self.deps.links.children_of(lead_chat_id) {
            if person_took_over(&link) {
                continue;
            }
            match self.stop(lead_chat_id, &link.child_chat_id).await {
                Ok(outcome) => {
                    if outcome.stopped {
                        stopped.push(link.child_chat_id);
                    }
                }
                Err(err) => {
                    if failure.is_none() {
                        failure = Some(err);
                    }
                }
            }
        }
        if strict && let Some(err) = failure {
            return Err(err);
        }
        Ok(stopped)
    }

    pub async fn submit_result(&self, chat_id: &str, value: Option<&Value>) -> Result<(), ChildChatError> {
        self.deps.links.restore().await;
        let link = self.deps.links.get(chat_id);
        let Some(schema) = link.and_then(|l| l.result_schema) else {
            return Err(ChildChatError::refusal(
                "This chat has no result to submit: the chat that started it didn't ask for one.",
            ));
        };
        check_result(&schema, value).map_err(ChildChatError::refusal)?;
        let val = value.cloned().ok_or_else(|| ChildChatError::refusal("submit_result needs a result."))?;
        let now = (self.deps.now)();
        self.deps
            .links
            .update(chat_id, |draft| {
                draft.result = Some(super::links::ChatLinkResult { value: val, at: now });
            })
            .await
            .map_err(ChildChatError::Internal)?;
        Ok(())
    }

    async fn owned(&self, lead_chat_id: &str, chat_id: &str) -> Result<ChatLink, ChildChatError> {
        self.deps.links.restore().await;
        match self.deps.links.get(chat_id) {
            Some(link) if link.lead_chat_id == lead_chat_id => Ok(link),
            _ => Err(ChildChatError::refusal("You can only reach chats this chat started. Use list to see them.")),
        }
    }

    async fn mark_lead_tainted(&self, link: &ChatLink) -> ChatLink {
        self.deps
            .links
            .update(&link.child_chat_id, |draft| {
                draft.lead_tainted = true;
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| link.clone())
    }

    fn live(&self, services: &Arc<dyn ChildChatServices>, audience: &str, run_id: &str) -> bool {
        services.stream_status(audience, run_id).is_ok_and(|status| !status.state.is_terminal())
    }

    async fn start_turn(
        &self,
        services: &Arc<dyn ChildChatServices>,
        link: &ChatLink,
        key: &str,
        text: &str,
    ) -> Result<String, ChildChatError> {
        let audience = chat_audience(&link.lead_chat_id).map_err(ChildChatError::refusal)?;
        // The new turn's end answers for the one before it.
        let hold = self.settlement.take(&link.child_chat_id);
        let turn = match services.start_turn(&audience, &link.child_chat_id, key, text).await {
            Ok(turn) => turn,
            Err(error) => {
                if let Some(hold) = hold {
                    self.settlement.put_back(&link.child_chat_id, hold);
                }
                return Err(error.into());
            }
        };
        self.core.track(&audience, &turn.stream_id);
        let now = (self.deps.now)();
        drop(
            self.deps
                .links
                .update(&link.child_chat_id, |draft| {
                    draft.run_id = Some(turn.stream_id.clone());
                    draft.lead_sent_at = Some(now);
                })
                .await,
        );
        self.follow(services.clone(), link.clone(), turn.stream_id.clone());
        self.settlement.changed(&link.lead_chat_id);
        Ok(turn.stream_id)
    }

    fn follow(&self, services: Arc<dyn ChildChatServices>, link: ChatLink, run_id: String) {
        {
            let mut followed = self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !followed.insert(run_id.clone()) {
                return;
            }
        }
        let Ok(audience) = chat_audience(&link.lead_chat_id) else {
            self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&run_id);
            return;
        };
        let settlement = Arc::clone(&self.settlement);
        let followed = self.followed.clone();
        let waiting_state = Arc::new(Mutex::new(None::<bool>));
        let done_flag = Arc::new(Mutex::new(false));
        let guard_slot: Arc<Mutex<Option<super::run_core::WatchGuard>>> = Arc::new(Mutex::new(None));

        let check: Arc<dyn Fn(WatchEvent) + Send + Sync> = {
            let services = services.clone();
            let audience = audience.clone();
            let link = link.clone();
            let run_id = run_id.clone();
            let guard_slot = guard_slot.clone();
            Arc::new(move |_ev| {
                if *done_flag.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                    return;
                }
                let state = match services.stream_status(&audience, &run_id) {
                    Ok(st) => st.state,
                    Err(_) => {
                        *done_flag.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                        followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&run_id);
                        guard_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                        return;
                    }
                };
                let Some(end) = child_run_end(state) else {
                    let now_waiting = state == StreamState::WaitingForApproval
                        || services.pending_approval(&audience, &run_id).is_some()
                        || services.pending_question(&audience, &run_id);
                    // The listener may read the run again, which comes back here: hold no lock.
                    let before =
                        waiting_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).replace(now_waiting);
                    if before.is_some_and(|before| before != now_waiting) {
                        settlement.changed(&link.lead_chat_id);
                    }
                    return;
                };
                *done_flag.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&run_id);
                guard_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                settlement.turn_ended(ChildChatRunEnded {
                    lead_chat_id: link.lead_chat_id.clone(),
                    chat_id: link.child_chat_id.clone(),
                    run_id: run_id.clone(),
                    end,
                });
            })
        };

        match services.watch_stream(&audience, &run_id, check.clone()) {
            Ok(guard) => {
                *guard_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(guard);
                check(WatchEvent::Change);
            }
            Err(_) => {
                self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&run_id);
            }
        }
    }

    /// The end of the chat's turn and of what it left running; `None` once `signal` fired or
    /// nothing follows the turn any more.
    async fn until_ended(
        &self,
        services: &Arc<dyn ChildChatServices>,
        audience: &str,
        link: &ChatLink,
        signal: CancellationToken,
    ) -> Option<ChatRunSnapshot> {
        let chat_id = link.child_chat_id.as_str();
        let mut changes = self.settlement.changes();
        let waker = self.settlement.waker(chat_id);
        let mut watched = None;
        loop {
            let latest = self.deps.links.get(chat_id).unwrap_or_else(|| link.clone());
            let held = self.settlement.held_run(chat_id);
            let holding = held.is_some() && !person_took_over(&latest);
            let run_id = held.or_else(|| latest.run_id.clone())?;
            if watched.as_ref().is_none_or(|(run, _)| *run != run_id) {
                // A turn Aiden woke has no stream of the lead's: the ledger tells of it instead.
                let guard = services.watch_stream(audience, &run_id, waker.clone()).ok();
                watched = Some((run_id.clone(), guard));
            }
            if !holding {
                let snapshot = self.snapshot_for_run(services, audience, chat_id, &run_id, true).await?;
                if snapshot.is_ended() && !self.still_working(&latest, &snapshot).await {
                    return Some(snapshot);
                }
                if self.deps.work.is_none() && watched.as_ref().is_none_or(|(_, guard)| guard.is_none()) {
                    return None;
                }
            }
            loop {
                tokio::select! {
                    () = signal.cancelled() => return None,
                    changed = changes.recv() => match changed {
                        Ok(changed) if changed != chat_id => {}
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => break,
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        }
    }

    /// Whether a chat whose turn is done still has work in the background.
    async fn still_working(&self, link: &ChatLink, snapshot: &ChatRunSnapshot) -> bool {
        let done = matches!(snapshot, ChatRunSnapshot::Done { outcome: ChatRunDoneOutcome::Completed, .. });
        match &self.deps.work {
            Some(work) if done && !person_took_over(link) => work.has_blocking_work(&link.child_chat_id).await,
            _ => false,
        }
    }

    /// The run as the lead follows it, or, for a turn Aiden woke in the chat, as Aiden's own run
    /// registry knows it.
    async fn snapshot_for_run(
        &self,
        services: &Arc<dyn ChildChatServices>,
        audience: &str,
        chat_id: &str,
        run_id: &str,
        with_reply: bool,
    ) -> Option<ChatRunSnapshot> {
        if let Ok(snapshot) = self.core.snapshot(services.as_ref(), audience, chat_id, run_id, with_reply).await {
            return Some(snapshot);
        }
        let run = self.deps.work.as_ref()?.run_summary(run_id).filter(|run| run.chat_id == chat_id)?;
        let (chat_id, run_id) = (chat_id.to_owned(), run_id.to_owned());
        Some(match run.state {
            HostRunState::Working => ChatRunSnapshot::Running { chat_id, run_id },
            HostRunState::NeedsInput => {
                ChatRunSnapshot::WaitingForInput { chat_id, run_id, answer_in: (self.deps.answer_in)().await }
            }
            HostRunState::NeedsApproval => ChatRunSnapshot::WaitingForApproval {
                chat_id,
                run_id,
                approve_in: (self.deps.answer_in)().await,
                approval: None,
            },
            HostRunState::Done | HostRunState::Cancelled => {
                let reply = if with_reply { last_assistant_message(services.as_ref(), &chat_id).await } else { None };
                let outcome = if run.state == HostRunState::Cancelled {
                    ChatRunDoneOutcome::Stopped
                } else {
                    ChatRunDoneOutcome::Completed
                };
                ChatRunSnapshot::Done { chat_id, run_id, outcome, reply }
            }
            HostRunState::Failed => ChatRunSnapshot::Failed { chat_id, run_id, reason: ChatRunFailureReason::Error },
        })
    }

    async fn view(
        &self,
        services: &Arc<dyn ChildChatServices>,
        audience: &str,
        link: &ChatLink,
        with_reply: bool,
    ) -> ChildChatView {
        let took_over = person_took_over(link);
        let mut view = ChildChatView {
            chat_id: link.child_chat_id.clone(),
            title: link.title.clone(),
            state: StartedChatState::Idle,
            run_id: None,
            took_over,
            answer_in: None,
            approval: None,
            outcome: None,
            reason: None,
            reply: None,
            result: link.result.as_ref().map(|r| r.value.clone()),
            branch: link.branch.clone(),
        };
        let held = self.settlement.held_run(&link.child_chat_id);
        let holding = held.is_some() && !took_over;
        let Some(run_id) = held.or_else(|| link.run_id.clone()) else {
            return view;
        };
        let snapshot = self.snapshot_for_run(services, audience, &link.child_chat_id, &run_id, with_reply).await;
        let holding = holding
            || match &snapshot {
                Some(snapshot) => self.still_working(link, snapshot).await,
                None => false,
            };
        if holding
            && !matches!(
                snapshot,
                Some(ChatRunSnapshot::WaitingForInput { .. } | ChatRunSnapshot::WaitingForApproval { .. })
            )
        {
            view.state = StartedChatState::Running;
            view.run_id = Some(run_id);
            return view;
        }
        let Some(snapshot) = snapshot else {
            return view;
        };
        view.run_id = Some(run_id);

        match snapshot {
            ChatRunSnapshot::Running { .. } => {
                view.state = StartedChatState::Running;
            }
            ChatRunSnapshot::WaitingForInput { answer_in, .. } => {
                view.state = StartedChatState::WaitingForInput;
                view.answer_in = Some(answer_in);
            }
            ChatRunSnapshot::WaitingForApproval { approve_in, approval, .. } => {
                view.state = StartedChatState::WaitingForApproval;
                view.answer_in = Some(approve_in);
                if let Some(a) = approval {
                    view.approval = Some(ChildChatApprovalView {
                        tool_name: if is_valid_tool_name(&a.tool_name) { a.tool_name } else { "a tool".to_owned() },
                        summary: fence_as_data(&format!("What “{}” asks to do", link.title), &a.summary),
                    });
                }
            }
            ChatRunSnapshot::Done { outcome, reply, .. } => {
                view.state = StartedChatState::Done;
                view.outcome = Some(match outcome {
                    ChatRunDoneOutcome::Completed => StartedChatOutcome::Completed,
                    ChatRunDoneOutcome::Stopped => StartedChatOutcome::Stopped,
                });
                if with_reply && let Some(msg) = reply {
                    view.reply = Some(fence_as_data(&format!("Last reply in “{}”", link.title), &msg.text));
                }
            }
            ChatRunSnapshot::Failed { reason, .. } => {
                view.state = StartedChatState::Failed;
                view.reason = Some(match reason {
                    ChatRunFailureReason::Interrupted => StartedChatReason::Interrupted,
                    ChatRunFailureReason::Error => StartedChatReason::Error,
                });
            }
        }
        view
    }

    async fn mark_told(&self, chat_id: &str, run_id: &str) {
        drop(
            self.deps
                .links
                .update(chat_id, |draft| {
                    if !draft.delivered.iter().any(|id| id == run_id) {
                        draft.delivered.push(run_id.to_owned());
                    }
                    if draft.owed.as_ref().is_some_and(|o| o.run_id == run_id) {
                        draft.owed = None;
                    }
                })
                .await,
        );
    }
}

fn first_message(lead: &ChildChatLead, task: &str, result_schema: Option<&Value>) -> String {
    let ask = match result_schema {
        Some(schema) => {
            let pretty = serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(schema))
                .and_then(|v| serde_json::to_string_pretty(&v))
                .unwrap_or_else(|_| aiden_json::to_string(schema));
            format!(
                "Do this task, then call submit_result with your result as JSON matching this schema (call it again to replace it), and end with a short summary.\n\nSchema:\n```json\n{pretty}\n```"
            )
        }
        None => "Do this task, then end with a short summary of the result.".to_owned(),
    };
    let starter = if lead.bot_id.is_some() {
        format!("The Bot “{}”", lead.title)
    } else {
        format!("The chat “{}”", lead.title)
    };
    format!("{starter} started this chat and will read your last reply. {ask}\n\n{task}")
}

/// What `start` calls Aiden quit in the middle of had already made (`interruptedStarts`), over
/// links already restored: each chat linked under a call's key, so the lead's Resume finds them
/// instead of starting more. `None` when none of the calls made a chat.
pub fn interrupted_starts_note(links: &ChatLinkStore, lead_chat_id: &str, call_keys: &[String]) -> Option<String> {
    let children = links.children_of(lead_chat_id);
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    for call_key in call_keys {
        if !seen.insert(call_key.as_str()) {
            continue;
        }
        let prefix = format!("agent-chat:{}:", call_digest(lead_chat_id, call_key));
        let made: Vec<&ChatLink> = children.iter().filter(|l| l.key.starts_with(&prefix)).collect();
        if made.is_empty() {
            continue;
        }
        let chats: Vec<String> = made
            .iter()
            .map(|link| {
                let title_json = aiden_json::to_string(&Value::from(link.title.as_str()));
                let suffix = if link.run_id.is_some() { "" } else { ", its task was not sent yet: send it" };
                format!("{title_json} (chat_id {}{suffix})", link.child_chat_id)
            })
            .collect();
        let key_json = aiden_json::to_string(&Value::from(call_key.as_str()));
        lines.push(format!(
            "Your {CHILD_CHATS_TOOL_NAME} start call {key_json} had already started {}.",
            chats.join(", ")
        ));
    }
    if lines.is_empty() {
        return None;
    }
    lines.push(format!("Do not start these again: use {CHILD_CHATS_TOOL_NAME} list or wait to follow them."));
    Some(lines.join(" "))
}
