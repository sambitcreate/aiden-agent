//! Telegram headless turn injection shim.
//! Port of `main/services/telegram/telegram-turn.ts`.

use aiden_core::{Clock, SystemClock};
use aiden_schedule::guard::{ProviderBindingInput, scheduled_provider_fingerprint};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::profile_config::telegram_bot_notice_audience_id;
use crate::queue::{TelegramAttachment, TelegramBotBindingSnapshot, TelegramSkillInvocation};

/// Workspace resolution captured when a Telegram prompt is accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramWorkspaceResolution {
    Assistant,
    Project { workspace_id: String },
    Stale,
}

/// Terminal event emitted by the generation owner (`chat:done` or `chat:error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramTurnTerminal {
    Done { stream_id: String, content: String },
    Error { stream_id: String, message: String, content: Option<String> },
}

/// Event delivered to [`TelegramBackgroundOwner::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramOwnerEvent {
    Delta(String),
    Done { stream_id: String, content: String },
    Error { stream_id: String, message: String, content: Option<String> },
    Other { channel: String, payload: serde_json::Value },
}

/// Observer callback for Telegram owner events.
pub type TelegramTurnObserver = Arc<dyn Fn(&TelegramOwnerEvent) + Send + Sync>;
/// Stream metadata callback for active Telegram turns.
pub type TelegramStreamCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Synthetic `ChatGenerationOwner` for headless Telegram turns.
#[derive(Clone)]
pub struct TelegramBackgroundOwner {
    document_id: String,
    destroyed: Arc<AtomicBool>,
    deltas: Arc<Mutex<Vec<String>>>,
    terminal_tx: Arc<Mutex<Option<oneshot::Sender<TelegramTurnTerminal>>>>,
    observer: Option<TelegramTurnObserver>,
}

impl TelegramBackgroundOwner {
    pub fn new(
        stream_id: &str,
        observer: Option<TelegramTurnObserver>,
    ) -> (Self, oneshot::Receiver<TelegramTurnTerminal>) {
        let (tx, rx) = oneshot::channel();
        let owner = Self {
            document_id: format!("telegram:{stream_id}"),
            destroyed: Arc::new(AtomicBool::new(false)),
            deltas: Arc::new(Mutex::new(Vec::new())),
            terminal_tx: Arc::new(Mutex::new(Some(tx))),
            observer,
        };
        (owner, rx)
    }

    pub fn document_id(&self) -> &str {
        &self.document_id
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    pub fn destroy(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
    }

    pub fn deltas(&self) -> Vec<String> {
        self.deltas.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn send(&self, event: TelegramOwnerEvent) -> Result<(), String> {
        if self.is_destroyed() {
            return Err("The Telegram generation is no longer active.".to_owned());
        }
        match &event {
            TelegramOwnerEvent::Delta(delta) => {
                if !delta.is_empty() {
                    self.deltas.lock().unwrap_or_else(|e| e.into_inner()).push(delta.clone());
                }
            }
            TelegramOwnerEvent::Done { stream_id, content } => {
                if let Some(tx) = self.terminal_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ignored =
                        tx.send(TelegramTurnTerminal::Done { stream_id: stream_id.clone(), content: content.clone() });
                }
            }
            TelegramOwnerEvent::Error { stream_id, message, content } => {
                if let Some(tx) = self.terminal_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ignored = tx.send(TelegramTurnTerminal::Error {
                        stream_id: stream_id.clone(),
                        message: message.clone(),
                        content: content.clone(),
                    });
                }
            }
            TelegramOwnerEvent::Other { .. } => {}
        }
        if let Some(ref obs) = self.observer {
            obs(&event);
        }
        Ok(())
    }
}

/// Turn lease returned by `TelegramLlmClient::begin_chat_turn`.
pub trait ChatTurnLease: Send + Sync {
    fn release(&self);
    fn settle_async_work(&self);
}

/// Provider metadata used to compute the provider fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramStoredProviderRef {
    pub id: String,
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub needs_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_builtin: Option<bool>,
}

/// Resolved provider + model for a Telegram turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTelegramProvider {
    pub provider_id: String,
    pub model: String,
    pub provider: TelegramStoredProviderRef,
}

