//! Owner-checked subagent history & detail reads (`subagent-history-read-core.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::control_ipc::{RendererDocumentOwner, persisted_chat_workspace_id};
use crate::safe_text::is_safe_subagent_identifier;
use crate::wire::{
    SubagentEffectActivityV1, SubagentHistoryDetailWithTranscriptV1, SubagentRunSnapshot, SubagentTranscriptV1,
};

/// Parsed and privacy-checked `{ chat_id, run_id }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHistoryRequestIds {
    pub chat_id: String,
    pub run_id: String,
}

/// Validates history request IDs before any store lookup (`parseSubagentHistoryRequestIds`).
pub fn parse_subagent_history_request_ids(chat_id: &str, run_id: &str) -> Result<SubagentHistoryRequestIds, String> {
    if !is_safe_subagent_identifier(chat_id) || !is_safe_subagent_identifier(run_id) {
        return Err("Invalid subagent history request.".to_owned());
    }
    Ok(SubagentHistoryRequestIds { chat_id: chat_id.to_owned(), run_id: run_id.to_owned() })
}

/// Minimal persisted assistant subagent reference carried on a chat message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryChatMessageSubagents {
    pub generation_id: String,
    pub run_ids: Vec<String>,
}

/// Minimal persisted chat message shape for history ownership verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryChatMessage {
    pub role: String,
    pub subagents: Option<HistoryChatMessageSubagents>,
}

/// Minimal persisted chat shape for history ownership verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryChatRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub messages: Vec<HistoryChatMessage>,
}

/// In-flight tracked helper run provenance for mid-turn late-join reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedSubagentRunRef {
    pub chat_id: String,
    pub workspace_id: String,
    pub generation_id: String,
}

/// Boxed async future alias.
pub type BoxHistoryFut<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;
/// Combined snapshot and bounded effect-activity lookup result.
pub type SnapshotWithEffects = (SubagentRunSnapshot, Vec<SubagentEffectActivityV1>);

/// Dependencies for `read_subagent_history_for_owner` and `read_subagent_history_detail_for_owner`.
pub trait SubagentHistoryReadDeps: Send + Sync {
    fn get_chat<'a>(&'a self, chat_id: &'a str) -> BoxHistoryFut<'a, Option<HistoryChatRecord>>;
    fn get_snapshot<'a>(&'a self, run_id: &'a str) -> BoxHistoryFut<'a, Option<SubagentRunSnapshot>>;

    fn get_snapshot_with_effects<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> Option<BoxHistoryFut<'a, Option<SnapshotWithEffects>>> {
        None
    }

    fn get_effect_activity<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> BoxHistoryFut<'a, Vec<SubagentEffectActivityV1>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn get_transcript<'a>(
        &'a self,
        _run_id: &'a str,
        _chat_id: &'a str,
    ) -> BoxHistoryFut<'a, Option<SubagentTranscriptV1>> {
        Box::pin(async { Ok(None) })
    }

    fn get_tracked_run<'a>(&'a self, _run_id: &'a str) -> BoxHistoryFut<'a, Option<TrackedSubagentRunRef>> {
        Box::pin(async { Ok(None) })
    }
}

struct OwnerGuard {
    invalidated: Arc<AtomicBool>,
    unsubscribe: Option<Box<dyn FnOnce() + Send>>,
}

impl OwnerGuard {
    fn attach(owner: &dyn RendererDocumentOwner) -> Result<Self, String> {
        if owner.is_destroyed() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        let invalidated = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&invalidated);
        let unsub = owner.on_invalidated(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        }));
        Ok(Self { invalidated, unsubscribe: Some(unsub) })
    }

    fn check(&self, owner: &dyn RendererDocumentOwner) -> Result<(), String> {
        if self.invalidated.load(Ordering::SeqCst) || owner.is_destroyed() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        Ok(())
    }
}

impl Drop for OwnerGuard {
    fn drop(&mut self) {
        if let Some(unsub) = self.unsubscribe.take() {
            unsub();
        }
    }
}

fn snapshot_fields(snap: &SubagentRunSnapshot) -> (&str, &str, &str, &str) {
    match snap {
        SubagentRunSnapshot::V1(s) => (&s.run_id, &s.chat_id, &s.workspace_id, &s.generation_id),
        SubagentRunSnapshot::V2(s) => (&s.run_id, &s.chat_id, &s.workspace_id, &s.generation_id),
    }
}

fn chat_references_run(chat: &HistoryChatRecord, run_id: &str) -> Option<String> {
    for msg in &chat.messages {
        if msg.role != "assistant" {
            continue;
        }
        if let Some(ref subs) = msg.subagents
            && subs.run_ids.iter().any(|id| id == run_id)
        {
            return Some(subs.generation_id.clone());
        }
    }
    None
}

