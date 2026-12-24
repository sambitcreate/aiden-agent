//! port-of: main/services/prompt-cache-lifetimes.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AssistantEventStream, CancelSignal, StreamFn, StreamRequest};
use aiden_agent_runtime::prompt_cache::{LongPromptCacheRetentionStream, chat_turn_prompt_cache};
use aiden_json::json;
use aiden_pi_ai::prompt_cache_lifetimes::{
    ChatTurnCacheScope, PromptCacheConfig, PromptCacheModel, prompt_cache_ttl_ms,
};
use aiden_pi_ai::{CacheRetention, Model, catalog};
use async_trait::async_trait;

const MINUTE: f64 = 60_000.0;

/// The shipped Pi catalog entry, so the lifetimes follow the real model metadata.
fn catalog_model(provider: &str, id: &str) -> Model {
    catalog::pinned_model(provider, id).unwrap_or_else(|| panic!("{provider}/{id} is in the catalog"))
}

fn ttl(model: &Model) -> f64 {
    prompt_cache_ttl_ms(&PromptCacheModel::from(model), CacheRetention::Short)
}

fn long_ttl(model: &Model) -> f64 {
    prompt_cache_ttl_ms(&PromptCacheModel::from(model), CacheRetention::Long)
}

fn custom() -> Model {
    Model {
        provider: "custom-proxy".to_owned(),
        id: "claude-opus-5".to_owned(),
        api: "anthropic-messages".to_owned(),
        ..Model::default()
    }
}

fn refuses_hour(model: Model) -> Model {
    Model { compat: json!({ "supportsLongCacheRetention": false }).as_object().cloned(), ..model }
}

/// ts: Claude keeps Anthropic's five-minute cache wherever Aiden sends cache markers
#[test]
fn claude_keeps_the_five_minute_cache_wherever_aiden_sends_markers() {
    assert_eq!(ttl(&catalog_model("anthropic", "claude-opus-5")), 5.0 * MINUTE);
    assert_eq!(ttl(&catalog_model("amazon-bedrock", "anthropic.claude-haiku-4-5-20251001-v1:0")), 5.0 * MINUTE);
    // OpenRouter serves Claude over chat completions with Anthropic-style markers.
    let open_router = catalog::pinned_models("openrouter")
        .into_iter()
        .find(|model| model.id.contains("claude") && model.api == "openai-completions")
        .expect("an OpenRouter Claude over chat completions");
    assert_eq!(ttl(&open_router), 5.0 * MINUTE);
    assert_eq!(ttl(&catalog_model("cloudflare-ai-gateway", "claude-haiku-4-5")), 5.0 * MINUTE);
}

/// ts: Bedrock times only the models it caches
#[test]
fn bedrock_times_only_the_models_it_caches() {
    assert_eq!(ttl(&catalog_model("amazon-bedrock", "amazon.nova-lite-v1:0")), 5.0 * MINUTE);
    let uncached = catalog::pinned_models("amazon-bedrock")
        .into_iter()
        .find(|model| !model.id.contains("claude") && !model.id.contains("nova"))
        .expect("an uncached Bedrock model");
    assert_eq!(ttl(&uncached), 0.0);
}

/// ts: OpenAI's fixed 30-minute cache starts at GPT-5.6; earlier models only give a range
#[test]
fn openais_thirty_minute_cache_starts_at_gpt_5_6() {
    assert_eq!(ttl(&catalog_model("openai", "gpt-5.6-sol")), 30.0 * MINUTE);
    assert_eq!(ttl(&catalog_model("azure", "gpt-6-sol")), 30.0 * MINUTE);
    assert_eq!(ttl(&catalog_model("openai", "gpt-5.5")), 0.0);
    assert_eq!(ttl(&catalog_model("azure", "gpt-5.4")), 0.0);
}

