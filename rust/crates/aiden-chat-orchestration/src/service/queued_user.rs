//! Queued guidance in the visible chat.

use std::sync::Arc;

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::BeforeQueuedUser;
use aiden_chats::store::{AppendMeta, ChatStore};
use aiden_json::{Object, Value};
use aiden_pi_ai::MessageContent;
use async_trait::async_trait;

use crate::generation::initialization_terminal::generation_model_meta;

/// `durability.beforeQueuedUser` (llm-client.ts): queued guidance the harness reads without a
/// host-committed visible message is saved to the visible chat first, and its id returned.
pub(super) struct ChatStoreQueuedUser {
    pub(super) store: Arc<ChatStore>,
    pub(super) chat_id: String,
    pub(super) provider_id: String,
    pub(super) model: String,
    /// The run leaves the chat's own model alone (`options.keepChatModel`).
    pub(super) keep_chat_model: bool,
}

#[async_trait]
impl BeforeQueuedUser for ChatStoreQueuedUser {
    async fn project(&self, message: &AgentMessage, signal: &CancelSignal) -> Result<String, AgentError> {
        // TS accepts only string content; a Rust run input is text-only blocks.
        let text = match message {
            AgentMessage::User(user) => match &user.content {
                MessageContent::Text(text) => Some(text.clone()),
                MessageContent::Blocks(blocks) if blocks.iter().all(|b| matches!(b, aiden_pi_ai::Content::Text(_))) => {
                    Some(aiden_agent_core::message::user_text(user))
                }
                MessageContent::Blocks(_) => None,
            },
            _ => None,
        };
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return Err(AgentError::new("Queued guidance must contain text."));
        };
        // ChatStore writes are not abortable; never start one after Stop.
        if signal.is_cancelled() {
            return Err(AgentError::new("The response stopped before guidance was saved."));
        }
        let mut obj = Object::new();
        obj.insert("role", Value::from("user"));
        obj.insert("content", Value::from(text));
        obj.insert("model", Value::from(self.model.clone()));
        let (provider_id, model) = generation_model_meta(&self.provider_id, &self.model, Some(self.keep_chat_model));
        let chat = self
            .store
            .append_message(
                &self.chat_id,
                &Value::Object(obj),
                AppendMeta {
                    provider_id: provider_id.map(str::to_owned),
                    model: model.map(str::to_owned),
                    ..AppendMeta::default()
                },
            )
            .map_err(|err| AgentError::new(err.to_string()))?;
        let visible = chat.get("messages").and_then(Value::as_array).and_then(|messages| messages.last());
        match visible {
            Some(visible) if visible.get("role").and_then(Value::as_str) == Some("user") => visible
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| AgentError::new("Queued guidance was not saved in the visible chat.")),
            _ => Err(AgentError::new("Queued guidance was not saved in the visible chat.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use aiden_chats::store::{ChatStoreOptions, NewChat};

    use super::*;

    fn queued_user(dir: &std::path::Path, keep_chat_model: bool) -> (Arc<ChatStore>, ChatStoreQueuedUser) {
        let chats_dir = dir.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        let store = Arc::new(ChatStore::new(chats_dir, ChatStoreOptions::default()));
        store.create(NewChat { id: Some("chat-q".to_owned()), ..NewChat::default() }).unwrap();
        let projector = ChatStoreQueuedUser {
            store: store.clone(),
            chat_id: "chat-q".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux-model".to_owned(),
            keep_chat_model,
        };
        (store, projector)
    }

    #[tokio::test]
    async fn queued_guidance_is_saved_to_the_visible_chat_and_its_id_returned() {
        let dir = tempfile::tempdir().unwrap();
        let (store, projector) = queued_user(dir.path(), false);
        let id = projector
            .project(&AgentMessage::user_text("steer this way".to_owned(), 1.0), &CancelSignal::default())
            .await
            .unwrap();
        let chat = store.get("chat-q").unwrap().unwrap();
        let last = chat.get("messages").and_then(Value::as_array).and_then(|m| m.last()).unwrap().clone();
        assert_eq!(last.get("id").and_then(Value::as_str), Some(id.as_str()));
        assert_eq!(last.get("role").and_then(Value::as_str), Some("user"));
        assert_eq!(last.get("content").and_then(Value::as_str), Some("steer this way"));
        assert_eq!(chat.get("model").and_then(Value::as_str), Some("faux-model"));
    }

    #[tokio::test]
    async fn queued_guidance_without_text_or_after_stop_is_never_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (store, projector) = queued_user(dir.path(), false);
        let blank = projector.project(&AgentMessage::user_text("  ".to_owned(), 1.0), &CancelSignal::default()).await;
        assert_eq!(blank.unwrap_err().0, "Queued guidance must contain text.");
        let stopped = CancelSignal::default();
        stopped.cancel();
        let late = projector.project(&AgentMessage::user_text("too late".to_owned(), 1.0), &stopped).await;
        assert_eq!(late.unwrap_err().0, "The response stopped before guidance was saved.");
        let chat = store.get("chat-q").unwrap().unwrap();
        assert!(chat.get("messages").and_then(Value::as_array).is_some_and(Vec::is_empty));
    }

    /// `generationModelMeta(params, options.keepChatModel)` (llm-client.ts:7587).
    #[tokio::test]
    async fn guidance_to_a_run_that_keeps_the_chats_model_leaves_that_model_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (store, projector) = queued_user(dir.path(), true);
        let own = AppendMeta {
            provider_id: Some("own".to_owned()),
            model: Some("own-model".to_owned()),
            ..AppendMeta::default()
        };
        store.append_message("chat-q", &aiden_json::json!({ "role": "user", "content": "Hello" }), own).unwrap();
        let guidance = AgentMessage::user_text("steer this way".to_owned(), 1.0);
        projector.project(&guidance, &CancelSignal::default()).await.unwrap();
        let chat = store.get("chat-q").unwrap().unwrap();
        assert_eq!(chat.get("messages").and_then(Value::as_array).map(Vec::len), Some(2));
        let of = |key: &str| chat.get(key).and_then(Value::as_str);
        assert_eq!((of("providerId"), of("model")), (Some("own"), Some("own-model")));
    }
}
