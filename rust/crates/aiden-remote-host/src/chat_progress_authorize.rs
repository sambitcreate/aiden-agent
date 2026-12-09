//! `main/services/aiden-remote-chat-progress-authorize.ts`: per-read authority for the progress
//! surfaces (tasks, agents and app controls).
//!
//! Every read revalidates the current device grant and the retained chat/Bot ownership, inside the
//! device's synchronous revocation fence, and fences a durable lookup of the chat's latest
//! generation so an idle read observes an inactive renderer's work without reading the whole
//! transcript again.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_proto::{Capability, ErrorCode};
use indexmap::IndexMap;

use crate::error::{HostError, HostResult};
use crate::progress_events::{ActiveProgress, ChatProgressEvents};
use crate::util::BoxFut;

/// `ASSISTANT_WORKSPACE_ID`.
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";
/// `DEFAULT_CHAT_WORKSPACE_ID`.
pub const DEFAULT_CHAT_WORKSPACE_ID: &str = "default";

/// The progress capabilities an authorizer may be asked to check.
pub const PROGRESS_AUTHORIZE_CAPABILITIES: [Capability; 6] = [
    Capability::TasksRead,
    Capability::AgentsRead,
    Capability::AgentsControlV1,
    Capability::AgentsQuestionsV1,
    Capability::AgentsWorkflowResumeV1,
    Capability::AppControlsRead,
];

/// A paired device as the authorizer reads it (`ChatProgressAuthorizeDevice`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgressAuthorizeDevice {
    /// Device id.
    pub id: String,
    /// Set once the device was revoked.
    pub revoked_at: Option<f64>,
    /// Its negotiated grants.
    pub capabilities: Vec<Capability>,
    /// Whether it negotiated the progress capability set at all.
    pub accepts_progress_capabilities: bool,
}

/// The fields of a chat record the authorizer classifies (`ChatMeta`/`ChatSurfaceInput`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgressChatMeta {
    /// Chat id.
    pub id: String,
    /// Its persisted workspace.
    pub workspace_id: Option<String>,
    /// Set for a Bot chat.
    pub bot_id: Option<String>,
    /// Set for a feature-owned chat (any present owner hides it).
    pub owner: Option<Value>,
    /// A throwaway chat.
    pub ephemeral: bool,
    /// When the record last changed (epoch ms).
    pub updated_at: f64,
}

/// `ChatSurface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSurface {
    /// An ordinary user chat.
    Regular,
    /// The Assistant workspace.
    Assistant,
    /// A Bot chat.
    Bot,
    /// A chat another feature owns.
    Feature,
    /// A throwaway chat.
    Ephemeral,
}

/// `persistedChatWorkspaceId(workspaceId)`.
pub fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> &str {
    workspace_id.unwrap_or(DEFAULT_CHAT_WORKSPACE_ID)
}

/// `chatSurface(input)`.
pub fn chat_surface(meta: &ProgressChatMeta) -> ChatSurface {
    if meta.owner.is_some() {
        return ChatSurface::Feature;
    }
    if meta.bot_id.is_some() {
        return ChatSurface::Bot;
    }
    if persisted_chat_workspace_id(meta.workspace_id.as_deref()) == ASSISTANT_WORKSPACE_ID {
        return ChatSurface::Assistant;
    }
    if meta.ephemeral {
        return ChatSurface::Ephemeral;
    }
    ChatSurface::Regular
}

/// The release of one held revocation fence.
pub type ReleaseAuthorization = Box<dyn FnOnce() + Send>;

/// `acquireDeviceAuthorization(deviceId)`: held for one read; throws once the device was revoked.
pub type AcquireAuthorization = Arc<dyn Fn(&str) -> HostResult<ReleaseAuthorization> + Send + Sync>;

/// The authorized chat a progress read runs on (`ChatProgressAuthorizedChat`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthorizedProgressChat {
    /// Chat id.
    pub id: String,
    /// The latest durable generation, when the chat's transcript names one.
    pub latest_generation_id: Option<String>,
}