/// ts: GitHub Copilot publishes its own idle lifetimes per model family
#[test]
fn github_copilot_publishes_its_own_idle_lifetimes() {
    // Pi 1.7 and later declare Anthropic's own lifetimes on Copilot's Claude models.
    let claude = catalog_model("github-copilot", "claude-sonnet-5");
    assert_eq!(ttl(&claude), 5.0 * MINUTE);
    assert_eq!(long_ttl(&claude), 60.0 * MINUTE);
    // Without a declaration Copilot's documented idle hour stands.
    assert_eq!(ttl(&Model { prompt_cache: None, ..claude }), 60.0 * MINUTE);
    assert_eq!(ttl(&catalog_model("github-copilot", "gpt-5.6-sol")), 24.0 * 60.0 * MINUTE);
    assert_eq!(ttl(&catalog_model("github-copilot", "gemini-3.8-flash")), 0.0);
}

/// ts: Kimi K3 and MiniMax M2 use five minutes; models and providers without a documented lifetime show none
#[test]
fn kimi_k3_and_minimax_m2_use_five_minutes_and_undocumented_providers_show_none() {
    for (provider, id, expected) in [
        ("moonshotai", "kimi-k3", 5.0 * MINUTE),
        ("moonshotai", "kimi-k2.6", 0.0),
        ("moonshotai-cn", "kimi-k2.7-code", 0.0),
        ("minimax", "MiniMax-M2.7", 5.0 * MINUTE),
        ("minimax-cn", "MiniMax-M2.7-highspeed", 5.0 * MINUTE),
        ("minimax", "MiniMax-M3", 0.0),
    ] {
        assert_eq!(ttl(&catalog_model(provider, id)), expected, "{provider}/{id}");
    }
    for provider in ["google", "xai", "deepseek", "zai", "mistral", "groq", "fireworks", "kimi-coding"] {
        let models = catalog::pinned_models(provider);
        assert!(!models.is_empty(), "{provider} has models");
        for model in models {
            assert_eq!(ttl(&model), 0.0, "{provider}/{}", model.id);
        }
    }
}

/// ts: a lifetime the catalog declares wins, and a broken one shows nothing
#[test]
fn a_declared_lifetime_wins_and_a_broken_one_shows_nothing() {
    let declared =
        |short| Model { prompt_cache: Some(PromptCacheConfig { short: Some(short), long: None }), ..custom() };
    assert_eq!(ttl(&declared(120.0)), 2.0 * MINUTE);
    assert_eq!(ttl(&declared(f64::NAN)), 0.0);
    assert_eq!(ttl(&custom()), 5.0 * MINUTE);
}

/// ts: an hour-long retention is timed only where the provider keeps an hour, and no caching has no lifetime
#[test]
fn an_hour_long_retention_is_timed_only_where_the_provider_keeps_an_hour() {
    let anthropic = catalog_model("anthropic", "claude-opus-5");
    assert_eq!(long_ttl(&anthropic), 60.0 * MINUTE);
    assert_eq!(prompt_cache_ttl_ms(&PromptCacheModel::from(&anthropic), CacheRetention::None), 0.0);
    assert_eq!(long_ttl(&refuses_hour(anthropic)), 5.0 * MINUTE, "an endpoint that refuses the hour keeps the default");
    for (provider, id, expected) in [
        ("amazon-bedrock", "us.anthropic.claude-sonnet-4-6", 60.0 * MINUTE),
        ("amazon-bedrock", "global.anthropic.claude-fable-5-1", 60.0 * MINUTE),
        // Bedrock keeps an hour only for the Claude models its table lists.
        ("amazon-bedrock", "us.anthropic.claude-sonnet-4-5-20250929-v1:0", 0.0),
        ("amazon-bedrock", "us.anthropic.claude-opus-4-1-20250805-v1:0", 0.0),
        // Gateways and other providers are not on the allowlist, even for Claude.
        ("cloudflare-ai-gateway", "claude-haiku-4-5", 0.0),
        ("openai", "gpt-5.6-sol", 0.0),
    ] {
        assert_eq!(long_ttl(&catalog_model(provider, id)), expected, "{provider}/{id}");
    }
    let declared =
        Model { prompt_cache: Some(PromptCacheConfig { short: Some(300.0), long: Some(1_800.0) }), ..custom() };
    assert_eq!(long_ttl(&declared), 30.0 * MINUTE);
}

