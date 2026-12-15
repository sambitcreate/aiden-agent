//! port-of: main/services/bot-generation-preparation.test.ts

use std::cell::RefCell;

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::generation_preparation::{
    BotGenerationChat, BotRuntimeWorkspace, ExactBotRuntime, RequestedBotGenerationTarget,
    assert_exact_bot_provider_dispatch, prepare_bot_generation,
};
use aiden_bots::managed_workspace::{BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution};
use aiden_bots::types::{BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotDefinition};

#[derive(Debug, Clone, PartialEq, Eq)]
struct MarkedRuntime {
    provider_id: String,
    model_id: String,
    marker: String,
}

impl ExactBotRuntime for MarkedRuntime {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
}

fn sample_bot() -> BotDefinition {
    BotDefinition {
        id: "bot-1".to_owned(),
        revision: "botrev:bot-1".to_owned(),
        name: "Researcher".to_owned(),
        description: None,
        instructions: "Be careful.".to_owned(),
        avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Hex, color: BotAvatarColor::Sun },
        created_at: 1,
        updated_at: 2,
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    }
}

fn sample_workspace() -> BotManagedWorkspaceResolution {
    BotManagedWorkspaceResolution {
        bot_id: "bot-1".to_owned(),
        workspace_id: "8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        home_path: "/private/aiden/bots/home-8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        created_at: 3,
        incarnation: BotManagedWorkspaceIncarnation { device: "4".to_owned(), inode: "5".to_owned() },
    }
}

