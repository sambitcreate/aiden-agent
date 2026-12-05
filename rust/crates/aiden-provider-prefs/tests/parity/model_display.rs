//! port-of: renderer/lib/model-display.test.ts

use aiden_provider_prefs::model_display::{ModelDisplay, humanize_model_id, resolve_model_display};
use aiden_provider_prefs::types::ModelInfo;

fn display(label: &str, format: Option<&str>) -> ModelDisplay {
    ModelDisplay { label: label.to_owned(), format: format.map(str::to_owned) }
}

/// ts: prefers the canonical models.dev name without changing the provider model id
#[test]
fn prefers_the_canonical_models_dev_name_without_changing_the_provider_model_id() {
    let info = ModelInfo { name: Some("Claude Fable 5".to_owned()), ..ModelInfo::new("x", "models-dev", true) };
    assert_eq!(resolve_model_display("anthropic/claude-fable-5", Some(&info)), display("Claude Fable 5", None));
}

/// ts: humanizes unlisted hosted model identifiers
#[test]
fn humanizes_unlisted_hosted_model_identifiers() {
    assert_eq!(humanize_model_id("openai/gpt-4o-mini"), "GPT 4o Mini");
    assert_eq!(humanize_model_id("claude-3-7-sonnet-latest"), "Claude 3.7 Sonnet Latest");
    assert_eq!(humanize_model_id("claude-sonnet-4-20250514"), "Claude Sonnet 4");
}

/// ts: separates local format tags from a readable fallback name
#[test]
fn separates_local_format_tags_from_a_readable_fallback_name() {
    assert_eq!(
        resolve_model_display("lmstudio-community/Qwen2.5-Coder-7B-Instruct-GGUF", None),
        display("Qwen 2.5 Coder 7B Instruct", Some("GGUF"))
    );
    assert_eq!(resolve_model_display("llama3.2:8b-q4_K_M", None), display("Llama 3.2 8B", Some("Q4_K_M")));
    assert_eq!(resolve_model_display("gemma4-26b-a4b-qat", None), display("Gemma 4 26B A4B QAT", None));
    assert_eq!(resolve_model_display("qwen3.6-27b-mtp-ud-mlx", None), display("Qwen 3.6 27B MTP UD", Some("MLX")));
}
