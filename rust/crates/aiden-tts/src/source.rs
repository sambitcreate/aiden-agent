//! Canonical latest-response selection and revalidation for read aloud (`main/services/tts/source.ts`).

use crate::settings::TtsSourceRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SOURCE_POLICY_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtsStoredMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub provider_failure: bool,
    pub timeline_status: Option<String>,
    pub pi_stop_reason: Option<String>,
}

impl TtsStoredMessage {
    pub fn user(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { id: id.into(), role: "user".to_owned(), content: content.into(), ..Self::default() }
    }

    pub fn assistant(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { id: id.into(), role: "assistant".to_owned(), content: content.into(), ..Self::default() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtsStoredChat {
    pub messages: Vec<TtsStoredMessage>,
}

pub trait TtsSourceDeps: Send + Sync {
    fn get_chat(&self, chat_id: &str) -> Option<TtsStoredChat>;
    fn is_chat_busy(&self, chat_id: &str) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsSourceIneligibilityReason {
    Ok,
    ChatMissing,
    Busy,
    NoResponse,
    Failed,
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsLatestSourceProjection {
    pub source: Option<TtsSourceRef>,
    pub reason: TtsSourceIneligibilityReason,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TtsSourceError {
    #[error("tts_source_chat_missing")]
    ChatMissing,
    #[error("tts_source_busy")]
    Busy,
    #[error("tts_source_changed")]
    Changed,
    #[error("tts_source_failed")]
    Failed,
}

pub fn compute_tts_source_revision(
    chat_id: &str,
    message_id: &str,
    content: &str,
    provider_failure: bool,
    policy_version: u32,
) -> String {
    let mut hasher = Sha256::new();
    let payload =
        format!("{chat_id}\0{message_id}\0{}\0{policy_version}\0{content}", if provider_failure { "1" } else { "0" });
    hasher.update(payload.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        if write!(&mut hex, "{byte:02x}").is_err() {
            break;
        }
    }
    hex
}

fn has_incomplete_evidence(message: &TtsStoredMessage) -> bool {
    if message.provider_failure {
        return true;
    }
    if let Some(status) = message.timeline_status.as_deref()
        && status != "completed"
    {
        return true;
    }
    matches!(message.pi_stop_reason.as_deref(), Some("error" | "aborted" | "length"))
}

fn latest_assistant_after_last_user(messages: &[TtsStoredMessage]) -> Option<&TtsStoredMessage> {
    let last_user_idx = messages.iter().rposition(|m| m.role == "user");
    let start = match last_user_idx {
        Some(idx) => idx + 1,
        None => 0,
    };
    messages[start..].iter().rev().find(|m| m.role == "assistant")
}

pub fn resolve_latest_tts_source(deps: &dyn TtsSourceDeps, chat_id: &str) -> TtsLatestSourceProjection {
    let Some(chat) = deps.get_chat(chat_id) else {
        return TtsLatestSourceProjection { source: None, reason: TtsSourceIneligibilityReason::ChatMissing };
    };
    if deps.is_chat_busy(chat_id) {
        return TtsLatestSourceProjection { source: None, reason: TtsSourceIneligibilityReason::Busy };
    }
    let Some(candidate) = latest_assistant_after_last_user(&chat.messages) else {
        return TtsLatestSourceProjection { source: None, reason: TtsSourceIneligibilityReason::NoResponse };
    };
    if has_incomplete_evidence(candidate) {
        return TtsLatestSourceProjection { source: None, reason: TtsSourceIneligibilityReason::Failed };
    }
    if candidate.content.trim().is_empty() {
        return TtsLatestSourceProjection { source: None, reason: TtsSourceIneligibilityReason::Empty };
    }
    let revision =
        compute_tts_source_revision(chat_id, &candidate.id, &candidate.content, false, SOURCE_POLICY_VERSION);
    TtsLatestSourceProjection {
        source: Some(TtsSourceRef {
            chat_id: chat_id.to_owned(),
            message_id: candidate.id.clone(),
            source_revision: revision,
        }),
        reason: TtsSourceIneligibilityReason::Ok,
    }
}

pub fn revalidate_tts_source(deps: &dyn TtsSourceDeps, source: &TtsSourceRef) -> Result<String, TtsSourceError> {
    let Some(chat) = deps.get_chat(&source.chat_id) else {
        return Err(TtsSourceError::ChatMissing);
    };
    if deps.is_chat_busy(&source.chat_id) {
        return Err(TtsSourceError::Busy);
    }
    let Some(message) = latest_assistant_after_last_user(&chat.messages) else {
        return Err(TtsSourceError::Changed);
    };
    if message.id != source.message_id {
        return Err(TtsSourceError::Changed);
    }
    if has_incomplete_evidence(message) {
        return Err(TtsSourceError::Failed);
    }
    let expected = compute_tts_source_revision(
        &source.chat_id,
        &source.message_id,
        &message.content,
        false,
        SOURCE_POLICY_VERSION,
    );
    if expected != source.source_revision {
        return Err(TtsSourceError::Changed);
    }
    Ok(message.content.clone())
}
