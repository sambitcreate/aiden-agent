//! Input sent during a run, saved to the visible chat (`chatRunInputAdmission`'s store).

use std::sync::{Arc, Weak};

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreError};
use aiden_json::{Object, Value};
use async_trait::async_trait;

use super::Inner;
use crate::admission::{
    AppendUserMessageError, AppendUserMessageMeta, ChatInputSource, RunInputMessage, RunInputStore,
};

pub(super) struct ChatStoreRunInputStore {
    pub(super) store: Arc<ChatStore>,
    pub(super) service: Weak<Inner>,
}

#[async_trait]
impl RunInputStore for ChatStoreRunInputStore {
    async fn append_user_message(
        &self,
        chat_id: &str,
        message: &RunInputMessage,
        meta: AppendUserMessageMeta<'_>,
    ) -> Result<(), AppendUserMessageError> {
        let mut obj = Object::new();
        obj.insert("id", Value::from(message.id.clone()));
        obj.insert("role", Value::from("user"));
        obj.insert("content", Value::from(message.content.clone()));
        if let Some(notice) = &message.notice {
            obj.insert("notice", notice.clone());
        }
        if let Some(ChatInputSource::Voice) = message.input_source {
            obj.insert("inputSource", Value::from("voice"));
        }
        if message.from_lead_chat {
            obj.insert("fromLeadChat", Value::from(true));
        }
        self.store
            .append_message(
                chat_id,
                &Value::Object(obj),
                AppendMeta { is_current: Some(meta.is_current), reject_feature_owned: false, ..AppendMeta::default() },
            )
            .map(|_| {
                if let Some(inner) = self.service.upgrade() {
                    inner.input_committed(chat_id);
                }
            })
            .map_err(|err| match err {
                ChatStoreError::ReconciliationRequired { .. } => AppendUserMessageError::ReconciliationRequired,
                other => AppendUserMessageError::Failed(other.to_string()),
            })
    }

    async fn read_chat_message_ids(&self, chat_id: &str) -> Result<Option<Vec<String>>, String> {
        let chat = self.store.get(chat_id).map_err(|e| e.to_string())?;
        Ok(chat.map(|obj| {
            obj.get("messages")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned)).collect())
                .unwrap_or_default()
        }))
    }
}