/// The same fingerprint scheduled runs pin, so a connection edited between the
/// choice and the request is caught by the one shared check.
fn provider_fingerprint(provider: &TelegramStoredProviderRef) -> String {
    scheduled_provider_fingerprint(&ProviderBindingInput {
        id: &provider.id,
        kind: &provider.kind,
        label: &provider.label,
        base_url: provider.base_url.as_deref().unwrap_or_default(),
        needs_key: provider.needs_key,
        deployment: provider.deployment.as_deref(),
        is_builtin: provider.is_builtin == Some(true),
    })
}

/// Releases the chat even when the turn's future is dropped half way.
struct TurnGuard {
    lease: Box<dyn ChatTurnLease>,
    owner: TelegramBackgroundOwner,
    settled: bool,
}

impl TurnGuard {
    fn settle_async_work(&mut self) {
        if !self.settled {
            self.settled = true;
            self.lease.settle_async_work();
        }
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.settle_async_work();
        self.lease.release();
        self.owner.destroy();
    }
}

fn unsuccessful(error: impl Into<String>) -> TelegramTurnResult {
    TelegramTurnResult { content: String::new(), error: Some(error.into()), ok: false }
}

/// Parameters passed to `TelegramLlmClient::start`.
#[derive(Debug, Clone)]
pub struct TelegramLlmStartParams {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub mode: Option<String>,
    pub thinking_level: Option<String>,
    pub user_content: String,
    pub attachments: Vec<TelegramAttachment>,
}

/// Policy options passed to `TelegramLlmClient::start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramLlmStartOptions {
    pub permission: String,
    pub allow_computer_use: bool,
    pub allow_subagents: bool,
    pub allow_mcp_tools: bool,
    pub interaction_surface: String,
    pub usage_source: String,
    pub turn_id: String,
    pub bot_audience_id: Option<String>,
    pub provider_fingerprint: String,
    pub telegram_skill_invocation: Option<TelegramSkillInvocation>,
}

/// Minimal LLM client surface required by [`send_telegram_turn`].
#[async_trait]
pub trait TelegramLlmClient: Send + Sync {
    fn begin_chat_turn(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Option<Box<dyn ChatTurnLease>>;

    async fn start(
        &self,
        stream_id: &str,
        params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        options: TelegramLlmStartOptions,
    ) -> Result<bool, String>;

    fn is_chat_busy(&self, chat_id: &str) -> bool;
    async fn wait_for_chat_idle(&self, chat_id: &str) -> bool;
    async fn cancel_chat(&self, _chat_id: &str) {}
}

/// Chat record metadata returned by [`TelegramChatStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramChatRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub title: String,
    pub updated_at: i64,
}

/// Input to `TelegramChatStore::create`.
#[derive(Debug, Clone)]
pub struct CreateTelegramChatInput {
    pub id: String,
    pub title: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
}

/// Minimal chat store surface required by [`ensure_telegram_chat`] and [`send_telegram_turn`].
#[async_trait]
pub trait TelegramChatStore: Send + Sync {
    async fn create(&self, input: CreateTelegramChatInput) -> Result<TelegramChatRecord, String>;
    async fn get(&self, id: &str) -> Result<Option<TelegramChatRecord>, String>;
    async fn append_message(
        &self,
        id: &str,
        role: &str,
        content: &str,
        attachments: &[TelegramAttachment],
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<TelegramChatRecord, String>;
}

/// Bot turn authority preflight request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotTurnAuthorityPreflightInput {
    pub audience_id: String,
    pub bot_id: String,
    pub chat_id: String,
    pub provider_id: String,
    pub model: String,
}

/// Dependencies for [`ensure_telegram_chat`] and [`send_telegram_turn`].
#[async_trait]
pub trait TelegramTurnDeps: Send + Sync {
    fn llm_client(&self) -> &dyn TelegramLlmClient;
    fn chat_store(&self) -> &dyn TelegramChatStore;

