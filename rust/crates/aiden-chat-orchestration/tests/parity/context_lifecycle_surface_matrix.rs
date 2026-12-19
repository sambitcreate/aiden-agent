//! port-of: main/services/context-lifecycle-surface-matrix.test.ts
//!
//! `ContextLifecycleService` over a real journal and a scripted model. The Telegram chat-id case is
//! in `aiden-telegram` under the same module name.

use std::sync::Arc;

use aiden_agent_runtime::{EntryKind, SessionPort};
use aiden_agent_testkit::{FauxModel, clock, ids};
use aiden_chat_orchestration::context_lifecycle::{
    CompactionRuntime, ContextLifecycleAudience, ContextLifecycleService, ContextLifecycleSource,
};
use aiden_compaction::PiCompactionSessionStore;
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use super::context_lifecycle_service::{Ports, base_chat, model, valid_summary, with};

fn message(id: &str, role: &str, content: &str, created_at: u32) -> Value {
    json!({ "id": id, "role": role, "content": content, "createdAt": created_at })
}

fn desktop(owner: &str) -> ContextLifecycleAudience {
    ContextLifecycleAudience::Desktop { owner_id: owner.into() }
}

fn telegram(profile: &str) -> ContextLifecycleAudience {
    ContextLifecycleAudience::Telegram { profile: profile.into(), owner_id: format!("telegram:{profile}") }
}

fn owner(audience: &ContextLifecycleAudience) -> String {
    match audience {
        ContextLifecycleAudience::Desktop { owner_id }
        | ContextLifecycleAudience::Telegram { owner_id, .. }
        | ContextLifecycleAudience::Remote { owner_id } => owner_id.clone(),
    }
}

async fn journal(root: &std::path::Path, chat_id: &str) -> Arc<dyn SessionPort> {
    PiCompactionSessionStore::new(root, clock(), ids()).open_chat(chat_id).await.unwrap()
}

/// The host of one saved chat, its journal and a model that answers with `summaries`.
fn ports(chat: &Value, session: &Arc<dyn SessionPort>, faux: &FauxModel, provider: &str, id: &str) -> Arc<Ports> {
    let runtime =
        CompactionRuntime { provider_id: provider.into(), model: model(provider, id), runtime: Arc::new(faux.clone()) };
    Arc::new(Ports {
        chat: chat.clone(),
        siblings: vec![chat.clone()],
        session: Some(Ok(Some(Arc::clone(session)))),
        resolve: Box::new(move |_| Ok(runtime.clone())),
        ..Ports::default()
    })
}

async fn checkpoints(session: &Arc<dyn SessionPort>) -> usize {
    let branch = session.branch().await.unwrap();
    branch.iter().filter(|entry| matches!(entry.kind, EntryKind::Compaction { .. })).count()
}

