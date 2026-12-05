//! port-of: main/services/chat-thinking-level-reconcile.test.ts
//!
//! The TS test drives the real file-backed chat store; the store is owned by another crate, so
//! these tests run the reconcile against an in-memory store with the same compare-and-set rule.
//! The clamped level is the Codex default (`medium`) that `resolveGenerationThinkingLevel`
//! returns for an unsupported `max` on a model without it (owned by the providers crate).

use std::collections::HashMap;
use std::sync::Mutex;

use aiden_generation_core::thinking_reconcile::{
    ChatThinkingLevelPatch, ChatThinkingLevelReconcilePorts, ExpectedThinkingSelection, ReconcileChat, ReconciledChat,
    ThinkingTurn, reconcile_turn_thinking_level,
};
use aiden_json::JsString;

use crate::support::block_on;

const PROVIDER: &str = "openai-codex";
const MODEL: &str = "codex-model";
/// What the turn really ran with when the chat asked for `max`.
const SENT: &str = "medium";

#[derive(Debug, Clone, PartialEq)]
struct StoredChat {
    chat: ReconcileChat,
    title: JsString,
    updated_at: f64,
}

#[derive(Default)]
struct Store {
    chats: Mutex<HashMap<String, StoredChat>>,
    broadcasts: Mutex<Vec<ChatThinkingLevelPatch>>,
    clock: Mutex<f64>,
}

impl Store {
    fn create(&self, id: &str, bot_id: Option<&str>) {
        let updated_at = self.tick();
        self.chats.lock().unwrap().insert(
            id.into(),
            StoredChat {
                chat: ReconcileChat {
                    id: id.into(),
                    bot_id: bot_id.map(str::to_owned),
                    provider_id: Some(PROVIDER.into()),
                    model: Some(MODEL.into()),
                    thinking_level: None,
                },
                title: JsString::from("Chat"),
                updated_at,
            },
        );
    }

    fn tick(&self) -> f64 {
        let mut clock = self.clock.lock().unwrap();
        *clock += 1.0;
        *clock
    }

    fn set_selection(&self, id: &str, level: &str) {
        let updated_at = self.tick();
        let mut chats = self.chats.lock().unwrap();
        let stored = chats.get_mut(id).unwrap();
        stored.chat.thinking_level = Some(level.into());
        stored.updated_at = updated_at;
    }

    fn get(&self, id: &str) -> StoredChat {
        self.chats.lock().unwrap().get(id).cloned().unwrap()
    }
}

impl ChatThinkingLevelReconcilePorts for Store {
    async fn reconcile_chat_thinking_level(
        &self,
        id: &str,
        expected: &ExpectedThinkingSelection,
        resolved: &str,
    ) -> Option<ReconciledChat> {
        let mut chats = self.chats.lock().unwrap();
        let stored = chats.get_mut(id)?;
        let chat = &mut stored.chat;
        if chat.provider_id.as_deref() != Some(expected.provider_id.as_str())
            || chat.model.as_deref() != Some(expected.model.as_str())
            || chat.thinking_level.as_deref() != Some(expected.thinking_level.as_str())
        {
            return None;
        }
        chat.thinking_level = Some(resolved.into());
        Some(ReconciledChat {
            id: id.into(),
            title: stored.title.clone(),
            workspace_id: None,
            updated_at: stored.updated_at,
            thinking_level: chat.thinking_level.clone(),
        })
    }

    fn broadcast(&self, update: ChatThinkingLevelPatch) {
        self.broadcasts.lock().unwrap().push(update);
    }
}

fn fixture() -> Store {
    let store = Store::default();
    store.create("chat-1", None);
    store
}

fn turn(chat: &ReconcileChat, requested: Option<&str>, model: &str, resolved: &str) -> ThinkingTurn {
    ThinkingTurn {
        chat: chat.clone(),
        provider_id: PROVIDER.into(),
        model: model.into(),
        requested: requested.map(str::to_owned),
        resolved: resolved.into(),
    }
}

