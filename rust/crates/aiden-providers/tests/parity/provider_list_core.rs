//! port-of: main/services/provider-list-core.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_providers::provider_list::*;

fn legacy() -> Provider {
    Provider {
        id: "openai".into(),
        kind: "openai".into(),
        label: "OpenAI".into(),
        base_url: "https://api.openai.com/v1".into(),
        models: vec!["gpt-4.1".into()],
        default_model: Some("gpt-4.1".into()),
        needs_key: true,
        is_preset: Some(true),
        has_key: true,
        ..Provider::default()
    }
}

fn model(id: &str, name: &str, context: f64, levels: &[&str]) -> CodexModelSummary {
    CodexModelSummary {
        id: id.into(),
        name: name.into(),
        api: "openai-codex-responses".into(),
        reasoning: true,
        vision: true,
        context_window: context,
        max_tokens: 128_000.0,
        thinking_levels: levels.iter().map(|l| (*l).to_owned()).collect(),
    }
}

fn snapshot(configured: bool) -> CodexProviderSnapshot {
    CodexProviderSnapshot {
        configured,
        needs_attention: false,
        models: vec![
            model("gpt-5.4", "GPT-5.4", 272_000.0, &["low", "medium", "high", "xhigh"]),
            model("gpt-5.6-sol", "GPT-5.6 Sol", 372_000.0, &["low", "medium", "high", "xhigh", "max"]),
        ],
    }
}

fn metadata(name: &str, levels: &[&str], context: f64) -> ProviderModelMetadata {
    ProviderModelMetadata {
        name: Some(name.into()),
        model_type: Some("llm".into()),
        vision: Some(true),
        tool_call: Some(true),
        reasoning: Some(true),
        thinking_levels: Some(levels.iter().map(|l| (*l).to_owned()).collect()),
        context_length: Some(context),
        ..ProviderModelMetadata::new("provider")
    }
}

/// ts: exposes the virtual Codex provider only for configured OAuth
#[test]
fn exposes_the_virtual_codex_provider_only_for_configured_oauth() {
    assert_eq!(merge_codex_provider(&[legacy()], Some(&snapshot(false))), [legacy()]);
    let attention = CodexProviderSnapshot { needs_attention: true, ..snapshot(true) };
    assert_eq!(merge_codex_provider(&[legacy()], Some(&attention)), [legacy()]);

    let merged = merge_codex_provider(&[legacy()], Some(&snapshot(true)));
    assert_eq!(merged.len(), 2);
    let expected = Provider {
        id: "openai-codex".into(),
        kind: "openai".into(),
        label: "ChatGPT / Codex".into(),
        base_url: "https://chatgpt.com/backend-api".into(),
        models: vec!["gpt-5.4".into(), "gpt-5.6-sol".into()],
        model_metadata: Some(BTreeMap::from([
            ("gpt-5.4".to_owned(), metadata("GPT-5.4", &["low", "medium", "high", "xhigh"], 272_000.0)),
            ("gpt-5.6-sol".to_owned(), metadata("GPT-5.6 Sol", &["low", "medium", "high", "xhigh", "max"], 372_000.0)),
        ])),
        default_model: Some("gpt-5.4".into()),
        needs_key: true,
        is_preset: Some(true),
        is_builtin: Some(true),
        has_key: true,
        can_logout: Some(true),
        ..Provider::default()
    };
    assert_eq!(merged[1], expected);
}

/// ts: Codex starts on Pi's default model when ChatGPT serves it, otherwise on its first model
#[test]
fn codex_starts_on_pis_default_model_when_chatgpt_serves_it_otherwise_on_its_first_model() {
    let served = snapshot(true);
    let sol = CodexModelSummary { id: "gpt-6.2-sol".into(), name: "GPT-6.2 Sol".into(), ..served.models[1].clone() };
    let with_sol = CodexProviderSnapshot { models: [served.models.clone(), vec![sol]].concat(), ..served.clone() };
    assert_eq!(merge_codex_provider(&[], Some(&with_sol))[0].default_model.as_deref(), Some("gpt-6.2-sol"));
    // An account or cached catalog without Pi's default still gets a usable model.
    assert_eq!(merge_codex_provider(&[], Some(&served))[0].default_model.as_deref(), Some("gpt-5.4"));
}

/// ts: filters reserved stored collisions and rejects generic credential management
#[test]
fn filters_reserved_stored_collisions_and_rejects_generic_credential_management() {
    let collision = Provider { id: "openai-codex".into(), label: "Unsafe custom collision".into(), ..legacy() };
    assert_eq!(merge_codex_provider(&[collision, legacy()], None), [legacy()]);
    assert!(assert_mutable_provider_id("openai-codex").unwrap_err().contains("built-in sign-in"));
    assert!(assert_mutable_provider_id("custom-provider").is_ok());
}

/// ts: distinguishes OpenCode Go from OpenCode Zen
#[test]
fn distinguishes_opencode_go_from_opencode_zen() {
    assert_eq!(provider_display_label("opencode-go", "OpenCode Zen Go"), "OpenCode Go");
    assert_eq!(provider_display_label("opencode", "OpenCode Zen"), "OpenCode Zen");
    assert_eq!(provider_display_label("openai", "OpenAI"), "OpenAI");
}

type Listener = Box<dyn Fn(bool) + Send + Sync>;

/// ts: forwards each main-process Codex status signal to the global renderer channel
#[test]
fn forwards_each_main_process_codex_status_signal_to_the_global_renderer_channel() {
    let listener: Arc<Mutex<Option<Listener>>> = Arc::default();
    let unsubscribed = Arc::new(Mutex::new(false));
    let authority = Arc::new(Mutex::new(0));
    let events: Arc<Mutex<Vec<(String, CodexProviderStatusChangedEvent)>>> = Arc::default();
    let (slot, flag, sink, count) = (listener.clone(), unsubscribed.clone(), events.clone(), authority.clone());
    let unsubscribe = forward_codex_provider_status_changes(
        move |next| {
            *slot.lock().unwrap() = Some(next);
            Box::new(move || *flag.lock().unwrap() = true)
        },
        move |channel, event| sink.lock().unwrap().push((channel.to_owned(), event)),
        move || *count.lock().unwrap() += 1,
    );
    let call = |v| (listener.lock().unwrap().as_ref().unwrap())(v);
    call(false);
    call(true);
    let event = |needs_attention| {
        (
            "providers:auth:status-changed".to_owned(),
            CodexProviderStatusChangedEvent { provider_id: "openai-codex", needs_attention },
        )
    };
    assert_eq!(*events.lock().unwrap(), [event(false), event(true)]);
    assert_eq!(*authority.lock().unwrap(), 2);
    unsubscribe();
    assert!(*unsubscribed.lock().unwrap());
}
