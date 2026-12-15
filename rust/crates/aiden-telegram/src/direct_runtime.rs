//! Late-bound direct delivery runtime avoids coupling generic tool assembly
//! to the Telegram service graph.
//! Port of `main/services/telegram/telegram-direct-runtime.ts`.

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Profile summary returned by [`TelegramDirectRuntime::list_profiles`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramDirectProfileSummary {
    pub name: String,
    pub has_token: bool,
    pub allowed_user_id: Option<i64>,
}

/// Target thread summary returned by [`TelegramDirectRuntime::list_targets`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramDirectTargetSummary {
    pub thread_id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Thread selector (either a numeric thread id or a target name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TelegramThreadSelector {
    Id(i64),
    Name(String),
}

/// Direct message input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramDirectMessageInput {
    pub profile: Option<String>,
    pub thread: Option<TelegramThreadSelector>,
    pub text: String,
}

/// Direct attachment input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramDirectAttachmentInput {
    pub profile: Option<String>,
    pub thread: Option<TelegramThreadSelector>,
    pub path: String,
    pub caption: Option<String>,
}

/// Direct voice input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramDirectVoiceInput {
    pub profile: Option<String>,
    pub thread: Option<TelegramThreadSelector>,
    pub text: String,
    pub lang: Option<String>,
    pub rate: Option<String>,
}

/// Late-bound direct delivery runtime trait.
#[async_trait]
pub trait TelegramDirectRuntime: Send + Sync {
    async fn list_profiles(&self) -> Result<Vec<TelegramDirectProfileSummary>, String>;
    async fn list_targets(&self, profile: Option<&str>) -> Result<Vec<TelegramDirectTargetSummary>, String>;
    async fn send_direct_message(&self, input: TelegramDirectMessageInput) -> Result<Value, String>;
    async fn send_direct_attachment(&self, input: TelegramDirectAttachmentInput) -> Result<Value, String>;
    async fn send_direct_voice(&self, input: TelegramDirectVoiceInput) -> Result<Value, String>;
}

fn slot() -> &'static Mutex<Option<Arc<dyn TelegramDirectRuntime>>> {
    static RUNTIME: OnceLock<Mutex<Option<Arc<dyn TelegramDirectRuntime>>>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(None))
}

/// Guard that unregisters the runtime when dropped (only if still the active instance).
pub struct TelegramDirectRuntimeGuard {
    registered: Arc<dyn TelegramDirectRuntime>,
}

impl Drop for TelegramDirectRuntimeGuard {
    fn drop(&mut self) {
        let mut guard = slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = guard.as_ref()
            && Arc::ptr_eq(current, &self.registered)
        {
            *guard = None;
        }
    }
}

/// Register the active direct delivery runtime and return a drop guard.
pub fn register_telegram_direct_runtime(value: Arc<dyn TelegramDirectRuntime>) -> TelegramDirectRuntimeGuard {
    let mut guard = slot().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Arc::clone(&value));
    TelegramDirectRuntimeGuard { registered: value }
}

/// Get the currently registered direct delivery runtime, if any.
pub fn get_telegram_direct_runtime() -> Option<Arc<dyn TelegramDirectRuntime>> {
    slot().lock().unwrap_or_else(|e| e.into_inner()).clone()
}