/// `applyChatMetadataUpdate` for the fields the patch carries.
fn apply(mut copy: StoredChat, patch: &ChatThinkingLevelPatch) -> StoredChat {
    copy.title = patch.title.clone();
    copy.updated_at = patch.updated_at;
    copy.chat.thinking_level = patch.thinking_level.clone();
    copy
}

/// ts: a chat level the model no longer supports is replaced by the level the turn ran with
#[test]
fn a_chat_level_the_model_no_longer_supports_is_replaced_by_the_level_the_turn_ran_with() {
    let f = fixture();
    f.set_selection("chat-1", "max");
    let at_send = f.get("chat-1");
    let renderer_copy = at_send.clone();
    let level = at_send.chat.thinking_level.as_deref();
    let wrote = block_on(reconcile_turn_thinking_level(&f, &turn(&at_send.chat, level, MODEL, SENT)));

    assert!(wrote);
    assert_eq!(f.get("chat-1").chat.thinking_level.as_deref(), Some(SENT));
    let broadcasts = f.broadcasts.lock().unwrap();
    assert_eq!(broadcasts.len(), 1);
    assert_eq!(broadcasts[0].workspace_id, "default");
    let renderer_copy = apply(renderer_copy, &broadcasts[0]);
    assert_eq!(renderer_copy.chat.thinking_level.as_deref(), Some(SENT), "the open chat shows the level that ran");
    assert_eq!(renderer_copy.title, at_send.title);
    assert_eq!(renderer_copy.updated_at, at_send.updated_at, "the sidebar order does not move");
}

/// ts: a newer selection made while the turn starts is never overwritten
#[test]
fn a_newer_selection_made_while_the_turn_starts_is_never_overwritten() {
    let f = fixture();
    f.set_selection("chat-1", "max");
    let at_send = f.get("chat-1");
    f.set_selection("chat-1", "low");
    let level = at_send.chat.thinking_level.as_deref();
    let wrote = block_on(reconcile_turn_thinking_level(&f, &turn(&at_send.chat, level, MODEL, SENT)));

    assert!(!wrote);
    assert_eq!(f.get("chat-1").chat.thinking_level.as_deref(), Some("low"));
    assert!(f.broadcasts.lock().unwrap().is_empty());
}

/// ts: only a turn that ran the chat's own level on the chat's own model is reconciled
#[test]
fn only_a_turn_that_ran_the_chat_s_own_level_on_the_chat_s_own_model_is_reconciled() {
    let f = fixture();
    f.set_selection("chat-1", "max");
    let at_send = f.get("chat-1").chat;
    for (requested, model) in [(None, MODEL), (Some("high"), MODEL), (Some("max"), "other-model")] {
        assert!(
            !block_on(reconcile_turn_thinking_level(&f, &turn(&at_send, requested, model, "medium"))),
            "{requested:?} {model}"
        );
    }
    assert!(
        !block_on(reconcile_turn_thinking_level(&f, &turn(&at_send, Some("max"), MODEL, "max"))),
        "a supported level needs no write"
    );
    f.create("bot-chat", Some("bot-1"));
    let bot = ReconcileChat { thinking_level: Some("max".into()), ..f.get("bot-chat").chat };
    assert!(!block_on(reconcile_turn_thinking_level(&f, &turn(&bot, Some("max"), MODEL, "medium"))));
    assert_eq!(f.get("chat-1").chat.thinking_level.as_deref(), Some("max"));
    assert_eq!(f.get("bot-chat").chat.thinking_level, None);
    assert!(f.broadcasts.lock().unwrap().is_empty());
}

/// ts: a chat with no level of its own stays without one after its saved level is clamped
#[test]
fn a_chat_with_no_level_of_its_own_stays_without_one_after_its_saved_level_is_clamped() {
    let f = fixture();
    let at_send = f.get("chat-1").chat;
    assert_eq!(at_send.thinking_level, None);
    let wrote = block_on(reconcile_turn_thinking_level(&f, &turn(&at_send, Some("max"), MODEL, SENT)));
    assert!(!wrote);
    assert_eq!(f.get("chat-1").chat.thinking_level, None);
    assert!(f.broadcasts.lock().unwrap().is_empty());
}