/// The Claude models Bedrock's prompt-caching table lists with a 1-hour TTL (checked 2026-11-19), by
/// model ID without the cross-Region prefix.
const BEDROCK_TABLE_HOUR: [&str; 17] = [
    "anthropic.claude-fable-5-2",
    "anthropic.claude-mythos-5-2",
    "anthropic.claude-haiku-5-5",
    "anthropic.claude-sonnet-5-5",
    "anthropic.claude-opus-5-5",
    "anthropic.claude-fable-5-1",
    "anthropic.claude-mythos-5-1",
    "anthropic.claude-fable-5",
    "anthropic.claude-mythos-5",
    "anthropic.claude-opus-5",
    "anthropic.claude-opus-4-8",
    "anthropic.claude-opus-4-7",
    "anthropic.claude-opus-4-6-v1",
    "anthropic.claude-opus-4-5-20251101-v1:0",
    "anthropic.claude-sonnet-5",
    "anthropic.claude-sonnet-4-6",
    "anthropic.claude-haiku-4-5-20251001-v1:0",
];

/// ts: every Bedrock Claude model in the catalog keeps an hour exactly when Bedrock's table lists one
#[test]
fn every_bedrock_claude_keeps_an_hour_exactly_when_the_table_lists_one() {
    let claude: Vec<Model> = catalog::pinned_models("amazon-bedrock")
        .into_iter()
        .filter(|model| model.id.contains("anthropic.claude-"))
        .collect();
    assert!(!claude.is_empty());
    let mismatched: Vec<&str> = claude
        .iter()
        .filter(|model| {
            let bare = &model.id[model.id.find("anthropic.").expect("filtered above")..];
            (long_ttl(model) == 60.0 * MINUTE) != BEDROCK_TABLE_HOUR.contains(&bare)
        })
        .map(|model| model.id.as_str())
        .collect();
    assert_eq!(mismatched, Vec::<&str>::new());
    // The catalog carries models on both sides of the table.
    for id in ["us.anthropic.claude-sonnet-4-5-20250929-v1:0", "us.anthropic.claude-haiku-4-5-20251001-v1:0"] {
        assert!(claude.iter().any(|model| model.id == id), "{id}");
    }
}

/// Records the retention each request reaches the provider with.
#[derive(Default)]
struct Provider(Mutex<Vec<Option<CacheRetention>>>);

#[async_trait]
impl StreamFn for Provider {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        self.0.lock().unwrap().push(request.cache_retention);
        Ok(Box::pin(futures_util::stream::empty()))
    }
}

fn request(model: &Model, cache_retention: Option<CacheRetention>) -> StreamRequest {
    StreamRequest {
        model: model.clone(),
        messages: Vec::new(),
        reasoning: None,
        api_key: None,
        session_id: None,
        cache_retention,
        disable_continuation: false,
        tool_choice: None,
        signal: CancelSignal::new(),
    }
}

/// ts: a chat request asks for the hour only on a model that keeps one, and an explicit retention wins
#[tokio::test]
async fn a_chat_request_asks_for_the_hour_only_on_a_model_that_keeps_one() {
    let provider = Arc::new(Provider::default());
    let stream = LongPromptCacheRetentionStream(provider.clone());
    let opus = catalog_model("anthropic", "claude-opus-5");
    for (model, retention) in [
        (opus.clone(), None),
        (catalog_model("amazon-bedrock", "us.anthropic.claude-sonnet-4-6"), None),
        (catalog_model("amazon-bedrock", "us.anthropic.claude-sonnet-4-5-20250929-v1:0"), None),
        (catalog_model("openai", "gpt-5.6-sol"), None),
        (refuses_hour(opus.clone()), None),
        (opus.clone(), Some(CacheRetention::None)),
        (opus, Some(CacheRetention::Short)),
    ] {
        drop(stream.stream(request(&model, retention)).await.unwrap());
    }
    assert_eq!(
        *provider.0.lock().unwrap(),
        [
            Some(CacheRetention::Long),
            Some(CacheRetention::Long),
            None,
            None,
            None,
            Some(CacheRetention::None),
            Some(CacheRetention::Short)
        ]
    );
}

