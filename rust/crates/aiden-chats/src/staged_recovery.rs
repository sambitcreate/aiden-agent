//! port-of: main/services/staged-artifact-startup-recovery.test.ts

//! Startup recovery of staged artifacts (`main/services/staged-artifact-startup-recovery.ts`).
//!
//! A turn interrupted between staging an artifact and committing its message leaves a durable
//! record. Recovery appends one assistant message marked interrupted, so the chat can continue.
//! Never throws.

use aiden_json::{Object, Value};

/// What one chat offers to recovery (`RecoveredArtifactBase`).
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredArtifact {
    /// The chat the artifact belongs to.
    pub chat_id: String,
    /// When it was staged.
    pub created_at: f64,
    /// The model that produced it.
    pub model: Option<String>,
    /// The recovered extra fields (`attachments`, `htmlArtifacts`, ...); recovery copies only the
    /// one under the caller's payload key.
    pub payloads: Object,
}

/// The staging-store surface startup recovery needs (`StagedArtifactRecoveryStore`).
pub trait StagedArtifactRecoveryStore {
    /// `pendingChatIds()`.
    fn pending_chat_ids(&self) -> Result<Vec<String>, String>;
    /// `recover(chats, append)`.
    fn recover(
        &self,
        chats: &[Value],
        append: &mut dyn FnMut(RecoveredArtifact) -> Result<(), String>,
    ) -> Result<(), String>;
}

/// Which field of the recovered record becomes the message's artifact list.
pub struct StagedArtifactStartupRecovery<'a> {
    /// False when the store's staging file is unusable; recovery is then skipped.
    pub available: bool,
    /// The staging store.
    pub store: &'a dyn StagedArtifactRecoveryStore,
    /// `payloadKey`.
    pub payload_key: &'a str,
    /// `loadChat(chatId)`: the stored chat, as recovery hands it to the store.
    pub load_chat: &'a dyn Fn(&str) -> Result<Option<Value>, String>,
    /// `appendMessage(chatId, message)`.
    pub append_message: &'a mut dyn FnMut(&str, Value) -> Result<(), String>,
    /// `onError(error)`.
    pub on_error: &'a mut dyn FnMut(String),
}

/// The assistant message appended for a recovered artifact, marked interrupted.
pub fn interrupted_artifact_message(payload_key: &str, recovered: &RecoveredArtifact) -> Value {
    let mut message = Object::new();
    message.insert("role".to_owned(), Value::from("assistant"));
    message.insert("content".to_owned(), Value::from(""));
    let payload = recovered.payloads.get(payload_key).cloned().unwrap_or(Value::Null);
    message.insert(payload_key.to_owned(), payload);
    message.insert("createdAt".to_owned(), Value::from(recovered.created_at));
    if let Some(model) = &recovered.model {
        message.insert("model".to_owned(), Value::from(model.as_str()));
    }
    message.insert(
        "providerFailure".to_owned(),
        Value::Object(Object::from_iter([
            ("version".to_owned(), Value::from(1.0)),
            ("category".to_owned(), Value::from("interrupted")),
            ("attempts".to_owned(), Value::from(1.0)),
            ("retryExhausted".to_owned(), Value::Bool(false)),
        ])),
    );
    Value::Object(message)
}

/// `recoverStagedArtifactsAtStartup(recovery)`.
pub fn recover_staged_artifacts_at_startup(recovery: &mut StagedArtifactStartupRecovery<'_>) {
    if !recovery.available {
        return;
    }
    let outcome = (|| -> Result<(), String> {
        let ids = recovery.store.pending_chat_ids()?;
        let mut chats: Vec<Value> = Vec::new();
        for id in ids {
            if let Some(chat) = (recovery.load_chat)(&id)? {
                chats.push(chat);
            }
        }
        let payload_key = recovery.payload_key;
        let append_message = &mut recovery.append_message;
        let mut append = |recovered: RecoveredArtifact| {
            let message = interrupted_artifact_message(payload_key, &recovered);
            (append_message)(&recovered.chat_id, message)
        };
        recovery.store.recover(&chats, &mut append)
    })();
    if let Err(error) = outcome {
        (recovery.on_error)(error);
    }
}
