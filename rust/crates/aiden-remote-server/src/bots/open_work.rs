//! Port of `main/services/aiden-remote-bot-open-work.ts`.
//!
//! Projects Bot Open work snapshots and mutation results for clients that do not hold
//! `bot:peers` (closed source/link unions cannot receive `peer` records).

use std::collections::HashSet;

use aiden_bots::open_work::{BotOpenWorkService, parse_bot_open_work_mutation};
use aiden_json::Value;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};

/// The service works on its own files and locks, so it never runs on an async worker.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| HostError::msg(error.to_string()))
}

/// `dependencies.botOpenWork` over the real service.
impl super::RemoteBotOpenWorkHost for std::sync::Arc<BotOpenWorkService> {
    fn snapshot<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        let (service, bot_id) = (self.clone(), bot_id.to_owned());
        Box::pin(async move {
            let snapshot = blocking(move || service.as_ref().snapshot(&bot_id)).await?.map_err(HostError::msg)?;
            super::from_serde(&snapshot)
        })
    }

    fn mutate_by_person<'a>(&'a self, bot_id: &'a str, mutation: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        let (service, bot_id) = (self.clone(), bot_id.to_owned());
        Box::pin(async move {
            let command = super::to_serde(mutation)
                .ok()
                .and_then(|mutation| parse_bot_open_work_mutation(&mutation).ok())
                .ok_or_else(|| HostError::msg("Invalid Open work change."))?;
            let result = blocking(move || service.as_ref().mutate_by_person(&bot_id, command)).await?;
            super::from_serde(&result)
        })
    }

    fn evidence<'a>(
        &'a self,
        bot_id: &'a str,
        item_id: &'a str,
        kind: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        let service = self.clone();
        let (bot_id, item_id, kind) = (bot_id.to_owned(), item_id.to_owned(), kind.to_owned());
        Box::pin(async move {
            blocking(move || service.as_ref().evidence(&bot_id, &item_id, &kind))
                .await?
                .map_err(HostError::msg)?
                .map(|evidence| super::from_serde(&evidence))
                .transpose()
        })
    }
}

fn is_peer_source(item: &Value) -> bool {
    item.get("source").and_then(|s| s.get("kind")).and_then(Value::as_str) == Some("peer")
}

/// `projectRemoteBotOpenWork(snapshot, peers)`.
#[must_use]
pub fn project_remote_bot_open_work(snapshot: &Value, peers: bool) -> Value {
    if peers {
        return snapshot.clone();
    }
    let Some(obj) = snapshot.as_object() else {
        return snapshot.clone();
    };
    let items: Vec<Value> = obj
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| !is_peer_source(item))
                .map(|item| {
                    let mut copy = item.clone();
                    if let Some(links) =
                        copy.as_object_mut().and_then(|o| o.get_mut("links")).and_then(Value::as_array_mut)
                    {
                        links.retain(|l| l.get("kind").and_then(Value::as_str) != Some("peer"));
                    }
                    copy
                })
                .collect()
        })
        .unwrap_or_default();
    let visible: HashSet<&str> = items.iter().filter_map(|i| i.get("id").and_then(Value::as_str)).collect();
    let undo: Vec<Value> = obj
        .get("undo")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|u| u.get("itemId").and_then(Value::as_str).is_some_and(|id| visible.contains(id)))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut out = obj.clone();
    out.insert("items", Value::Array(items));
    out.insert("undo", Value::Array(undo));
    Value::Object(out)
}

/// `remoteBotOpenWorkMutationVisible(snapshot, mutation)`.
#[must_use]
pub fn remote_bot_open_work_mutation_visible(snapshot: &Value, mutation: &Value) -> bool {
    let action = mutation.get("action").and_then(Value::as_str).unwrap_or("");
    if action == "add" {
        return true;
    }
    let target_id = if action == "undo" {
        let undo_of = mutation.get("undoOf").and_then(Value::as_str);
        snapshot
            .get("undo")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find(|u| u.get("mutationId").and_then(Value::as_str) == undo_of))
            .and_then(|u| u.get("itemId"))
            .and_then(Value::as_str)
    } else {
        mutation.get("id").and_then(Value::as_str)
    };
    let Some(id) = target_id else {
        return false;
    };
    snapshot.get("items").and_then(Value::as_array).is_some_and(|arr| {
        arr.iter().any(|item| item.get("id").and_then(Value::as_str) == Some(id) && !is_peer_source(item))
    })
}

/// `projectRemoteBotOpenWorkResult(result, peers)`.
#[must_use]
pub fn project_remote_bot_open_work_result(result: &Value, peers: bool) -> Value {
    if peers {
        return result.clone();
    }
    let Some(obj) = result.as_object() else {
        return result.clone();
    };
    let Some(raw_snap) = obj.get("snapshot") else {
        return result.clone();
    };
    let snapshot = project_remote_bot_open_work(raw_snap, false);
    let mut out = obj.clone();
    out.insert("snapshot", snapshot.clone());
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        return Value::Object(out);
    }
    if let Some(item_id) = obj.get("itemId").and_then(Value::as_str) {
        let still_visible = snapshot
            .get("items")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|i| i.get("id").and_then(Value::as_str) == Some(item_id)));
        if !still_visible {
            out.remove("itemId");
        }
    }
    if let Some(undo_id) = obj.get("undo").and_then(|u| u.get("mutationId")).and_then(Value::as_str) {
        let still_visible = snapshot
            .get("undo")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|u| u.get("mutationId").and_then(Value::as_str) == Some(undo_id)));
        if !still_visible {
            out.remove("undo");
        }
    }
    Value::Object(out)
}