/// The retention each request of a turn reaches the provider with (the reply's, a side call's and a
/// one-off's), beside the one the turn records.
async fn turn_retentions(turn: &ChatTurnCacheScope, model: &Model) -> (Vec<Option<CacheRetention>>, CacheRetention) {
    let provider = Arc::new(Provider::default());
    let (stream, recorded) = chat_turn_prompt_cache(turn, provider.clone(), model);
    // A side call or compaction names its own retention on the turn's stream.
    for retention in [None, Some(CacheRetention::Short), Some(CacheRetention::None)] {
        drop(stream.stream(request(model, retention)).await.unwrap());
    }
    let seen = provider.0.lock().unwrap().clone();
    (seen, recorded)
}

fn attended() -> ChatTurnCacheScope {
    ChatTurnCacheScope { long_prompt_cache_retention: true, ..ChatTurnCacheScope::default() }
}

/// ts: an attended workspace chat on Anthropic or Bedrock keeps the hour, and its side calls do not
#[tokio::test]
async fn an_attended_workspace_chat_keeps_the_hour_and_its_side_calls_do_not() {
    let hour = (
        vec![Some(CacheRetention::Long), Some(CacheRetention::Short), Some(CacheRetention::None)],
        CacheRetention::Long,
    );
    let opus = catalog_model("anthropic", "claude-opus-5");
    assert_eq!(turn_retentions(&attended(), &opus).await, hour);
    let named =
        ChatTurnCacheScope { usage_source: Some("chat".to_owned()), mode: Some("workspace".to_owned()), ..attended() };
    assert_eq!(turn_retentions(&named, &opus).await, hour);
    for id in [
        "us.anthropic.claude-sonnet-4-6",
        "global.anthropic.claude-haiku-4-5-20251001-v1:0",
        "eu.anthropic.claude-opus-4-5-20251101-v1:0",
    ] {
        assert_eq!(turn_retentions(&attended(), &catalog_model("amazon-bedrock", id)).await, hour, "{id}");
    }
}

/// ts: every other turn keeps the default cache lifetime
#[tokio::test]
async fn every_other_turn_keeps_the_default_cache_lifetime() {
    let short = (vec![None, Some(CacheRetention::Short), Some(CacheRetention::None)], CacheRetention::Short);
    let opus = || catalog_model("anthropic", "claude-opus-5");
    let source = |usage_source: &str| ChatTurnCacheScope { usage_source: Some(usage_source.to_owned()), ..attended() };
    let bedrock = |id: &str| catalog_model("amazon-bedrock", id);
    for (label, turn, model) in [
        ("the setting is off", ChatTurnCacheScope::default(), opus()),
        ("an agent harness", ChatTurnCacheScope { agent_harness: true, ..attended() }, opus()),
        ("a Bot", ChatTurnCacheScope { bot: true, ..attended() }, opus()),
        ("an automation", ChatTurnCacheScope { mode: Some("assistant-automation".to_owned()), ..attended() }, opus()),
        ("a scheduled run", source("scheduled"), opus()),
        ("a subagent", source("subagent"), opus()),
        ("a compaction", source("compaction"), opus()),
        ("a Telegram turn", source("telegram"), opus()),
        ("a paired device's turn", ChatTurnCacheScope { remote_owner: true, ..source("chat") }, opus()),
        ("OpenRouter routing to Anthropic", attended(), catalog_model("openrouter", "anthropic/claude-opus-4.5")),
        ("a custom endpoint", attended(), custom()),
        (
            "Bedrock Opus 4.1, which its table gives no hour",
            attended(),
            bedrock("us.anthropic.claude-opus-4-1-20250805-v1:0"),
        ),
        (
            "Bedrock Sonnet 4.5, which its table gives no hour",
            attended(),
            bedrock("us.anthropic.claude-sonnet-4-5-20250929-v1:0"),
        ),
    ] {
        assert_eq!(turn_retentions(&turn, &model).await, short, "{label}");
    }
}
