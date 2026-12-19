//! port-of: main/services/local-runtime-status.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_provider_prefs::types::Provider;
use aiden_providers::http::FetchResponse;
use aiden_providers::local_runtime_status::LocalModelLoadState::{Loaded, Unknown, Unloaded};
use aiden_providers::local_runtime_status::{
    LocalModelLoadEvent, LocalModelLoadMonitor, local_model_ids_match, normalize_local_model_id,
    parse_lm_studio_models_loaded, parse_ollama_ps_loaded,
};

use crate::support::FakeFetch;

/// ts: normalizes :latest suffixes for local model ids
#[test]
fn normalizes_latest_suffixes_for_local_model_ids() {
    assert_eq!(normalize_local_model_id("gemma4:latest"), "gemma4");
    assert!(local_model_ids_match("gemma4", "gemma4:latest"));
    assert!(!local_model_ids_match("qwen2.5:7b", "qwen2.5:7b-instruct"));
    assert!(local_model_ids_match("foo:bar", "foo:bar:baz"));
}

/// ts: parses Ollama /api/ps loaded models
#[test]
fn parses_ollama_api_ps_loaded_models() {
    let running = json!({ "models": [
        { "name": "gemma4", "model": "gemma4", "size_vram": 1 },
        { "name": "other:latest", "model": "other:latest" }
    ] });
    assert_eq!(parse_ollama_ps_loaded(&running, "gemma4:latest"), Loaded);
    assert_eq!(parse_ollama_ps_loaded(&json!({ "models": [] }), "gemma4"), Unloaded);
    assert_eq!(parse_ollama_ps_loaded(&json!({ "models": "nope" }), "gemma4"), Unknown);
    assert_eq!(parse_ollama_ps_loaded(&Value::Null, "gemma4"), Unknown);
}

/// ts: parses LM Studio v0 model state
#[test]
fn parses_lm_studio_v0_model_state() {
    let listing = json!({ "data": [
        { "id": "google/gemma-3-4b", "state": "not-loaded" },
        { "id": "meta-llama-3.1-8b-instruct", "state": "loaded" }
    ] });
    assert_eq!(parse_lm_studio_models_loaded(&listing, "meta-llama-3.1-8b-instruct"), Loaded);
    let idle = json!({ "data": [{ "id": "google/gemma-3-4b", "state": "not-loaded" }] });
    assert_eq!(parse_lm_studio_models_loaded(&idle, "google/gemma-3-4b"), Unloaded);
    let other = json!({ "data": [{ "id": "other", "state": "loaded" }] });
    assert_eq!(parse_lm_studio_models_loaded(&other, "missing-model"), Unloaded);
}

/// ts: parses LM Studio v1 loaded_instances
#[test]
fn parses_lm_studio_v1_loaded_instances() {
    let loaded = json!({ "models": [{ "key": "gemma-4-26b-a4b", "loaded_instances": [{ "id": "inst-1" }] }] });
    assert_eq!(parse_lm_studio_models_loaded(&loaded, "gemma-4-26b-a4b"), Loaded);
    let idle = json!({ "models": [{ "key": "gemma-4-26b-a4b", "loaded_instances": [] }] });
    assert_eq!(parse_lm_studio_models_loaded(&idle, "gemma-4-26b-a4b"), Unloaded);
}

/// The monitor the parsers feed (`startLocalModelLoadMonitor`, untested in TS): one loading and
/// one ready report, and the hosted provider is never probed.
#[test]
fn the_load_monitor_reports_loading_once_then_ready_and_never_probes_a_hosted_provider() {
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let fetch = FakeFetch::new(move |_| {
        let warm = counted.fetch_add(1, Ordering::SeqCst) >= 2;
        Ok(FetchResponse::json(200, if warm { r#"{"models":[{"name":"gemma4"}]}"# } else { r#"{"models":[]}"# }))
    });
    let start = |provider: Provider| {
        let (sender, events) = mpsc::channel();
        let monitor = LocalModelLoadMonitor::start(
            Arc::new(fetch.clone()),
            provider,
            "gemma4".to_owned(),
            Duration::from_millis(1),
            Arc::new(move |event| sender.send(event).unwrap()),
        );
        (monitor, events)
    };
    let ollama = Provider {
        id: "ollama".to_owned(),
        base_url: "http://127.0.0.1:11434/v1".to_owned(),
        deployment: Some("local".to_owned()),
        ..Provider::default()
    };
    let (monitor, events) = start(ollama.clone());
    assert_eq!(events.recv_timeout(Duration::from_secs(10)).unwrap(), LocalModelLoadEvent::Loading);
    assert_eq!(events.recv_timeout(Duration::from_secs(10)).unwrap(), LocalModelLoadEvent::Ready);
    monitor.finish();
    assert!(events.try_recv().is_err(), "ready is reported once");
    assert_eq!(fetch.urls()[0], "http://127.0.0.1:11434/api/ps");

    let probes = fetch.urls().len();
    let hosted =
        Provider { base_url: "https://models.example/v1".to_owned(), deployment: Some("hosted".to_owned()), ..ollama };
    let (_monitor, events) = start(hosted);
    assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
    assert_eq!(fetch.urls().len(), probes);
}