    async fn resolve_provider(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<Option<ResolvedTelegramProvider>, String>;

    async fn resolve_thinking_level(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn broadcast_metadata(&self, chat: &TelegramChatRecord);

    /// Resolve the selection captured when the Telegram prompt was accepted.
    async fn resolve_workspace(&self, workspace_id: Option<&str>) -> Result<TelegramWorkspaceResolution, String>;

    async fn preflight_bot_turn_authority(&self, _input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        Err("Bot turn authority is unavailable.".to_owned())
    }
}

/// Options for [`send_telegram_turn`].
#[derive(Default)]
pub struct SendTelegramTurnOptions {
    pub binding: Option<TelegramBotBindingSnapshot>,
    pub skill_invocation: Option<TelegramSkillInvocation>,
    pub cancel: Option<CancellationToken>,
    pub observer: Option<TelegramTurnObserver>,
    pub on_stream: Option<TelegramStreamCallback>,
}

/// Outcome of a Telegram headless turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramTurnResult {
    pub content: String,
    pub error: Option<String>,
    pub ok: bool,
}

static TURN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn base36(mut value: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().map(|digit| char::from(*digit)).collect()
}

fn next_telegram_stream_id() -> String {
    let sequence = TURN_SEQUENCE.fetch_add(1, Ordering::SeqCst) + 1;
    let now = u64::try_from(SystemClock::new().now_ms()).unwrap_or_default();
    format!("telegram-{}-{}", base36(now), base36(sequence))
}

/// Persistent chat id for a Telegram owner and optional project workspace / profile.
pub fn telegram_chat_id(owner_user_id: i64, workspace_id: Option<&str>, profile: Option<&str>) -> String {
    let prefix = match profile {
        Some(p) if !p.is_empty() && p != "default" => format!("{p}-"),
        _ => String::new(),
    };
    match workspace_id.filter(|w| !w.is_empty()) {
        Some(ws) => format!("telegram-{prefix}{owner_user_id}-{ws}"),
        None => format!("telegram-{prefix}{owner_user_id}"),
    }
}

/// Ensure the persistent backing chat exists for a Telegram owner (or Bot binding).
#[allow(clippy::too_many_arguments)]
pub async fn ensure_telegram_chat(
    deps: &dyn TelegramTurnDeps,
    owner_user_id: i64,
    title: &str,
    provider_id: Option<&str>,
    model: Option<&str>,
    workspace_id: Option<&str>,
    profile: Option<&str>,
    binding: Option<&TelegramBotBindingSnapshot>,
) -> Result<String, String> {
    let chat_id = binding
        .map(|b| b.backing_chat_id.clone())
        .unwrap_or_else(|| telegram_chat_id(owner_user_id, workspace_id, profile));

    if let Some(existing) = deps.chat_store().get(&chat_id).await? {
        if let Some(b) = binding
            && (existing.bot_id.as_deref() != Some(b.bot_id.as_str())
                || existing.workspace_id.as_deref() != Some(b.backing_workspace_id.as_str())
                || workspace_id != Some(b.backing_workspace_id.as_str()))
        {
            return Err("The Telegram backing chat belongs to a different bot or workspace binding.".to_owned());
        }
        deps.broadcast_metadata(&existing);
        return Ok(chat_id);
    }

    let created = deps
        .chat_store()
        .create(CreateTelegramChatInput {
            id: chat_id.clone(),
            title: title.to_owned(),
            workspace_id: workspace_id.map(str::to_owned),
            bot_id: binding.map(|b| b.bot_id.clone()),
            provider_id: provider_id.map(str::to_owned),
            model: model.map(str::to_owned),
        })
        .await?;
    deps.broadcast_metadata(&created);
    Ok(chat_id)
}

/// Inject a Telegram-originated prompt as a headless Aiden turn.
pub async fn send_telegram_turn(
    deps: &dyn TelegramTurnDeps,
    chat_id: &str,
    content: &str,
    workspace: Option<TelegramWorkspaceResolution>,
    attachments: &[TelegramAttachment],
    options: SendTelegramTurnOptions,
) -> Result<TelegramTurnResult, String> {
    let resolved_workspace = match workspace {
        Some(w) => w,
        None => deps.resolve_workspace(None).await?,
    };
    if resolved_workspace == TelegramWorkspaceResolution::Stale {
        return Ok(unsuccessful(
            "The Telegram workspace is no longer available. Choose a folder workspace in Aiden Settings.",
        ));
    }
    let workspace_id = match resolved_workspace {
        TelegramWorkspaceResolution::Project { workspace_id } => Some(workspace_id),
        TelegramWorkspaceResolution::Assistant | TelegramWorkspaceResolution::Stale => None,
    };

    let authoritative_bot_chat = if let Some(ref binding) = options.binding {
        let chat = deps.chat_store().get(chat_id).await?;
        let valid = chat.as_ref().is_some_and(|c| {
            c.id == binding.backing_chat_id
                && c.bot_id.as_deref() == Some(binding.bot_id.as_str())
                && c.workspace_id.as_deref() == Some(binding.backing_workspace_id.as_str())
                && workspace_id.as_deref() == Some(binding.backing_workspace_id.as_str())
                && c.provider_id.as_deref().is_some_and(|p| !p.is_empty())
                && c.model.as_deref().is_some_and(|m| !m.is_empty())
        });
        if !valid {
            return Err("This Bot's Telegram conversation no longer has its exact saved AI connection.".to_owned());
        }
        chat
    } else {
        None
    };

    let provider = deps
        .resolve_provider(
            authoritative_bot_chat.as_ref().and_then(|c| c.provider_id.as_deref()),
            authoritative_bot_chat.as_ref().and_then(|c| c.model.as_deref()),
        )
        .await?;
    let Some(provider) = provider else {
        return Ok(unsuccessful(
            "No Telegram provider or model is available. Choose one in Aiden → Settings → Connections → Telegram.",
        ));
    };

    if let Some(ref bot_chat) = authoritative_bot_chat
        && (Some(provider.provider_id.as_str()) != bot_chat.provider_id.as_deref()
            || Some(provider.model.as_str()) != bot_chat.model.as_deref())
    {
        return Err("This Bot's saved AI connection no longer resolves exactly.".to_owned());
    }

    if let Some(ref binding) = options.binding {
        let audience_id = telegram_bot_notice_audience_id(&binding.profile, binding.owner_user_id)?;
        deps.preflight_bot_turn_authority(BotTurnAuthorityPreflightInput {
            audience_id,
            bot_id: binding.bot_id.clone(),
            chat_id: chat_id.to_owned(),
            provider_id: provider.provider_id.clone(),
            model: provider.model.clone(),
        })
        .await?;
    }

    let stream_id = next_telegram_stream_id();
    let thinking_level = deps.resolve_thinking_level().await?;
    if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return Ok(unsuccessful("The Telegram turn was stopped before it started."));
    }

