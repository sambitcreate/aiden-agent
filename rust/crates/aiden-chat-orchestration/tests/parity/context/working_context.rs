//! port-of: main/services/generation-context.test.ts
//!
//! What a turn does with the smaller context a chat uses of a model (v0.75.0,
//! main/services/generation-context.test.ts and pi-compaction-core.test.ts).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::side_call_prefix::{SideCallPrefix, SideCallReplayOptions, side_call_model_key};
use aiden_agent_runtime::{CompactionPort as _, SessionPort as _};
use aiden_agent_testkit::{FauxModel, FauxStep, TEST_EPOCH_MS, clock, ids, memory_session, text_reply};
use aiden_chat_orchestration::generation::context::{GenerationContextOptions, project_chat_context_pressure};
use aiden_compaction::coordinator::CompactionEvent;
use aiden_compaction::precompute::{CompactionPrecomputes, PrecomputeOptions};
use aiden_compaction::{CompactionReason, CompactionSettings, Coordinator, CoordinatorOptions, ProviderRetry};
use aiden_generation_core::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS;
use aiden_json::json;
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::{AssistantMessage, Model, Usage};
use aiden_providers::catalog::{CatalogProvider, parse_model_catalog, resolve_provider_runtime_limits};
use aiden_providers::generation_runtime::build_model;

/// The model a chat with this provider gets.
fn built(id: &str, kind: &str, url: &str, model: &str) -> Model {
    let list = parse_model_catalog(&json!({
        "anthropic": { "models": { "claude-opus-5-5": {
            "name": "Claude Opus 5.5", "family": "claude-opus", "limit": { "context": 1_000_000, "output": 128_000 }
        } } },
        "azure": { "models": { "gpt-6.2-sol": {
            "name": "GPT-6.2 Sol", "family": "gpt-sol",
            "limit": { "context": 1_050_000, "input": 922_000, "output": 128_000 },
            "cost": { "input": 2, "output": 10, "cache_read": 0.1, "cache_write": 2.5, "tiers": [
                { "input": 4, "output": 15, "cache_read": 0.2, "cache_write": 5, "tier": { "type": "context", "size": 272_000 } }
            ] }
        } } }
    }))
    .unwrap();
    let provider = CatalogProvider { kind: Some(kind.to_owned()), ..CatalogProvider::new(id, url) };
    build_model(&provider, model, &resolve_provider_runtime_limits(&list, &provider, model, None))
}

fn claude() -> Model {
    built("anthropic", "anthropic", "https://api.anthropic.com", "claude-opus-5-5")
}

fn answer(model: &Model, text: &str, input: f64, timestamp: f64) -> AssistantMessage {
    let usage = Usage { input, total_tokens: input, ..Usage::default() };
    let (api, provider, id) = (model.api.clone(), model.provider.clone(), model.id.clone());
    AssistantMessage { api, provider, model: id, usage, timestamp, ..text_reply(text) }
}

/// rust-only: v0.75.0 "UI context pressure meter triggers against provider and tier capped working windows"
#[test]
fn the_meter_counts_against_the_context_a_chat_uses() {
    let azure = built("azure", "openai", "https://example.openai.azure.com", "gpt-6.2-sol");
    for (model, window, used) in [(claude(), 384_000.0, 350_000.0), (azure, 272_000.0, 250_000.0)] {
        assert_eq!(model.context_window, window);
        let messages =
            [AgentMessage::user_text("large session", 1_000.0), answer(&model, "Done.", used, 1_001.0).into()];
        let options = GenerationContextOptions {
            context_window: model.context_window,
            system_prompt: "You are a coding agent.".to_owned(),
            supports_images: Some(true),
            provider_id: Some(model.provider.clone()),
            model_id: Some(model.id.clone()),
            ..GenerationContextOptions::default()
        };
        let pressure = project_chat_context_pressure(&messages, &options, 2_000.0);
        assert_eq!((pressure.context_window, pressure.should_compact), (window, true), "{}", model.id);
        let whole = GenerationContextOptions { context_window: 1_000_000.0, ..options };
        assert!(!project_chat_context_pressure(&messages, &whole, 2_000.0).should_compact);
    }
}