/// Reads a single run snapshot for an active document owner (`readSubagentHistoryForOwner`).
pub async fn read_subagent_history_for_owner(
    owner: &dyn RendererDocumentOwner,
    chat_id: &str,
    run_id: &str,
    deps: &dyn SubagentHistoryReadDeps,
) -> Result<Option<SubagentRunSnapshot>, String> {
    let ids = parse_subagent_history_request_ids(chat_id, run_id)?;
    let guard = OwnerGuard::attach(owner)?;
    let chat = deps.get_chat(&ids.chat_id).await?;
    guard.check(owner)?;
    let Some(chat) = chat else {
        return Ok(None);
    };
    if chat.id != ids.chat_id {
        return Ok(None);
    }
    let expected_workspace = persisted_chat_workspace_id(chat.workspace_id.as_deref());
    let referenced_generation = if let Some(gen_id) = chat_references_run(&chat, &ids.run_id) {
        Some(gen_id)
    } else {
        let tracked = deps.get_tracked_run(&ids.run_id).await?;
        guard.check(owner)?;
        match tracked {
            Some(t) if t.chat_id == ids.chat_id && t.workspace_id == expected_workspace => Some(t.generation_id),
            _ => None,
        }
    };
    let Some(expected_gen) = referenced_generation else {
        return Ok(None);
    };
    let snap = deps.get_snapshot(&ids.run_id).await?;
    guard.check(owner)?;
    let Some(snap) = snap else {
        return Ok(None);
    };
    let (s_run, s_chat, s_ws, s_gen) = snapshot_fields(&snap);
    if s_run != ids.run_id || s_chat != ids.chat_id || s_ws != expected_workspace || s_gen != expected_gen {
        return Ok(None);
    }
    Ok(Some(snap))
}

/// Reads a run's snapshot, bounded durable effect activity, and optional saved transcript for an
/// active document owner (`readSubagentHistoryDetailForOwner`).
pub async fn read_subagent_history_detail_for_owner(
    owner: &dyn RendererDocumentOwner,
    chat_id: &str,
    run_id: &str,
    deps: &dyn SubagentHistoryReadDeps,
) -> Result<Option<SubagentHistoryDetailWithTranscriptV1>, String> {
    let ids = parse_subagent_history_request_ids(chat_id, run_id)?;
    let guard = OwnerGuard::attach(owner)?;
    let chat = deps.get_chat(&ids.chat_id).await?;
    guard.check(owner)?;
    let Some(chat) = chat else {
        return Ok(None);
    };
    if chat.id != ids.chat_id {
        return Ok(None);
    }
    let expected_workspace = persisted_chat_workspace_id(chat.workspace_id.as_deref());
    let referenced_generation = if let Some(gen_id) = chat_references_run(&chat, &ids.run_id) {
        Some(gen_id)
    } else {
        let tracked = deps.get_tracked_run(&ids.run_id).await?;
        guard.check(owner)?;
        match tracked {
            Some(t) if t.chat_id == ids.chat_id && t.workspace_id == expected_workspace => Some(t.generation_id),
            _ => None,
        }
    };
    let Some(expected_gen) = referenced_generation else {
        return Ok(None);
    };

    let (snap, effects) = if let Some(combined_fut) = deps.get_snapshot_with_effects(&ids.run_id, &ids.chat_id) {
        let combined = combined_fut.await?;
        guard.check(owner)?;
        let Some((snap, effects)) = combined else {
            return Ok(None);
        };
        let (s_run, s_chat, s_ws, s_gen) = snapshot_fields(&snap);
        if s_run != ids.run_id || s_chat != ids.chat_id || s_ws != expected_workspace || s_gen != expected_gen {
            return Ok(None);
        }
        (snap, effects)
    } else {
        let snap = deps.get_snapshot(&ids.run_id).await?;
        guard.check(owner)?;
        let Some(snap) = snap else {
            return Ok(None);
        };
        let (s_run, s_chat, s_ws, s_gen) = snapshot_fields(&snap);
        if s_run != ids.run_id || s_chat != ids.chat_id || s_ws != expected_workspace || s_gen != expected_gen {
            return Ok(None);
        }
        let effects = deps.get_effect_activity(&ids.run_id, &ids.chat_id).await?;
        guard.check(owner)?;
        (snap, effects)
    };

    let transcript = deps.get_transcript(&ids.run_id, &ids.chat_id).await?;
    guard.check(owner)?;
    let transcript = transcript.filter(|t| t.run_id == ids.run_id);

    Ok(Some(SubagentHistoryDetailWithTranscriptV1 { version: 1, snapshot: snap, effects, transcript }))
}