/// `device(deviceId)`'s lookup.
pub type DeviceLookup = Arc<dyn Fn(&str) -> BoxFut<'static, HostResult<Option<ProgressAuthorizeDevice>>> + Send + Sync>;

/// The services one authorizer reads through (`ChatProgressAuthorizePorts`).
#[derive(Clone)]
pub struct ChatProgressAuthorizePorts {
    /// The revocation fence.
    pub acquire_device_authorization: AcquireAuthorization,
    /// The current device record.
    pub device: DeviceLookup,
    /// Every chat record (`chatMetadata()`).
    pub chat_metadata: Arc<dyn Fn() -> BoxFut<'static, HostResult<Vec<ProgressChatMeta>>> + Send + Sync>,
    /// One chat's transcript (`readChat(chatId)`).
    pub read_chat: Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Option<Value>>> + Send + Sync>,
    /// `authorizeRetainedBotChat({ deviceId, chatId, botId, access: "read" })`.
    pub authorize_retained_bot_chat:
        Arc<dyn Fn(String, String, String) -> BoxFut<'static, HostResult<bool>> + Send + Sync>,
    /// The chat invalidations.
    pub events: Arc<ChatProgressEvents>,
}

#[derive(Debug, Clone)]
struct LatestGeneration {
    updated_at: f64,
    generation_id: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn revoked() -> HostError {
    HostError::service(ErrorCode::CredentialRevoked, "This device is no longer paired.", 403)
}

fn denied() -> HostError {
    HostError::service(ErrorCode::CapabilityDenied, "Progress access is unavailable.", 403)
}

fn unavailable() -> HostError {
    HostError::service(ErrorCode::NotFound, "This chat is unavailable.", 404)
}

/// `createChatProgressAuthorizer(ports)`.
pub struct ChatProgressAuthorizer {
    ports: ChatProgressAuthorizePorts,
    latest_generations: Mutex<IndexMap<String, LatestGeneration>>,
}

impl std::fmt::Debug for ChatProgressAuthorizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatProgressAuthorizer").finish_non_exhaustive()
    }
}

impl ChatProgressAuthorizer {
    /// A new authorizer over `ports`.
    pub fn new(ports: ChatProgressAuthorizePorts) -> Self {
        Self { ports, latest_generations: Mutex::default() }
    }

    /// The chat invalidations (the progress service reads their revisions).
    pub fn events(&self) -> &Arc<ChatProgressEvents> {
        &self.ports.events
    }

    /// Whether a generation is live for the chat (`events.current(chatId) != undefined`).
    pub fn current_generation(&self, chat_id: &str) -> Option<ActiveProgress> {
        self.ports.events.current(chat_id)
    }

    /// `authorize(deviceId, chatId, capability)`.
    pub async fn authorize(
        &self,
        device_id: &str,
        chat_id: &str,
        capability: Capability,
    ) -> HostResult<AuthorizedProgressChat> {
        let release = (self.ports.acquire_device_authorization)(device_id)?;
        self.authorize_without_fence(release, device_id, chat_id, capability).await
    }