/// rust-only: v0.75.0 "PiCompactionCoordinator precomputes and auto-compacts against the 384k Claude working cap"
#[tokio::test]
async fn a_claude_chat_is_summarized_near_384k_and_not_near_a_million() {
    const CHAT: &str = "claude-384k-cap";
    let capped = claude();
    let model = Model { context_window: capped.context_window, max_tokens: capped.max_tokens, ..faux_model() };
    let faux = FauxModel::with_model(model.clone(), vec![FauxStep::Reply(text_reply("## Goal\nIn the background"))]);
    faux.set_summaries(vec![text_reply("## Goal\nAt the limit")]);
    let session = memory_session(CHAT);
    let at = TEST_EPOCH_MS as f64;
    let old = AgentMessage::user_text(format!("old: {}", "x".repeat(1_200)), at);
    session.append_message(&old).await.unwrap();
    session.append_message(&answer(&model, "middle", 400.0, at + 1.0).into()).await.unwrap();
    let latest = AgentMessage::user_text(format!("latest: {}", "y".repeat(500)), at + 2.0);
    session.append_message(&latest).await.unwrap();
    let before = aiden_agent_core::convert_to_llm(&session.build_context().await.unwrap().messages);

    // The trigger is 384,000 - 16,384 = 367,616; a background summary starts at 80 % of it.
    let early = answer(&model, "below the trigger", 300_000.0, at + 3.0);
    session.append_message(&early.clone().into()).await.unwrap();
    let registry = CompactionPrecomputes::new(8, Duration::from_secs(300));
    let events: Arc<Mutex<Vec<CompactionEvent>>> = Arc::default();
    let (sink, reply, identity) = (events.clone(), early.clone(), model.clone());
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(faux.clone()),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings: CompactionSettings {
            enabled: true,
            reserve_tokens: DEFAULT_COMPACTION_RESERVE_TOKENS,
            keep_recent_tokens: 100.0,
        },
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        ids: ids(),
        on_event: Some(Arc::new(move |event: &CompactionEvent| sink.lock().unwrap().push(event.clone()))),
    })
    .unwrap()
    .with_cached_prefix(Arc::new(move || {
        let prefix = SideCallPrefix {
            conversation_id: CHAT.to_owned(),
            model_key: side_call_model_key(&identity),
            provider: identity.provider.clone(),
            model_id: identity.id.clone(),
            messages: before.clone(),
            options: SideCallReplayOptions::default(),
            request_started_at: at,
            expires_at: at + 300_000.0,
            response: reply.clone(),
            approved_memory_facts: None,
            workspace_revision: None,
        };
        Box::pin(async move { Some(prefix) })
    }))
    .with_approved_memory_facts(Arc::new(|| Box::pin(async { Ok(Vec::new()) })))
    .with_precompute(PrecomputeOptions {
        registry: registry.clone(),
        chat_key: CHAT.to_owned(),
        allowed: Arc::new(|| Box::pin(async { true })),
        fraction: PrecomputeOptions::DEFAULT_FRACTION,
    });

    assert!(!coordinator.check(&early, &[]).await.unwrap().compacted);
    assert!(registry.has(CHAT), "a summary is written in the background");
    let done = async {
        while registry.running(CHAT) {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), done).await.expect("the background summary ends");
    assert_eq!(faux.call_count(), 1);

    let late = answer(&model, "past the trigger", 368_000.0, at + 4.0);
    session.append_message(&late.clone().into()).await.unwrap();
    assert!(coordinator.check(&late, &[]).await.unwrap().compacted);
    let ended =
        |event: &CompactionEvent| matches!(event, CompactionEvent::End { reason: CompactionReason::Threshold, .. });
    assert!(events.lock().unwrap().iter().any(ended));
}
