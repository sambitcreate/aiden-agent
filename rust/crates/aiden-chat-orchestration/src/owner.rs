//! `main/services/chat-generation-owner.ts`: the paired-device generation owner.
//!
//! A remote owner keeps authority over its generation across socket and SSE subscriber
//! disconnects; only an explicit [`RemoteGenerationOwnerController::invalidate`] revokes it.
//! Its document id never contains the device id: both identities are hashed.

use std::sync::{Arc, Mutex, MutexGuard};

/// `boundedRemoteIdentity`'s failure: `Invalid remote <label>.`
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Invalid remote {0}.")]
pub struct InvalidRemoteIdentity(pub &'static str);

/// `send` on an invalidated owner, or the publisher's own failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteSendError {
    /// `The remote generation owner is no longer active.`
    #[error("The remote generation owner is no longer active.")]
    Inactive,
    /// The publisher refused the event (for example, its subscriber disconnected).
    #[error("{0}")]
    Publish(String),
}

fn bounded_remote_identity(value: &str, label: &'static str) -> Result<(), InvalidRemoteIdentity> {
    let chars = aiden_core::utf16_len(value);
    if chars == 0 || chars > 128 || value.len() > 512 { Err(InvalidRemoteIdentity(label)) } else { Ok(()) }
}

/// Unpadded base64url, as Node's `digest("base64url")`.
pub(crate) fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let sextets = [(n >> 18) & 63, (n >> 12) & 63, (n >> 6) & 63, n & 63];
        for sextet in sextets.iter().take(chunk.len() + 1) {
            out.push(char::from(ALPHABET[*sextet as usize]));
        }
    }
    out
}

fn identity_digest(value: &str) -> String {
    base64url(&aiden_fs::sha256::sha256(value.as_bytes()))
}

/// `remoteDeviceDocumentPrefix(deviceId)`: what every owner a paired device starts has its
/// document id begin with, so a host can find that device's chats without keeping its id.
pub fn remote_device_document_prefix(device_id: &str) -> Result<String, InvalidRemoteIdentity> {
    bounded_remote_identity(device_id, "device identity")?;
    Ok(format!("remote:{}:", identity_digest(device_id)))
}

type Publisher = Box<dyn Fn(&str, &aiden_json::Value) -> Result<(), String> + Send + Sync>;
type Listener = Box<dyn FnOnce() + Send>;

struct OwnerState {
    invalidated: bool,
    next_listener: u64,
    listeners: Vec<(u64, Listener)>,
}

struct OwnerShared {
    document_id: String,
    publish: Publisher,
    state: Mutex<OwnerState>,
}

fn lock(shared: &OwnerShared) -> MutexGuard<'_, OwnerState> {
    shared.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `ChatGenerationOwner` of kind `remote`. Cheap to clone; clones share authority.
#[derive(Clone)]
pub struct RemoteGenerationOwner(Arc<OwnerShared>);

impl std::fmt::Debug for RemoteGenerationOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteGenerationOwner").field("document_id", &self.0.document_id).finish_non_exhaustive()
    }
}

impl RemoteGenerationOwner {
    /// `owner.kind`: always [`GenerationOwnerKind::Remote`](aiden_generation_core::contracts::GenerationOwnerKind::Remote).
    pub fn kind(&self) -> aiden_generation_core::contracts::GenerationOwnerKind {
        aiden_generation_core::contracts::GenerationOwnerKind::Remote
    }

    /// Converts this remote owner into a [`GenerationOwner`](aiden_generation_core::contracts::GenerationOwner)
    /// bound to its `document_id`.
    pub fn as_generation_owner(&self) -> aiden_generation_core::contracts::GenerationOwner {
        aiden_generation_core::contracts::GenerationOwner {
            kind: aiden_generation_core::contracts::GenerationOwnerKind::Remote,
            id: self.0.document_id.clone(),
        }
    }

    /// `owner.id`: headless owners use zero.
    pub fn id(&self) -> u64 {
        0
    }

    /// `owner.documentId`: the stable turn-admission identity.
    pub fn document_id(&self) -> &str {
        &self.0.document_id
    }

    /// `owner.isDestroyed()`.
    pub fn is_destroyed(&self) -> bool {
        lock(&self.0).invalidated
    }

    /// `owner.send(channel, payload)`: refused once invalidated; a publisher failure (a
    /// disconnected subscriber) is returned without revoking authority.
    pub fn send(&self, channel: &str, payload: &aiden_json::Value) -> Result<(), RemoteSendError> {
        if self.is_destroyed() {
            return Err(RemoteSendError::Inactive);
        }
        (self.0.publish)(channel, payload).map_err(RemoteSendError::Publish)
    }

    /// `owner.onInvalidated(listener)`: runs at once on an invalidated owner. The returned
    /// closure removes the listener; it is idempotent.
    pub fn on_invalidated(&self, listener: impl FnOnce() + Send + 'static) -> impl Fn() + Send + Sync + 'static {
        let mut state = lock(&self.0);
        if state.invalidated {
            drop(state);
            listener();
            return Box::new(|| {}) as Box<dyn Fn() + Send + Sync>;
        }
        let id = state.next_listener;
        state.next_listener += 1;
        state.listeners.push((id, Box::new(listener)));
        drop(state);
        let shared = Arc::downgrade(&self.0);
        Box::new(move || {
            if let Some(shared) = shared.upgrade() {
                lock(&shared).listeners.retain(|(listener, _)| *listener != id);
            }
        })
    }
}

/// `RemoteChatGenerationOwnerController`.
#[derive(Debug)]
pub struct RemoteGenerationOwnerController {
    /// The owner the generation is bound to.
    pub owner: RemoteGenerationOwner,
}

impl RemoteGenerationOwnerController {
    /// Explicit revocation or terminal cleanup; transport disconnect is not revocation. Every
    /// listener runs once, even when an earlier one panics.
    pub fn invalidate(&self) {
        let listeners = {
            let mut state = lock(&self.owner.0);
            if state.invalidated {
                return;
            }
            state.invalidated = true;
            std::mem::take(&mut state.listeners)
        };
        for (_, listener) in listeners {
            // Revocation must notify every listener even if one cleanup fails.
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(listener)));
        }
    }
}

/// `createRemoteChatGenerationOwner({ deviceId, streamId, publish })`. The publisher must
/// target a durable stream journal.
pub fn create_remote_chat_generation_owner(
    device_id: &str,
    stream_id: &str,
    publish: impl Fn(&str, &aiden_json::Value) -> Result<(), String> + Send + Sync + 'static,
) -> Result<RemoteGenerationOwnerController, InvalidRemoteIdentity> {
    let prefix = remote_device_document_prefix(device_id)?;
    bounded_remote_identity(stream_id, "stream identity")?;
    Ok(RemoteGenerationOwnerController {
        owner: RemoteGenerationOwner(Arc::new(OwnerShared {
            document_id: format!("{prefix}{}", identity_digest(stream_id)),
            publish: Box::new(publish),
            state: Mutex::new(OwnerState { invalidated: false, next_listener: 0, listeners: Vec::new() }),
        })),
    })
}