    async fn authorize_without_fence(
        &self,
        release: ReleaseAuthorization,
        device_id: &str,
        chat_id: &str,
        capability: Capability,
    ) -> HostResult<AuthorizedProgressChat> {
        let result = async {
            let device = (self.ports.device)(device_id).await?;
            let Some(device) = device else { return Err(revoked()) };
            if device.revoked_at.is_some() {
                return Err(revoked());
            }
            if !device.accepts_progress_capabilities || !has_required_grants(&device, capability) {
                return Err(denied());
            }
            let metadata = (self.ports.chat_metadata)().await?;
            let Some(metadata) = metadata.into_iter().find(|entry| entry.id == chat_id) else {
                return Err(unavailable());
            };
            let surface = chat_surface(&metadata);
            // The Assistant workspace stays refused even for a Bot-tagged record.
            if !matches!(surface, ChatSurface::Regular | ChatSurface::Bot)
                || persisted_chat_workspace_id(metadata.workspace_id.as_deref()) == ASSISTANT_WORKSPACE_ID
            {
                return Err(unavailable());
            }
            if matches!(
                capability,
                Capability::AppControlsRead
                    | Capability::AgentsControlV1
                    | Capability::AgentsQuestionsV1
                    | Capability::AgentsWorkflowResumeV1
            ) && metadata.bot_id.is_some()
            {
                return Err(unavailable());
            }
            if let Some(bot_id) = metadata.bot_id.clone() {
                if !device.capabilities.contains(&Capability::BotRead) {
                    return Err(unavailable());
                }
                let retained =
                    (self.ports.authorize_retained_bot_chat)(device_id.to_owned(), chat_id.to_owned(), bot_id).await?;
                if !retained {
                    return Err(unavailable());
                }
            }
            // Reading the ordinary chat service can wait for an inactive renderer's generation to
            // finish. Progress must observe that generation immediately, without reading its whole
            // transcript.
            let mut latest = lock(&self.latest_generations).get(chat_id).cloned();
            if self.ports.events.current(chat_id).is_none()
                && latest.as_ref().map(|cached| cached.updated_at) != Some(metadata.updated_at)
            {
                let read_revision = self.ports.events.revision(chat_id);
                let chat = (self.ports.read_chat)(chat_id.to_owned()).await?;
                let Some(chat) = chat else { return Err(unavailable()) };
                // Discard an idle read if a generation began or settled while it was pending. The
                // projection's revision fence retries it.
                if read_revision == self.ports.events.revision(chat_id) && self.ports.events.current(chat_id).is_none()
                {
                    let cached =
                        LatestGeneration { updated_at: metadata.updated_at, generation_id: latest_generation(&chat) };
                    let mut cache = lock(&self.latest_generations);
                    if cache.len() >= 128
                        && let Some(first) = cache.keys().next().cloned()
                    {
                        cache.shift_remove(&first);
                    }
                    cache.insert(chat_id.to_owned(), cached.clone());
                    latest = Some(cached);
                }
            }
            // Recheck revocation after the asynchronous reads: acquire throws if the device was
            // blocked while metadata or the transcript read was pending.
            (self.ports.acquire_device_authorization)(device_id)?();
            Ok(AuthorizedProgressChat {
                id: chat_id.to_owned(),
                latest_generation_id: latest.and_then(|cached| cached.generation_id),
            })
        }
        .await;
        release();
        result
    }
}

fn has_required_grants(device: &ProgressAuthorizeDevice, capability: Capability) -> bool {
    let has = |needed: Capability| device.capabilities.contains(&needed);
    match capability {
        Capability::AgentsWorkflowResumeV1 => {
            has(Capability::ChatRead)
                && has(Capability::ChatWrite)
                && has(Capability::AgentsRead)
                && has(Capability::AgentsWorkflowsV1)
                && has(Capability::AgentsWorkflowResumeV1)
        }
        Capability::AgentsControlV1 | Capability::AgentsQuestionsV1 => {
            has(Capability::ChatRead) && has(Capability::ChatWrite) && has(Capability::AgentsRead) && has(capability)
        }
        other => has(Capability::ChatRead) && has(other),
    }
}

/// The newest assistant message's timeline generation id (`latestGenerationId`).
fn latest_generation(chat: &Value) -> Option<String> {
    let messages = chat.get("messages")?.as_array()?;
    messages.iter().rev().find_map(|message| {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            return None;
        }
        message.get("timeline")?.as_object()?.get("generationId")?.as_str().map(str::to_owned)
    })
}

/// `chatMetadata()`'s record shape from a stored chat object.
pub fn progress_chat_meta(chat: &Object) -> ProgressChatMeta {
    ProgressChatMeta {
        id: chat.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
        workspace_id: chat.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
        bot_id: chat.get("botId").and_then(Value::as_str).map(str::to_owned),
        owner: chat.get("owner").cloned(),
        ephemeral: chat.get("ephemeral").and_then(Value::as_bool).unwrap_or(false),
        updated_at: chat.get("updatedAt").and_then(Value::as_f64).unwrap_or_default(),
    }
}