/// ts: authorized persistent surfaces share admission, saved-model authority, and native checkpoints
#[tokio::test]
async fn authorized_surfaces_share_admission_saved_model_authority_and_native_checkpoints() {
    let surfaces = [
        ("ordinary workspace", desktop("renderer:1"), None),
        ("canonical Bot on Mac", desktop("renderer:2"), Some("bot-mac")),
        ("Telegram-bound Bot", telegram("bot-profile"), Some("bot-telegram")),
        ("ordinary Telegram", telegram("work"), None),
        (
            "remote/mobile Bot",
            ContextLifecycleAudience::Remote { owner_id: "remote-device".into() },
            Some("bot-mobile"),
        ),
    ];
    for (index, (name, audience, bot)) in surfaces.into_iter().enumerate() {
        let (provider, id) = (format!("matrix-provider-{index}"), format!("matrix-model-{index}"));
        let chat_id = if name == "ordinary Telegram" {
            "telegram-work-42-workspace-a".to_owned()
        } else {
            format!("matrix-chat-{index}")
        };
        let mut chat = with(
            base_chat(),
            json!({
                "id": chat_id, "title": name, "providerId": provider, "model": id, "updatedAt": 4,
                "messages": [
                    message(&format!("{chat_id}-u1"), "user", &format!("old {}", "x".repeat(90_000)), 1),
                    message(&format!("{chat_id}-a1"), "assistant", "old answer", 2),
                    message(&format!("{chat_id}-u2"), "user", &format!("recent {}", "y".repeat(10_000)), 3),
                    message(&format!("{chat_id}-a2"), "assistant", "recent answer", 4),
                ],
            }),
        );
        if let Some(bot) = bot {
            chat = with(chat, json!({ "botId": bot }));
        }
        let root = tempfile::tempdir().unwrap();
        let session = journal(root.path(), &chat_id).await;
        let faux = FauxModel::with_model(model(&provider, &id), Vec::new());
        faux.set_summaries(vec![valid_summary(name); 8]);
        let ports = ports(&chat, &session, &faux, &provider, &id);

        ContextLifecycleService::new(Arc::clone(&ports) as _)
            .compact_chat(&chat_id, &audience, ContextLifecycleSource::Operator, None)
            .await
            .unwrap_or_else(|failure| panic!("{name} should compact: {failure:?}"));
        assert_eq!(*ports.owners.lock().unwrap(), [(chat_id.clone(), owner(&audience))]);
        assert_eq!(*ports.resolved.lock().unwrap(), [(provider, id)]);
        assert!(!ports.admission.is_admitted(&chat_id), "{name}: the turn is settled and released");
        assert_eq!(checkpoints(&session).await, 1, "{name}");
    }
}

/// ts: production Mac and bound-Telegram adapters share one canonical Bot journal
#[tokio::test]
async fn mac_and_bound_telegram_share_one_canonical_bot_journal() {
    let (provider, id, chat_id) = ("shared-bot-provider", "shared-bot-model", "shared-canonical-bot-chat");
    let mut messages = vec![
        message("shared-u1", "user", &format!("old {}", "x".repeat(10_000)), 1),
        message("shared-a1", "assistant", "old answer", 2),
        message("shared-u2", "user", &format!("recent {}", "y".repeat(10_000)), 3),
        message("shared-a2", "assistant", "recent answer", 4),
    ];
    let saved = |messages: &[Value], updated_at: u32| {
        with(
            base_chat(),
            json!({
                "id": chat_id, "botId": "shared-bot", "providerId": provider, "model": id,
                "messages": messages.to_vec(), "updatedAt": updated_at,
            }),
        )
    };
    let root = tempfile::tempdir().unwrap();
    let session = journal(root.path(), chat_id).await;
    let faux = FauxModel::with_model(model(provider, id), Vec::new());
    faux.set_summaries(vec![valid_summary("shared checkpoint"); 8]);

    let mac = ports(&saved(&messages, 4), &session, &faux, provider, id);
    ContextLifecycleService::new(Arc::clone(&mac) as _)
        .compact_chat(chat_id, &desktop("renderer:bot-window"), ContextLifecycleSource::Operator, None)
        .await
        .unwrap();
    messages.push(message("shared-u3", "user", &format!("later {}", "z".repeat(10_000)), 5));
    messages.push(message("shared-a3", "assistant", "later answer", 6));
    let phone = ports(&saved(&messages, 6), &session, &faux, provider, id);
    ContextLifecycleService::new(Arc::clone(&phone) as _)
        .compact_chat(chat_id, &telegram("bot-profile"), ContextLifecycleSource::Operator, None)
        .await
        .unwrap();

    assert_eq!(*mac.owners.lock().unwrap(), [(chat_id.to_owned(), "renderer:bot-window".to_owned())]);
    assert_eq!(*phone.owners.lock().unwrap(), [(chat_id.to_owned(), "telegram:bot-profile".to_owned())]);
    for side in [&mac, &phone] {
        assert_eq!(*side.resolved.lock().unwrap(), [(provider.to_owned(), id.to_owned())]);
    }
    assert_eq!(checkpoints(&session).await, 2);
}
