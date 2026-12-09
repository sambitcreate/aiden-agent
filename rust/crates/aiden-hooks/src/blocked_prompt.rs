//! Hook-blocked prompt helpers (`main/services/hook-blocked-prompt.ts`).

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_HOOK_BLOCKED_REASON_CHARS: usize = 500;

/// Stored mark on a user message blocked by a `UserPromptSubmit` hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookBlockedPromptV1 {
    pub reason: String,
}

/// Bounded reason string (max 500 chars, default `"A hook blocked this prompt."`).
pub fn bounded_hook_blocked_reason(reason: &str) -> String {
    let trimmed = reason.trim();
    let text = if trimmed.is_empty() { "A hook blocked this prompt." } else { trimmed };
    if text.chars().count() > MAX_HOOK_BLOCKED_REASON_CHARS {
        let prefix: String = text.chars().take(MAX_HOOK_BLOCKED_REASON_CHARS - 1).collect();
        format!("{prefix}…")
    } else {
        text.to_owned()
    }
}

/// Parse a stored mark; anything malformed is treated as not blocked.
pub fn parse_hook_blocked_prompt(value: &Value) -> Option<HookBlockedPromptV1> {
    let reason = value.as_object()?.get("reason")?.as_str()?;
    Some(HookBlockedPromptV1 { reason: bounded_hook_blocked_reason(reason) })
}

static BLOCKED_IN_PROCESS: LazyLock<Mutex<BTreeMap<String, String>>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Keep a prompt out of every projection in this process, before it is even saved.
pub fn hold_hook_blocked_prompt(message_id: &str, reason: &str) {
    if let Ok(mut guard) = BLOCKED_IN_PROCESS.lock() {
        guard.insert(message_id.to_owned(), bounded_hook_blocked_reason(reason));
    }
}

/// Clear a process-local hold (for tests or after unblocking).
pub fn unhold_hook_blocked_prompt(message_id: &str) {
    if let Ok(mut guard) = BLOCKED_IN_PROCESS.lock() {
        guard.remove(message_id);
    }
}

/// Clear all process-local holds (tests only).
pub fn reset_hook_blocked_prompts_for_tests() {
    if let Ok(mut guard) = BLOCKED_IN_PROCESS.lock() {
        guard.clear();
    }
}

/// True when a hook blocked this user message, so it must never reach a model.
pub fn is_hook_blocked_prompt(role: &str, message_id: Option<&str>, hook_blocked: Option<&Value>) -> bool {
    if role != "user" {
        return false;
    }
    if let Some(id) = message_id
        && BLOCKED_IN_PROCESS.lock().is_ok_and(|g| g.contains_key(id))
    {
        return true;
    }
    hook_blocked.and_then(parse_hook_blocked_prompt).is_some()
}

/// Return the effective [`HookBlockedPromptV1`] mark for a user message (checking process holds first).
pub fn hook_blocked_field(
    role: &str,
    message_id: Option<&str>,
    hook_blocked: Option<&Value>,
) -> Option<HookBlockedPromptV1> {
    if role != "user" {
        return None;
    }
    if let Some(id) = message_id
        && let Ok(guard) = BLOCKED_IN_PROCESS.lock()
        && let Some(held) = guard.get(id)
    {
        return Some(HookBlockedPromptV1 { reason: held.clone() });
    }
    hook_blocked.and_then(parse_hook_blocked_prompt)
}

/// Store interface for writing/clearing the `hookBlocked` mark on a stored chat message.
#[async_trait]
pub trait PromptHookBlockStore: Send + Sync {
    async fn set_prompt_hook_block(
        &self,
        chat_id: &str,
        message_id: &str,
        reason: Option<&str>,
    ) -> Result<bool, String>;
}

/// Mark a prompt a `UserPromptSubmit` hook refused. Holds immediately, retries write once.
pub async fn mark_prompt_hook_blocked(
    store: &dyn PromptHookBlockStore,
    chat_id: &str,
    message_id: &str,
    reason: &str,
    on_error: &(dyn Fn(&str) + Send + Sync),
) {
    hold_hook_blocked_prompt(message_id, reason);
    let write = || async {
        match store.set_prompt_hook_block(chat_id, message_id, Some(reason)).await {
            Ok(true) => Ok(()),
            Ok(false) => Err("The prompt was not found in its chat.".to_owned()),
            Err(err) => Err(err),
        }
    };
    if write().await.is_err()
        && let Err(err) = write().await
    {
        on_error(&err);
    }
}

/// Clear a blocked prompt's mark everywhere.
pub async fn clear_prompt_hook_block(
    store: &dyn PromptHookBlockStore,
    chat_id: &str,
    message_id: &str,
    on_error: &(dyn Fn(&str) + Send + Sync),
) {
    unhold_hook_blocked_prompt(message_id);
    if let Err(err) = store.set_prompt_hook_block(chat_id, message_id, None).await {
        on_error(&err);
    }
}