fn sample_chat() -> BotGenerationChat {
    BotGenerationChat {
        id: "chat-1".to_owned(),
        bot_id: Some("bot-1".to_owned()),
        workspace_id: Some("8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned()),
        provider_id: Some("provider-1".to_owned()),
        model: Some("model-1".to_owned()),
    }
}

fn sample_requested() -> RequestedBotGenerationTarget {
    RequestedBotGenerationTarget {
        workspace_id: Some("8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned()),
        provider_id: "provider-1".to_owned(),
        model: "model-1".to_owned(),
    }
}

/// ts: provider dispatch preserves both the admitted connection identity and model
#[test]
fn provider_dispatch_preserves_both_the_admitted_connection_identity_and_model() {
    assert_exact_bot_provider_dispatch("provider-1", "model-1", "provider-1", "model-1").unwrap();
    let e1 = assert_exact_bot_provider_dispatch("provider-1", "model-1", "provider-2", "model-1").unwrap_err();
    assert!(e1.contains("AI connection or model changed"));
    let e2 = assert_exact_bot_provider_dispatch("provider-1", "model-1", "provider-1", "model-2").unwrap_err();
    assert!(e2.contains("AI connection or model changed"));
}

/// ts: prepares an exact main-only managed-home workspace and persisted runtime
#[test]
fn prepares_an_exact_main_only_managed_home_workspace_and_persisted_runtime() {
    let calls = RefCell::new(Vec::<String>::new());
    let ws = sample_workspace();
    let bot = sample_bot();
    let chat = sample_chat();
    let prepared = prepare_bot_generation(
        &chat,
        &bot,
        &sample_requested(),
        None,
        |bot_id| {
            calls.borrow_mut().push(format!("workspace:{bot_id}"));
            Ok(ws.clone())
        },
        |p, m, _, conv| {
            calls.borrow_mut().push(format!("runtime:{p}/{m}:{conv}"));
            Ok(MarkedRuntime { provider_id: p.to_owned(), model_id: m.to_owned(), marker: "exact".to_owned() })
        },
    )
    .unwrap();

    assert_eq!(*calls.borrow(), vec!["workspace:bot-1", "runtime:provider-1/model-1:chat-1"]);
    assert_eq!(prepared.managed_workspace, ws);
    assert_eq!(
        prepared.workspace,
        BotRuntimeWorkspace {
            id: ws.workspace_id,
            name: bot.name,
            folder_path: ws.home_path,
            permission: "full".to_owned(),
            created_at: ws.created_at,
            updated_at: ws.created_at,
        }
    );
    assert_eq!(prepared.provider_id, "provider-1");
    assert_eq!(prepared.model, "model-1");
    assert_eq!(prepared.runtime.marker, "exact");
}

/// ts: fails before effects when renderer provider/model differs from persisted selection
#[test]
fn fails_before_effects_when_renderer_provider_model_differs_from_persisted_selection() {
    let bot = sample_bot();
    let chat = sample_chat();
    let ws = sample_workspace();

    let calls1 = RefCell::new(Vec::<String>::new());
    let mut req1 = sample_requested();
    req1.provider_id = "renderer-override".to_owned();
    let err1 = prepare_bot_generation(
        &chat,
        &bot,
        &req1,
        None,
        |id| {
            calls1.borrow_mut().push(id.to_owned());
            Ok(ws.clone())
        },
        |p, m, _, _| Ok(MarkedRuntime { provider_id: p.into(), model_id: m.into(), marker: "exact".into() }),
    )
    .unwrap_err();
    assert!(err1.contains("saved AI connection changed"));
    assert!(calls1.borrow().is_empty());

    let calls2 = RefCell::new(Vec::<String>::new());
    let mut req2 = sample_requested();
    req2.model = "renderer-override".to_owned();
    let err2 = prepare_bot_generation(
        &chat,
        &bot,
        &req2,
        None,
        |id| {
            calls2.borrow_mut().push(id.to_owned());
            Ok(ws.clone())
        },
        |p, m, _, _| Ok(MarkedRuntime { provider_id: p.into(), model_id: m.into(), marker: "exact".into() }),
    )
    .unwrap_err();
    assert!(err2.contains("saved AI connection changed"));
    assert!(calls2.borrow().is_empty());
}

/// ts: requires a complete persisted provider/model pair without fallback
#[test]
fn requires_a_complete_persisted_provider_model_pair_without_fallback() {
    let bot = sample_bot();
    let ws = sample_workspace();
    for incomplete in
        [BotGenerationChat { provider_id: None, ..sample_chat() }, BotGenerationChat { model: None, ..sample_chat() }]
    {
        let calls = RefCell::new(Vec::<String>::new());
        let err = prepare_bot_generation(
            &incomplete,
            &bot,
            &sample_requested(),
            None,
            |id| {
                calls.borrow_mut().push(id.to_owned());
                Ok(ws.clone())
            },
            |p, m, _, _| Ok(MarkedRuntime { provider_id: p.into(), model_id: m.into(), marker: "exact".into() }),
        )
        .unwrap_err();
        assert!(err.contains("exact AI connection and model"));
        assert!(calls.borrow().is_empty());
    }
}

/// ts: rejects managed-home identity, requested workspace drift, and unsafe-path drift
#[test]
fn rejects_managed_home_identity_requested_workspace_drift_and_unsafe_path_drift() {
    let bot = sample_bot();
    let cases = [
        (BotGenerationChat { bot_id: Some("bot-2".into()), ..sample_chat() }, sample_requested(), sample_workspace()),
        (
            sample_chat(),
            RequestedBotGenerationTarget { workspace_id: Some("different".into()), ..sample_requested() },
            sample_workspace(),
        ),
        (
            sample_chat(),
            sample_requested(),
            BotManagedWorkspaceResolution { bot_id: "bot-2".into(), ..sample_workspace() },
        ),
        (
            sample_chat(),
            sample_requested(),
            BotManagedWorkspaceResolution { home_path: "relative/home".into(), ..sample_workspace() },
        ),
    ];
    for (chat, req, ws) in cases {
        let runtime_called = RefCell::new(false);
        let err = prepare_bot_generation(
            &chat,
            &bot,
            &req,
            None,
            |_| Ok(ws.clone()),
            |p, m, _, _| {
                *runtime_called.borrow_mut() = true;
                Ok(MarkedRuntime { provider_id: p.into(), model_id: m.into(), marker: "exact".into() })
            },
        )
        .unwrap_err();
        assert!(
            err.contains("persisted workspace identity") || err.contains("managed home workspace is unavailable"),
            "unexpected error: {err}"
        );
        assert!(!*runtime_called.borrow());
    }
}

/// ts: legacy visible-workspace chats execute from the verified managed home
#[test]
fn legacy_visible_workspace_chats_execute_from_the_verified_managed_home() {
    let legacy_ws = "legacy-visible-workspace";
    let chat = BotGenerationChat { workspace_id: Some(legacy_ws.into()), ..sample_chat() };
    let req = RequestedBotGenerationTarget { workspace_id: Some(legacy_ws.into()), ..sample_requested() };
    let ws = sample_workspace();
    let prepared = prepare_bot_generation(
        &chat,
        &sample_bot(),
        &req,
        None,
        |_| Ok(ws.clone()),
        |p, m, _, _| Ok(MarkedRuntime { provider_id: p.into(), model_id: m.into(), marker: "exact".into() }),
    )
    .unwrap();
    assert_eq!(prepared.workspace.id, ws.workspace_id);
    assert_eq!(prepared.workspace.folder_path, ws.home_path);
}

/// ts: rejects a runtime that aliases or falls back from the persisted pair
#[test]
fn rejects_a_runtime_that_aliases_or_falls_back_from_the_persisted_pair() {
    let err1 = prepare_bot_generation(
        &sample_chat(),
        &sample_bot(),
        &sample_requested(),
        None,
        |_| Ok(sample_workspace()),
        |_, m, _, _| {
            Ok(MarkedRuntime { provider_id: "fallback-provider".into(), model_id: m.into(), marker: "".into() })
        },
    )
    .unwrap_err();
    assert!(err1.contains("no longer resolves exactly"));

    let err2 = prepare_bot_generation(
        &sample_chat(),
        &sample_bot(),
        &sample_requested(),
        None,
        |_| Ok(sample_workspace()),
        |p, _, _, _| Ok(MarkedRuntime { provider_id: p.into(), model_id: "fallback-model".into(), marker: "".into() }),
    )
    .unwrap_err();
    assert!(err2.contains("no longer resolves exactly"));
}

/// ts: propagates unavailable-provider errors and honors cancellation boundaries
#[test]
fn propagates_unavailable_provider_errors_and_honors_cancellation_boundaries() {
    let err = prepare_bot_generation::<MarkedRuntime, _, _>(
        &sample_chat(),
        &sample_bot(),
        &sample_requested(),
        None,
        |_| Ok(sample_workspace()),
        |_, _, _, _| Err("Provider is unavailable.".into()),
    )
    .unwrap_err();
    assert!(err.contains("Provider is unavailable"));

    let signal = BotAbortSignal::new();
    signal.abort("cancelled");
    let calls = RefCell::new(Vec::<String>::new());
    let err2 = prepare_bot_generation::<MarkedRuntime, _, _>(
        &sample_chat(),
        &sample_bot(),
        &sample_requested(),
        Some(&signal),
        |id| {
            calls.borrow_mut().push(id.into());
            Ok(sample_workspace())
        },
        |p, m, _, _| Ok(MarkedRuntime { provider_id: p.into(), model_id: m.into(), marker: "".into() }),
    )
    .unwrap_err();
    assert!(err2.contains("cancelled"));
    assert!(calls.borrow().is_empty());
}