    let (owner, terminal_rx) = TelegramBackgroundOwner::new(&stream_id, options.observer);
    let Some(lease) = deps.llm_client().begin_chat_turn(chat_id, &stream_id, owner.document_id()) else {
        return Ok(unsuccessful("The Telegram chat already has a turn in progress."));
    };
    let mut turn = TurnGuard { lease, owner: owner.clone(), settled: false };
    if let Some(ref on_stream) = options.on_stream {
        on_stream(&stream_id, owner.document_id());
    }

    let appended = deps
        .chat_store()
        .append_message(chat_id, "user", content, attachments, Some(&provider.provider_id), Some(&provider.model))
        .await;
    turn.settle_async_work();
    appended?;

    if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return Ok(unsuccessful("The Telegram turn was stopped before it started."));
    }

    // Bot-bound turns use the normal mode. Unbound Telegram keeps the unattended/automation contract.
    let mode = match (&options.binding, &workspace_id) {
        (Some(_), _) => None,
        (None, Some(_)) => Some("assistant-automation".to_owned()),
        (None, None) => Some("assistant-unattended".to_owned()),
    };
    let bot_audience_id = match &options.binding {
        Some(b) => Some(telegram_bot_notice_audience_id(&b.profile, b.owner_user_id)?),
        None => None,
    };

    let started = deps
        .llm_client()
        .start(
            &stream_id,
            TelegramLlmStartParams {
                chat_id: chat_id.to_owned(),
                workspace_id,
                provider_id: provider.provider_id.clone(),
                model: provider.model.clone(),
                mode,
                thinking_level,
                user_content: content.to_owned(),
                attachments: attachments.to_vec(),
            },
            owner.clone(),
            TelegramLlmStartOptions {
                permission: "full".to_owned(),
                allow_computer_use: false,
                allow_subagents: false,
                allow_mcp_tools: false,
                interaction_surface: "telegram".to_owned(),
                usage_source: "telegram".to_owned(),
                turn_id: stream_id.clone(),
                bot_audience_id,
                provider_fingerprint: provider_fingerprint(&provider.provider),
                telegram_skill_invocation: options.skill_invocation,
            },
        )
        .await?;
    if !started {
        return Ok(unsuccessful("The Telegram generation was cancelled before it started."));
    }

    Ok(match terminal_rx.await {
        Ok(TelegramTurnTerminal::Done { content, .. }) => TelegramTurnResult { content, error: None, ok: true },
        Ok(TelegramTurnTerminal::Error { message, content, .. }) => {
            TelegramTurnResult { content: content.unwrap_or_default(), error: Some(message), ok: false }
        }
        Err(_) => unsuccessful("The Telegram generation ended unexpectedly."),
    })
}
