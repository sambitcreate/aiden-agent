//! Durable private-chat thread-to-Aiden-target routing for one Telegram profile.
//! Port of `main/services/telegram/telegram-thread-store.ts`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::Value;
use serde::{Deserialize, Serialize};

const MAX_THREAD_STORE_BYTES: u64 = 256 * 1024;
const MAX_THREAD_TARGETS: usize = 256;

/// One persisted Telegram thread-to-Aiden-target mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramThreadTarget {
    pub thread_id: i64,
    pub chat_id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TelegramThreadState {
    #[serde(skip_serializing_if = "Option::is_none")]
    targets: Option<Vec<TelegramThreadTarget>>,
}

fn is_valid_safe_integer(val: &Value) -> Option<i64> {
    val.as_i64().filter(|&n| n.abs() <= 9_007_199_254_740_991)
}

fn normalize_thread_state(value: &Value) -> TelegramThreadState {
    let Some(obj) = value.as_object() else {
        return TelegramThreadState::default();
    };
    let Some(raw) = obj.get("targets").and_then(Value::as_array) else {
        return TelegramThreadState::default();
    };
    let mut targets: Vec<TelegramThreadTarget> = raw
        .iter()
        .filter_map(|item| {
            let map = item.as_object()?;
            let thread_id = is_valid_safe_integer(map.get("threadId")?)?;
            if thread_id <= 0 {
                return None;
            }
            let chat_id = is_valid_safe_integer(map.get("chatId")?)?;
            let name = map.get("name")?.as_str()?;
            if name.is_empty() || name.encode_utf16().count() > 128 {
                return None;
            }
            let workspace_id = match map.get("workspaceId") {
                None => None,
                Some(v) => Some(v.as_str()?.to_owned()),
            };
            let created_at = map.get("createdAt")?.as_i64()?;
            Some(TelegramThreadTarget { thread_id, chat_id, name: name.to_owned(), workspace_id, created_at })
        })
        .collect();
    if targets.len() > MAX_THREAD_TARGETS {
        let start = targets.len() - MAX_THREAD_TARGETS;
        targets = targets.split_off(start);
    }
    TelegramThreadState { targets: Some(targets) }
}

/// Durable per-profile store of Telegram thread targets.
pub struct TelegramThreadStore {
    store: DataStore<TelegramThreadState>,
}

impl TelegramThreadStore {
    pub fn new(root: PathBuf, profile: &str) -> Self {
        let file_name = if profile == "default" {
            "telegram-threads.json".to_owned()
        } else {
            format!("telegram-threads-{profile}.json")
        };
        let options = DataStoreOptions {
            max_bytes: Some(MAX_THREAD_STORE_BYTES),
            normalize: Some(Arc::new(normalize_thread_state)),
            ..Default::default()
        };
        let store = DataStore::new(file_name, TelegramThreadState::default(), Arc::new(move || root.clone()), options);
        Self { store }
    }

    pub fn list(&self) -> Result<Vec<TelegramThreadTarget>, StoreError> {
        Ok(self.store.load()?.targets.unwrap_or_default())
    }

    pub fn find(&self, thread_id: i64) -> Result<Option<TelegramThreadTarget>, StoreError> {
        Ok(self.list()?.into_iter().find(|t| t.thread_id == thread_id))
    }

    pub fn find_workspace(&self, workspace_id: &str) -> Result<Option<TelegramThreadTarget>, StoreError> {
        Ok(self.list()?.into_iter().find(|t| t.workspace_id.as_deref() == Some(workspace_id)))
    }

    pub fn upsert(&self, target: TelegramThreadTarget) -> Result<(), StoreError> {
        self.store.update(
            |draft| {
                let mut list: Vec<TelegramThreadTarget> = draft
                    .targets
                    .take()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|candidate| {
                        candidate.thread_id != target.thread_id && candidate.workspace_id != target.workspace_id
                    })
                    .collect();
                list.push(target.clone());
                if list.len() > MAX_THREAD_TARGETS {
                    let start = list.len() - MAX_THREAD_TARGETS;
                    list = list.split_off(start);
                }
                draft.targets = Some(list);
                Ok(())
            },
            &|| true,
            None,
        )?;
        Ok(())
    }

    pub fn remove(&self, thread_id: i64) -> Result<(), StoreError> {
        self.store.update(
            |draft| {
                let list: Vec<TelegramThreadTarget> =
                    draft.targets.take().unwrap_or_default().into_iter().filter(|t| t.thread_id != thread_id).collect();
                draft.targets = Some(list);
                Ok(())
            },
            &|| true,
            None,
        )?;
        Ok(())
    }

    pub fn retain_workspaces(
        &self,
        workspace_ids: &HashSet<String>,
        chat_id: i64,
    ) -> Result<Vec<TelegramThreadTarget>, StoreError> {
        let mut removed = Vec::new();
        self.store.update(
            |draft| {
                let mut kept = Vec::new();
                for target in draft.targets.take().unwrap_or_default() {
                    let keep = target.chat_id == chat_id
                        && target.workspace_id.as_deref().is_some_and(|id| workspace_ids.contains(id));
                    if keep {
                        kept.push(target);
                    } else {
                        removed.push(target);
                    }
                }
                draft.targets = Some(kept);
                Ok(())
            },
            &|| true,
            None,
        )?;
        Ok(removed)
    }

    pub fn clear(&self) -> Result<(), StoreError> {
        self.store.save(TelegramThreadState { targets: Some(Vec::new()) }, &|| true)?;
        Ok(())
    }
}
