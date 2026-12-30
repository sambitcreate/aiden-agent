//! port-of: main/services/models.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_provider_prefs::types::{ModelInfo, ProviderModelMetadata};
use aiden_providers::catalog::*;
use aiden_providers::discovery::*;
use aiden_providers::http::{FetchError, FetchResponse};

use crate::support::{FakeFetch, discovery, json};

fn lm_studio() -> DiscoveryProvider {
    DiscoveryProvider::new("lmstudio", "openai", "http://127.0.0.1:1234/v1")
}

fn ollama() -> DiscoveryProvider {
    DiscoveryProvider::new("custom:ollama", "openai", "http://127.0.0.1:11434/v1")
}

fn ok(body: &str) -> Result<FetchResponse, FetchError> {
    Ok(FetchResponse::json(200, body))
}

fn catalog(text: &str) -> ModelCatalog {
    parse_model_catalog(&json(text)).unwrap()
}

fn limits(context: f64, max: f64, reasoning: bool, input: &[&'static str]) -> RuntimeModelLimits {
    RuntimeModelLimits {
        context_window: context,
        max_tokens: max,
        reasoning,
        input: input.to_vec(),
        ..conservative_runtime_limits()
    }
}

/// ts: LM Studio custom connections use native metadata and exclude embeddings
#[test]
fn lm_studio_custom_connections_use_native_metadata_and_exclude_embeddings() {
    let fetch = FakeFetch::new(|request| {
        assert_eq!(request.url, "http://127.0.0.1:1234/api/v1/models");
        assert!(request.headers.is_empty());
        ok(
            r#"{"models":[{"type":"llm","key":"google/gemma-4-e2b","display_name":"Gemma 4 E2B","quantization":{"name":"MLX 4-bit"},"params_string":"4B-A2B","max_context_length":131072,"format":"mlx","loaded_instances":[{"id":"gemma-loaded"}],"capabilities":{"vision":true,"trained_for_tool_use":true,"reasoning":{"allowed_options":["on"],"default":"on"}}},{"type":"embedding","key":"nomic-embed","display_name":"Nomic Embed","max_context_length":2048}]}"#,
        )
    });
    let provider = DiscoveryProvider { id: "custom:lmstudio".into(), ..lm_studio() };
    let result = discovery(&fetch).test_connection(&provider, None).unwrap();
    assert_eq!(result.discovered.models, ["google/gemma-4-e2b"]);
    assert_eq!(result.model_count, 1);
    assert_eq!(result.discovered.recommended_model.as_deref(), Some("google/gemma-4-e2b"));
    assert_eq!(
        result.discovered.metadata("google/gemma-4-e2b"),
        Some(&ProviderModelMetadata {
            name: Some("Gemma 4 E2B".into()),
            model_type: Some("llm".into()),
            vision: Some(true),
            tool_call: Some(true),
            reasoning: Some(true),
            context_length: Some(131_072.0),
            parameter_count: Some("4B-A2B".into()),
            format: Some("MLX 4-bit".into()),
            ..ProviderModelMetadata::new("lmstudio")
        })
    );
    assert_eq!(result.discovered.metadata("nomic-embed").unwrap().model_type.as_deref(), Some("embedding"));
}

/// ts: LM Studio falls back to the OpenAI-compatible list only when its native route is absent
#[test]
fn lm_studio_falls_back_to_the_openai_compatible_list_only_when_its_native_route_is_absent() {
    let fetch = FakeFetch::new(|request| {
        if request.url.ends_with("/api/v1/models") {
            return Ok(FetchResponse::json(404, ""));
        }
        ok(r#"{"data":[{"id":"z-model"},{"id":"a-model"},{"id":"a-model"}]}"#)
    });
    let result = discovery(&fetch).test_connection(&lm_studio(), None).unwrap();
    assert_eq!(fetch.urls(), ["http://127.0.0.1:1234/api/v1/models", "http://127.0.0.1:1234/v1/models"]);
    assert_eq!(result.discovered.models, ["a-model", "z-model"]);
    assert_eq!(result.discovered.metadata("a-model").unwrap().source, "provider");
}

/// ts: generic discovery preserves and excludes provider-declared non-chat model types
#[test]
fn generic_discovery_preserves_and_excludes_provider_declared_non_chat_model_types() {
    let fetch = FakeFetch::new(|request| {
        assert_eq!(request.url, "https://models.example.test/v1/models");
        ok(
            r#"{"data":[{"id":"chat-v1","type":"llm"},{"id":"opaque-score-v1","type":"reranker"},{"id":"opaque-capability-score","capabilities":["reranking"]},{"id":"opaque-pixels-v1","type":"image"},{"id":"opaque-sound-v1","type":"audio"},{"id":"opaque-motion-v1","type":"video"},{"id":"conflicting-pixels-array","type":"text-generation","capabilities":["image_generation"]},{"id":"conflicting-motion-object","type":"llm","capabilities":{"video_generation":true}},{"id":"conflicting-sound-object","type":"chat","capabilities":{"audio_generation":true}}]}"#,
        )
    });
    let provider = DiscoveryProvider::new("custom:openai", "openai", "https://models.example.test/v1");
    let result = discovery(&fetch).test_connection(&provider, None).unwrap();
    assert_eq!(result.discovered.models, ["chat-v1"]);
    assert_eq!(result.model_count, 1);
    let kind = |id: &str| result.discovered.metadata(id).unwrap().model_type.clone().unwrap();
    for (id, expected) in [
        ("opaque-score-v1", "reranker"),
        ("opaque-capability-score", "reranker"),
        ("opaque-pixels-v1", "image"),
        ("opaque-sound-v1", "audio"),
        ("opaque-motion-v1", "video"),
        ("conflicting-pixels-array", "image"),
        ("conflicting-motion-object", "video"),
        ("conflicting-sound-object", "audio"),
    ] {
        assert_eq!(kind(id), expected, "{id}");
    }
}

/// ts: Ollama custom connections enrich chat models with show metadata and filter embeddings
#[test]
fn ollama_custom_connections_enrich_chat_models_with_show_metadata_and_filter_embeddings() {
    let fetch = FakeFetch::new(|request| {
        if request.url.ends_with("/api/tags") {
            return ok(
                r#"{"models":[{"model":"llava:latest","details":{"format":"gguf","parameter_size":"7B","quantization_level":"Q4_K_M"}},{"model":"nomic-embed:latest","details":{"parameter_size":"137M"}}]}"#,
            );
        }
        assert_eq!(request.url, "http://127.0.0.1:11434/api/show");
        let body = json(request.body.as_deref().unwrap());
        if body.get("model").and_then(Value::as_str) == Some("llava:latest") {
            ok(
                r#"{"capabilities":["completion","vision","tools","thinking"],"model_info":{"llama.context_length":32768}}"#,
            )
        } else {
            ok(r#"{"capabilities":["embedding"]}"#)
        }
    });
    let result = discovery(&fetch).test_connection(&ollama(), None).unwrap();
    assert_eq!(result.discovered.models, ["llava:latest"]);
    assert_eq!(
        result.discovered.metadata("llava:latest"),
        Some(&ProviderModelMetadata {
            name: Some("llava:latest".into()),
            model_type: Some("llm".into()),
            vision: Some(true),
            tool_call: Some(true),
            reasoning: Some(true),
            context_length: Some(32_768.0),
            parameter_count: Some("7B".into()),
            format: Some("Q4_K_M".into()),
            ..ProviderModelMetadata::new("ollama")
        })
    );
    assert_eq!(result.discovered.metadata("nomic-embed:latest").unwrap().model_type.as_deref(), Some("embedding"));
}

fn tag_only(name: &str, size: &str, format: &str) -> ProviderModelMetadata {
    ProviderModelMetadata {
        name: Some(name.into()),
        parameter_count: Some(size.into()),
        format: Some(format.into()),
        ..ProviderModelMetadata::new("ollama")
    }
}

/// ts: Ollama detail enrichment shares one deadline and keeps safe partial tag metadata
#[test]
fn ollama_detail_enrichment_shares_one_deadline_and_keeps_safe_partial_tag_metadata() {
    let tags: Vec<String> = (0..20)
        .map(|i| {
            format!(
                r#"{{"model":"model-{i}","details":{{"parameter_size":"{}B","quantization_level":"Q4_K_M"}}}}"#,
                i + 1
            )
        })
        .collect();
    let tags = format!(r#"{{"models":[{}]}}"#, tags.join(","));
    let fetch = FakeFetch::new(move |request| {
        if request.url.ends_with("/api/tags") {
            return ok(&tags);
        }
        let body = json(request.body.as_deref().unwrap());
        if body.get("model").and_then(Value::as_str) == Some("model-0") {
            return ok(r#"{"capabilities":["completion","vision"],"model_info":{"llama.context_length":16384}}"#);
        }
        // A hung detail request runs into the shared deadline.
        Err(FetchError::Timeout)
    });
    let result = discovery(&fetch).discover_ollama_models(&ollama(), &[], Some(80)).unwrap().unwrap();
    // One deadline does not multiply by model count: after it passes, no further details are asked.
    assert_eq!(fetch.urls().len(), 3, "tags, model-0, and the one detail that ran out of time");
    assert_eq!(result.models, ["model-0"]);
    assert_eq!(
        result.metadata("model-0"),
        Some(&ProviderModelMetadata {
            model_type: Some("llm".into()),
            vision: Some(true),
            tool_call: Some(false),
            reasoning: Some(false),
            context_length: Some(16_384.0),
            ..tag_only("model-0", "1B", "Q4_K_M")
        })
    );
    assert_eq!(result.metadata("model-19"), Some(&tag_only("model-19", "20B", "Q4_K_M")));
}

/// ts: Ollama does not expose an embedding model as chat-capable when show times out
#[test]
fn ollama_does_not_expose_an_embedding_model_as_chat_capable_when_show_times_out() {
    let fetch = FakeFetch::new(|request| {
        if request.url.ends_with("/api/tags") {
            return ok(
                r#"{"models":[{"model":"nomic-embed-text:latest","details":{"parameter_size":"137M","quantization_level":"F16"}}]}"#,
            );
        }
        Err(FetchError::Timeout)
    });
    let result = discovery(&fetch).discover_ollama_models(&ollama(), &[], Some(80)).unwrap().unwrap();
    assert!(result.models.is_empty());
    assert_eq!(result.metadata("nomic-embed-text:latest"), Some(&tag_only("nomic-embed-text:latest", "137M", "F16")));
}

/// ts: keyless Anthropic discovery omits x-api-key while retaining its protocol version
#[test]
fn keyless_anthropic_discovery_omits_x_api_key_while_retaining_its_protocol_version() {
    let fetch = FakeFetch::new(|request| {
        assert_eq!(request.headers, [("anthropic-version".to_owned(), "2023-06-01".to_owned())]);
        ok(r#"{"data":[]}"#)
    });
    let provider = DiscoveryProvider::new("anthropic-local", "anthropic", "http://127.0.0.1:1234/v1");
    let result = discovery(&fetch).test_connection(&provider, None).unwrap();
    assert_eq!(result, ConnectionTestResult::default());
}

/// ts: hosted onboarding discovery sends provider-native credential headers
#[test]
fn hosted_onboarding_discovery_sends_provider_native_credential_headers() {
    let fetch = FakeFetch::new(|_| ok(r#"{"data":[{"id":"supported-model"}]}"#));
    let d = discovery(&fetch);
    d.test_connection(&DiscoveryProvider::new("openai", "openai", "https://api.openai.com/v1"), Some("openai-secret"))
        .unwrap();
    d.test_connection(
        &DiscoveryProvider::new("anthropic", "anthropic", "https://api.anthropic.com/v1"),
        Some("anthropic-secret"),
    )
    .unwrap();
    let requests: Vec<_> = fetch.requests.lock().unwrap().iter().map(|r| (r.url.clone(), r.headers.clone())).collect();
    let h = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<Vec<_>>();
    assert_eq!(
        requests,
        [
            ("https://api.openai.com/v1/models".to_owned(), h(&[("Authorization", "Bearer openai-secret")])),
            (
                "https://api.anthropic.com/v1/models".to_owned(),
                h(&[("x-api-key", "anthropic-secret"), ("anthropic-version", "2023-06-01")])
            ),
        ]
    );
}

/// ts: generic discovery ignores malformed and blank model identifiers
#[test]
fn generic_discovery_ignores_malformed_and_blank_model_identifiers() {
    let fetch = FakeFetch::new(|_| ok(r#"{"data":[{"id":{}},{"id":42},{"id":"   "},{"id":"  valid-model  "}]}"#));
    let provider = DiscoveryProvider::new("custom:hosted", "openai", "https://provider.example/v1");
    let result = discovery(&fetch).test_connection(&provider, None).unwrap();
    assert_eq!(result.discovered.models, ["valid-model"]);
    assert_eq!(result.model_count, 1);
}

/// ts: credential-bearing discovery rejects redirects and never exposes upstream error bodies
#[test]
fn credential_bearing_discovery_rejects_redirects_and_never_exposes_upstream_error_bodies() {
    let fetch = FakeFetch::new(|_| Ok(FetchResponse::json(401, r#"{"secret":"upstream-account-detail"}"#)));
    let provider = DiscoveryProvider::new("custom:hosted", "openai", "https://provider.example/v1");
    let error = discovery(&fetch).test_connection(&provider, Some("candidate-key")).unwrap_err().to_string();
    assert!(error.contains("rejected those credentials"));
    assert!(!error.contains("upstream-account-detail") && !error.contains("candidate-key"));
    // A redirect is never followed.
    fetch.set(|_| {
        Ok(FetchResponse {
            status: 302,
            headers: vec![("location".into(), "https://elsewhere.example/".into())],
            body: Vec::new(),
        })
    });
    let error = discovery(&fetch).test_connection(&provider, Some("candidate-key")).unwrap_err().to_string();
    assert_eq!(error, "Couldn't reach the provider model endpoint.");
}

/// ts: model discovery bounds response bytes, model count, and identifier length
#[test]
fn model_discovery_bounds_response_bytes_model_count_and_identifier_length() {
    let fetch = FakeFetch::new(|_| {
        Ok(FetchResponse {
            status: 200,
            headers: vec![("content-length".into(), (MAX_MODEL_DISCOVERY_RESPONSE_BYTES + 1).to_string())],
            body: b"{}".to_vec(),
        })
    });
    assert!(
        discovery(&fetch).test_connection(&lm_studio(), None).unwrap_err().to_string().contains("catalog is too large")
    );
    let mut ids: Vec<String> = (0..MAX_DISCOVERED_MODELS + 25).map(|i| format!(r#"{{"id":"model-{i}"}}"#)).collect();
    ids.push(format!(r#"{{"id":"{}"}}"#, "x".repeat(300)));
    let body = format!(r#"{{"data":[{}]}}"#, ids.join(","));
    fetch.set(
        move |request| {
            if request.url.ends_with("/api/v1/models") { Ok(FetchResponse::json(404, "")) } else { ok(&body) }
        },
    );
    let result = discovery(&fetch).test_connection(&lm_studio(), None).unwrap();
    assert_eq!(result.discovered.models.len(), MAX_DISCOVERED_MODELS);
    assert!(!result.discovered.models.iter().any(|id| id.len() > 256));
}

/// ts: normalizes safe provider URLs and rejects credentials or request decorations
#[test]
fn normalizes_safe_provider_urls_and_rejects_credentials_or_request_decorations() {
    assert_eq!(
        normalize_provider_base_url(" https://tailnet.example.ts.net/v1/// ").unwrap(),
        "https://tailnet.example.ts.net/v1"
    );
    assert!(normalize_provider_base_url("https://key:secret@example.test/v1").unwrap_err().contains("API key field"));
    assert!(normalize_provider_base_url("https://example.test/v1?key=secret").unwrap_err().contains("query string"));
    assert!(normalize_provider_base_url("ftp://example.test/v1").unwrap_err().contains("HTTP or HTTPS"));
    for target in [
        "http://169.254.169.254/latest",
        "http://169.254.170.2/credentials",
        "http://metadata.google.internal/v1",
        "http://[fe80::1]/v1",
        "http://[::ffff:169.254.169.254]/v1",
    ] {
        assert!(normalize_provider_base_url(target).unwrap_err().contains("metadata service"), "{target}");
    }
    assert!(assert_onboarding_tailnet_base_url("https://model.tailnet.ts.net/v1").is_ok());
    assert!(assert_onboarding_tailnet_base_url("http://model.tailnet.ts.net:11434/v1").is_ok());
    assert!(assert_onboarding_tailnet_base_url("http://100.64.20.5:11434/v1").is_ok());
    assert!(assert_onboarding_tailnet_base_url("ftp://model.tailnet.ts.net/v1").unwrap_err().contains("HTTP or HTTPS"));
    assert!(
        assert_onboarding_tailnet_base_url("http://foo.100.100.100.200.nip.io/v1").unwrap_err().contains("Tailscale")
    );
    assert!(
        assert_onboarding_tailnet_base_url("http://user:secret@model.tailnet.ts.net/v1")
            .unwrap_err()
            .contains("API key field")
    );
    assert!(
        assert_onboarding_tailnet_base_url("http://model.tailnet.ts.net/v1?key=secret")
            .unwrap_err()
            .contains("query string")
    );
}

/// ts: transport failures never echo credential material
#[test]
fn transport_failures_never_echo_credential_material() {
    let canary = "CANARY_PROVIDER_SECRET";
    let fetch = FakeFetch::new(|request| {
        let authorization = request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map_or("missing", |(_, v)| v.as_str());
        Err(FetchError::Transport(format!("transport rejected {authorization}")))
    });
    let provider = DiscoveryProvider::new("custom:hosted", "openai", "https://provider.example/v1");
    let error = discovery(&fetch).test_connection(&provider, Some(canary)).unwrap_err().to_string();
    assert_eq!(error, "Couldn't reach the provider model endpoint.");
    assert!(!error.contains(canary));
}

/// ts: models.dev lookups retain unknown flags for unmatched model ids
#[test]
fn models_dev_lookups_retain_unknown_flags_for_unmatched_model_ids() {
    assert!(parse_model_catalog(&Value::Null).unwrap_err().contains("must be an object"));
    assert!(parse_model_catalog(&json("[]")).unwrap_err().contains("must be an object"));
    let broken = parse_model_catalog(&json(
        r#"{"broken":{"models":{"unsafe":{"name":"Unsafe","modalities":{"input":{"length":1}}}}}}"#,
    ));
    assert!(broken.unwrap_err().contains("modalities.input must be a string array"));
    let c = catalog(
        r#"{"local":{"models":{"vision-model":{"name":"Vision Model","attachment":true,"tool_call":true,"reasoning":true,"open_weights":true,"modalities":{"input":["text","image"]},"limit":{"context":32000,"output":4096}}}}}"#,
    );
    assert_eq!(
        lookup_catalog_model_info(&c, "lmstudio", "vision-model"),
        ModelInfo {
            name: Some("Vision Model".into()),
            vision: Some(true),
            tool_call: Some(true),
            reasoning: Some(true),
            open_weights: Some(true),
            context_length: Some(32_000.0),
            output_limit: Some(4_096.0),
            input_modalities: Some(vec!["text".into(), "image".into()]),
            ..ModelInfo::new("vision-model", "models-dev", true)
        }
    );
    assert_eq!(
        lookup_catalog_model_info(&ModelCatalog::new(), "ollama", "qwen-local"),
        ModelInfo::new("qwen-local", "fallback", false)
    );
}

/// ts: models.dev lookups prefer exact ids, then the mapped provider, then first occurrence
#[test]
fn models_dev_lookups_prefer_exact_ids_then_the_mapped_provider_then_first_occurrence() {
    let c = catalog(
        r#"{"alpha":{"models":{"Shared-Model":{"name":"Alpha shared"},"vendor/leaf-x":{"name":"Alpha leaf"},"first/dup-leaf":{"name":"Alpha first dup"},"second/dup-leaf":{"name":"Alpha second dup"}}},"openai":{"models":{"a/solo":{"name":"OpenAI solo leaf"},"solo":{"name":"OpenAI solo exact"},"other/leaf-x":{"name":"OpenAI leaf"}}},"beta":{"models":{"shared-model":{"name":"Beta shared"},"dup-leaf":{"name":"Beta exact dup"},"beta-only":{"name":"Beta only","limit":{"context":64000,"output":2000}}}}}"#,
    );
    let name = |p: &str, m: &str| lookup_catalog_model_info(&c, p, m).name.unwrap_or_default();
    assert_eq!(name("unknown", "shared-model"), "Alpha shared");
    assert_eq!(name("unknown", "SHARED-MODEL"), "Alpha shared");
    assert_eq!(name("unknown", "x/leaf-x"), "Alpha leaf");
    assert_eq!(name("unknown", "dup-leaf"), "Beta exact dup");
    assert_eq!(name("unknown", "z/DUP-LEAF"), "Alpha first dup");
    assert_eq!(name("unknown", "q/second/dup-leaf"), "Alpha first dup");
    assert_eq!(name("unknown", "SECOND/dup-leaf"), "Alpha second dup");
    assert_eq!(name("unknown", "beta-only"), "Beta only");
    // The mapped provider's leaf match wins before another provider's exact id.
    assert_eq!(name("openai-codex", "vendor/leaf-x"), "OpenAI leaf");
    // Inside one provider, an exact id wins over an earlier leaf collision.
    assert_eq!(name("openai", "solo"), "OpenAI solo exact");
    assert_eq!(name("openai", "shared-model"), "Alpha shared");
    assert!(!lookup_catalog_model_info(&c, "unknown", "missing").matched);
    // Runtime limits stay scoped to the provider's own catalog entries.
    assert_eq!(resolve_runtime_limits(&c, "beta", "Beta-Only", None).context_window, 64_000.0);
    assert_eq!(
        resolve_runtime_limits(&c, "alpha", "beta-only", None).context_window,
        conservative_runtime_limits().context_window
    );
}

/// ts: models.dev preserves authoritative non-chat families and descriptions
#[test]
fn models_dev_preserves_authoritative_non_chat_families_and_descriptions() {
    let c = catalog(
        r#"{"local":{"models":{"all-mini-lm-l6-v2":{"name":"All-MiniLM-L6-v2","family":"text-embedding"},"nvidia--llama-3.2-nv-embedqa-1b":{"name":"NV EmbedQA","description":"Embedding model for semantic search and retrieval"},"ordinary-chat":{"name":"Ordinary Chat","description":"Chat model that can discuss embedding models"},"voyage/rerank-2.5-lite":{"name":"Voyage Rerank 2.5 Lite","description":"Reranking model for improving retrieval quality"},"black-forest-labs/flux.1-dev":{"name":"FLUX.1 Dev","modalities":{"input":["text"],"output":["image"]}}}}}"#,
    );
    let kind = |m: &str| lookup_catalog_model_info(&c, "lmstudio", m).model_type;
    assert_eq!(kind("all-mini-lm-l6-v2").as_deref(), Some("embedding"));
    assert_eq!(kind("nvidia--llama-3.2-nv-embedqa-1b").as_deref(), Some("embedding"));
    assert_eq!(kind("ordinary-chat"), None);
    assert_eq!(kind("voyage/rerank-2.5-lite").as_deref(), Some("reranker"));
    assert_eq!(kind("black-forest-labs/flux.1-dev").as_deref(), Some("image"));
}

/// ts: models.dev cost and canonical id are display-only metadata on the matched row
#[test]
fn models_dev_cost_and_canonical_id_are_display_only_metadata_on_the_matched_row() {
    let long = "x".repeat(257);
    let c = catalog(&format!(
        r#"{{"openai":{{"models":{{"gpt-priced":{{"name":"GPT Priced","canonical_model_id":"openai/gpt-priced","cost":{{"input":1.25,"output":10,"cache_read":0.125,"cache_write":0,"reasoning":10}},"limit":{{"context":200000,"output":32000}}}},"gpt-partial":{{"name":"GPT Partial","cost":{{"input":0.5,"output":-1,"cache_read":null,"cache_write":"2"}},"canonical_model_id":""}},"gpt-invalid":{{"name":"GPT Invalid","cost":{{"input":-3,"output":"free","cache_read":null}},"canonical_model_id":"{long}"}},"gpt-scalar-cost":{{"name":"GPT Scalar","cost":4,"canonical_model_id":7}},"gpt-plain":{{"name":"GPT Plain"}}}}}}}}"#
    ));
    let info = |m: &str| lookup_catalog_model_info(&c, "openai", m);
    assert_eq!(info("gpt-priced").cost, Some(json(r#"{"input":1.25,"output":10,"cacheRead":0.125,"cacheWrite":0}"#)));
    assert_eq!(info("gpt-priced").canonical_model_id.as_deref(), Some("openai/gpt-priced"));
    assert_eq!(info("gpt-partial").cost, Some(json(r#"{"input":0.5}"#)));
    assert_eq!(info("gpt-partial").canonical_model_id, None);
    for id in ["gpt-invalid", "gpt-scalar-cost", "gpt-plain", "missing"] {
        assert_eq!(info(id).cost, None, "{id} has no cost");
        assert_eq!(info(id).canonical_model_id, None, "{id} has no canonical id");
    }
    // The hosted model-info read carries models.dev's display-only pricing.
    let hosted = resolve_model_info(&c, &CatalogProvider::new("openai", "https://api.openai.com/v1"), "gpt-priced");
    assert_eq!(hosted.cost.as_ref().and_then(|c| c.get("output")).and_then(Value::as_f64), Some(10.0));
    assert_eq!(hosted.canonical_model_id.as_deref(), Some("openai/gpt-priced"));
    // Pricing never changes the runtime limits Pi receives.
    let plain = catalog(
        r#"{"openai":{"models":{"gpt-priced":{"name":"GPT Priced","limit":{"context":200000,"output":32000}}}}}"#,
    );
    assert_eq!(
        resolve_runtime_limits(&c, "openai", "gpt-priced", None),
        resolve_runtime_limits(&plain, "openai", "gpt-priced", None)
    );
}

/// ts: models.dev list prices never reorder the catalog
#[test]
fn models_dev_list_prices_never_reorder_the_catalog() {
    let priced = catalog(
        r#"{"openai":{"models":{"expensive":{"name":"Expensive","cost":{"input":100,"output":200}},"cheap":{"name":"Cheap","cost":{"input":1,"output":2}}}}}"#,
    );
    let plain = catalog(r#"{"openai":{"models":{"expensive":{"name":"Expensive"},"cheap":{"name":"Cheap"}}}}"#);
    let keys = |c: &ModelCatalog| -> Vec<String> {
        c.get("openai").and_then(|p| p.get("models")).and_then(Value::as_object).unwrap().keys().cloned().collect()
    };
    assert_eq!(keys(&priced), keys(&plain));
}

/// ts: runtime limits use provider-scoped bundled metadata with conservative partial fallbacks
#[test]
fn runtime_limits_use_provider_scoped_bundled_metadata_with_conservative_partial_fallbacks() {
    let c = catalog(
        r#"{"google":{"models":{"gemini-2.5-pro":{"name":"Gemini 2.5 Pro","attachment":true,"reasoning":true,"modalities":{"input":["text","image","audio"]},"limit":{"context":1048576,"output":65536}},"gemini-partial":{"name":"Gemini Partial","reasoning":true,"modalities":{"input":["text"]},"limit":{"context":256000}}}}}"#,
    );
    assert_eq!(
        resolve_runtime_limits(&c, "gemini", "gemini-2.5-pro", None),
        limits(1_048_576.0, 65_536.0, true, &["text", "image"])
    );
    assert_eq!(
        resolve_runtime_limits(&c, "gemini", "gemini-partial", None),
        limits(256_000.0, 8_192.0, true, &["text"])
    );
    assert_eq!(resolve_runtime_limits(&c, "custom-openai", "gemini-2.5-pro", None), conservative_runtime_limits());
    assert_eq!(resolve_runtime_limits(&c, "gemini", "missing-model", None), conservative_runtime_limits());
}

/// ts: exact Pi metadata wins field by field over bundled runtime metadata
#[test]
fn exact_pi_metadata_wins_field_by_field_over_bundled_runtime_metadata() {
    let c = catalog(
        r#"{"google":{"models":{"gemini-exact":{"name":"Gemini Exact","attachment":true,"reasoning":true,"limit":{"context":1000000,"output":64000}}}}}"#,
    );
    let exact = RuntimeModelMetadata {
        context_window: Some(2_000_000.0),
        reasoning: Some(false),
        input: Some(vec!["text".into()]),
        ..RuntimeModelMetadata::default()
    };
    assert_eq!(
        resolve_runtime_limits(&c, "gemini", "gemini-exact", Some(&exact)),
        limits(2_000_000.0, 64_000.0, false, &["text"])
    );
}

fn metadata_map(id: &str, metadata: ProviderModelMetadata) -> Option<BTreeMap<String, ProviderModelMetadata>> {
    Some(BTreeMap::from([(id.to_owned(), metadata)]))
}

/// ts: provider-scoped Pi metadata survives proxy routing with discovered overrides
#[test]
fn provider_scoped_pi_metadata_survives_proxy_routing_with_discovered_overrides() {
    let c = catalog(
        r#"{"google":{"models":{"gemini-2.5-pro":{"name":"Gemini 2.5 Pro","attachment":true,"reasoning":true,"limit":{"context":1048576,"output":65536}}}}}"#,
    );
    let canonical = CatalogProvider {
        kind: Some("openai".into()),
        ..CatalogProvider::new("gemini", "https://generativelanguage.googleapis.com/v1beta/openai")
    };
    let edited = CatalogProvider {
        base_url: "https://models.example.test/v1".into(),
        model_metadata: metadata_map(
            "gemini-2.5-pro",
            ProviderModelMetadata {
                vision: Some(false),
                reasoning: Some(false),
                context_length: Some(16_384.0),
                ..ProviderModelMetadata::new("provider")
            },
        ),
        ..canonical.clone()
    };
    let pi_exact = RuntimeModelMetadata {
        context_window: Some(1_048_576.0),
        max_tokens: Some(65_536.0),
        reasoning: Some(true),
        input: Some(vec!["text".into(), "image".into()]),
        ..RuntimeModelMetadata::default()
    };
    let text_only = RuntimeModelMetadata { input: Some(vec!["text".into()]), ..pi_exact.clone() };
    assert_eq!(
        resolve_provider_runtime_limits(&c, &canonical, "gemini-2.5-pro", Some(&text_only)),
        limits(1_048_576.0, 65_536.0, true, &["text"])
    );
    assert_eq!(
        resolve_provider_runtime_limits(&c, &edited, "gemini-2.5-pro", Some(&pi_exact)),
        limits(16_384.0, 65_536.0, false, &["text"])
    );
    let custom = CatalogProvider {
        kind: Some("openai".into()),
        ..CatalogProvider::new("custom-openai", "https://models.example.test/v1")
    };
    assert_eq!(
        resolve_provider_runtime_limits(&c, &custom, "gemini-2.5-pro", Some(&pi_exact)),
        conservative_runtime_limits()
    );
}

/// ts: connection-bound discovery enables local vision without trusting a colliding catalog id
#[test]
fn connection_bound_discovery_enables_local_vision_without_trusting_a_colliding_catalog_id() {
    let c = catalog(
        r#"{"google":{"models":{"gemini-2.5-pro":{"name":"Gemini 2.5 Pro","attachment":false,"reasoning":false,"limit":{"context":1048576,"output":65536}}}}}"#,
    );
    let local = CatalogProvider {
        kind: Some("openai".into()),
        model_metadata: metadata_map(
            "gemini-2.5-pro",
            ProviderModelMetadata {
                vision: Some(true),
                reasoning: Some(true),
                context_length: Some(32_768.0),
                ..ProviderModelMetadata::new("lmstudio")
            },
        ),
        ..CatalogProvider::new("lmstudio", "http://localhost:1234/v1")
    };
    assert_eq!(
        resolve_provider_runtime_limits(&c, &local, "gemini-2.5-pro", None),
        limits(32_768.0, 8_192.0, true, &["text", "image"])
    );
}

/// ts: bundled catalog loader fails closed and shares one concurrent load
#[test]
fn bundled_catalog_loader_fails_closed_and_shares_one_concurrent_load() {
    let attempts = Arc::new(Mutex::new(0));
    let errors: Arc<Mutex<Vec<String>>> = Arc::default();
    let (a, e) = (attempts.clone(), errors.clone());
    let missing = model_catalog_loader(
        move || {
            *a.lock().unwrap() += 1;
            Err("missing".into())
        },
        move |error| e.lock().unwrap().push(error.to_owned()),
    );
    let (first, second, third) = (missing(), missing(), missing());
    assert!(first.is_empty());
    assert!(Arc::ptr_eq(&first, &second) && Arc::ptr_eq(&first, &third));
    assert_eq!(*attempts.lock().unwrap(), 1);
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert_eq!(resolve_runtime_limits(&first, "gemini", "gemini-2.5-pro", None), conservative_runtime_limits());

    let malformed = model_catalog_loader(
        || Ok(json(r#"{"google":{"models":{"broken":{"name":"","limit":{"context":"many"}}}}}"#)),
        |_| {},
    );
    assert!(malformed().is_empty());
    let throwing = model_catalog_loader(|| Err("unavailable".into()), |_| panic!("diagnostic failed"));
    assert!(throwing().is_empty());
}

/// ts: local discovery metadata takes precedence over catalog metadata
#[test]
fn local_discovery_metadata_takes_precedence_over_catalog_metadata() {
    let c = catalog(
        r#"{"google":{"models":{"gemma-4-e2b":{"name":"Hosted Gemma","attachment":false,"tool_call":false,"reasoning":false,"open_weights":true,"limit":{"context":32768,"output":8192}}}}}"#,
    );
    let provider = CatalogProvider {
        model_metadata: metadata_map(
            "google/gemma-4-e2b",
            ProviderModelMetadata {
                name: Some("Gemma 4 E2B MLX".into()),
                model_type: Some("llm".into()),
                vision: Some(true),
                tool_call: Some(true),
                reasoning: Some(true),
                context_length: Some(131_072.0),
                parameter_count: Some("4B-A2B".into()),
                format: Some("MLX 4-bit".into()),
                ..ProviderModelMetadata::new("lmstudio")
            },
        ),
        ..CatalogProvider::new("lmstudio", "http://localhost:1234/v1")
    };
    let info = resolve_model_info(&c, &provider, "google/gemma-4-e2b");
    assert_eq!(info.metadata_source, "local");
    assert_eq!(info.name.as_deref(), Some("Gemma 4 E2B MLX"));
    assert_eq!(info.context_length, Some(131_072.0));
    assert_eq!(info.vision, Some(true));
    assert_eq!(info.tool_call, Some(true));
    assert_eq!(info.parameter_count.as_deref(), Some("4B-A2B"));
    assert_eq!(info.output_limit, Some(8_192.0));
    assert_eq!(info.open_weights, Some(true));
}

/// ts: catalog non-chat types survive a local provider's generic LLM classification
#[test]
fn catalog_non_chat_types_survive_a_local_providers_generic_llm_classification() {
    let c = catalog(
        r#"{"local":{"models":{"opaque-embedding":{"name":"Opaque Embedding","family":"text-embedding"},"voyage/rerank-2.5-lite":{"name":"Voyage Rerank 2.5 Lite","description":"Reranking model for improving retrieval quality"}}}}"#,
    );
    let llm = || ProviderModelMetadata { model_type: Some("llm".into()), ..ProviderModelMetadata::new("lmstudio") };
    let provider = CatalogProvider {
        model_metadata: Some(BTreeMap::from([
            ("opaque-embedding".to_owned(), llm()),
            ("voyage/rerank-2.5-lite".to_owned(), llm()),
        ])),
        ..CatalogProvider::new("lmstudio", "http://localhost:1234/v1")
    };
    assert_eq!(resolve_model_info(&c, &provider, "opaque-embedding").model_type.as_deref(), Some("embedding"));
    assert_eq!(resolve_model_info(&c, &provider, "voyage/rerank-2.5-lite").model_type.as_deref(), Some("reranker"));
}

/// ts: runtime metadata stays offline and only models.dev data is packaged
///
/// The packaged snapshot half: the release models.dev snapshot parses and resolves Gemini's
/// limits. The TS source and package.json greps have no Rust counterpart; the no-network half is
/// `tests/no_network.rs`.
#[test]
fn runtime_metadata_stays_offline_and_only_models_dev_data_is_packaged() {
    let snapshot = aiden_json::parse(&aiden_testkit::repo_file("resources/model-capabilities.json")).unwrap();
    let c = parse_model_catalog(&snapshot).unwrap();
    let named = c
        .values()
        .flat_map(|p| {
            p.get("models").and_then(Value::as_object).into_iter().flat_map(|m| m.values().cloned().collect::<Vec<_>>())
        })
        .filter(|m| m.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty()))
        .count();
    assert!(named > 0, "the release snapshot should include model display names");
    // v0.75.0 also says that the model reads PDF files (models.test.ts).
    assert_eq!(
        resolve_runtime_limits(&c, "gemini", "gemini-2.5-pro", None),
        limits(1_048_576.0, 65_536.0, true, &["text", "image", "pdf"])
    );
}

/// ts: Google discovery validates the native endpoint and returns only Pi-supported models
#[test]
fn google_discovery_validates_the_native_endpoint_and_returns_only_pi_supported_models() {
    let fetch = FakeFetch::new(|request| {
        assert_eq!(request.headers, vec![("x-goog-api-key".to_owned(), "google-key".to_owned())]);
        assert_eq!(request.redirect, Some("error"));
        if request.url.ends_with("pageSize=1000") {
            return ok(
                r#"{"models":[{"name":"models/gemini-embedding-001","supportedGenerationMethods":["embedContent"]},{"name":"models/unpinned-future-model","supportedGenerationMethods":["generateContent"]}],"nextPageToken":"second page"}"#,
            );
        }
        assert_eq!(
            request.url,
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=second+page"
        );
        ok(
            r#"{"models":[{"name":"models/gemini-3.5-flash","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-2.5-pro","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-2.0-flash","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-1.5-pro","supportedGenerationMethods":["generateContent"]}]}"#,
        )
    });
    let result = discovery(&fetch)
        .test_connection(
            &DiscoveryProvider::new("google", "openai", "https://generativelanguage.googleapis.com/v1beta"),
            Some("google-key"),
        )
        .unwrap();
    assert_eq!(result.discovered.models, ["gemini-3.5-flash"]);
    assert_eq!(result.model_count, 1);
    let metadata = result.discovered.metadata("gemini-3.5-flash").unwrap();
    assert_eq!(metadata.reasoning, Some(true));
    assert_eq!(metadata.vision, Some(true));
    assert_eq!(fetch.requests.lock().unwrap().len(), 2);
}
