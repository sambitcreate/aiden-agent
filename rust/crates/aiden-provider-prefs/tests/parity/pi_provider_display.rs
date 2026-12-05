//! port-of: renderer/lib/pi-provider-display.test.ts

use aiden_provider_prefs::pi_provider_display::{
    FEATURED_PI_PROVIDER_IDS, PROVIDER_ICON_SLUGS, resolve_provider_icon_slug, split_pi_builtin_providers,
};

fn split(ids: &[&str]) -> (Vec<String>, Vec<String>) {
    let providers: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
    split_pi_builtin_providers(&providers, |p| p.as_str())
}

/// ts: keeps the selected Pi providers first in product order and puts every other provider under More
#[test]
fn keeps_the_selected_pi_providers_first_in_product_order_and_puts_every_other_provider_under_more() {
    let (featured, more) = split(&[
        "cloudflare-workers-ai",
        "concentrate",
        "opencode-go",
        "groq",
        "openai",
        "mistral",
        "zai-coding-cn",
        "amazon-bedrock",
        "opencode",
        "kimi-coding",
        "anthropic",
    ]);
    assert_eq!(
        featured,
        ["openai", "anthropic", "concentrate", "opencode", "opencode-go", "zai-coding-cn", "kimi-coding"]
    );
    assert_eq!(more, ["cloudflare-workers-ai", "groq", "mistral", "amazon-bedrock"]);
}

/// ts: safely places a Pi provider added after this release under More
#[test]
fn safely_places_a_pi_provider_added_after_this_release_under_more() {
    let (featured, more) = split(&[FEATURED_PI_PROVIDER_IDS[0], "future-pi-provider"]);
    assert_eq!(featured, ["openai"]);
    assert_eq!(more, ["future-pi-provider"]);
}

/// ts: resolves provider logos without branding unknown custom or future providers
#[test]
fn resolves_provider_logos_without_branding_unknown_custom_or_future_providers() {
    let slug = |id: &str| resolve_provider_icon_slug(id, None);
    assert_eq!(slug("openai"), Some("openai"));
    // Agent-backed providers get their own mark, not the generic Google one.
    assert_eq!(slug("antigravity"), Some("antigravity"));
    assert_eq!(slug("concentrate"), Some("concentrate"));
    assert_eq!(slug("together"), Some("together"));
    assert_eq!(slug("custom:lmstudio"), Some("lmstudio"));
    assert_eq!(slug("custom:ollama"), Some("ollama"));
    assert_eq!(slug("gemini"), Some("google"));
    assert_eq!(slug("moonshot"), Some("moonshotai"));
    assert_eq!(slug("radius"), None);
    assert_eq!(slug("custom:connection-abc"), None);
    assert_eq!(slug("future-pi-provider"), None);
}

/// ts: numeric local-provider collision siblings retain their product logos
#[test]
fn numeric_local_provider_collision_siblings_retain_their_product_logos() {
    let slug = |id: &str| resolve_provider_icon_slug(id, None);
    assert_eq!(slug("custom:lmstudio-2"), Some("lmstudio"));
    assert_eq!(slug("custom:lmstudio-10"), Some("lmstudio"));
    assert_eq!(slug("custom:ollama-2"), Some("ollama"));
    assert_eq!(slug("custom:ollama-42"), Some("ollama"));
    assert_eq!(slug("custom:lmstudio-1"), None);
    assert_eq!(slug("custom:lmstudio-02"), None);
    assert_eq!(slug("custom:ollama-copy"), None);
}

/// ts: uses product marks for Claude and Grok models while keeping provider marks elsewhere
#[test]
fn uses_product_marks_for_claude_and_grok_models_while_keeping_provider_marks_elsewhere() {
    assert_eq!(resolve_provider_icon_slug("anthropic", None), Some("anthropic"));
    assert_eq!(resolve_provider_icon_slug("anthropic", Some("claude-sonnet-4")), Some("claude"));
    assert_eq!(resolve_provider_icon_slug("xai", None), Some("xai"));
    assert_eq!(resolve_provider_icon_slug("xai", Some("grok-4-fast")), Some("grok"));
    assert_eq!(resolve_provider_icon_slug("tailscale", None), Some("tailscale"));
    assert_eq!(resolve_provider_icon_slug("openrouter", Some("anthropic/claude-sonnet-4")), Some("openrouter"));
    assert_eq!(resolve_provider_icon_slug("opencode", Some("anthropic/claude-sonnet-4")), Some("opencode"));
    assert_eq!(resolve_provider_icon_slug("custom:connection-abc", Some("anthropic/claude-sonnet-4")), None);
}

/// ts: bundled provider icons stay compact, vector-only, and complete for mapped slugs
#[test]
fn bundled_provider_icons_stay_compact_vector_only_and_complete_for_mapped_slugs() {
    for slug in PROVIDER_ICON_SLUGS {
        // `repo_path` panics unless the asset exists and is tracked.
        aiden_testkit::repo_path(&format!("renderer/assets/provider-logos/{slug}.svg"));
    }
    let first = aiden_testkit::repo_path(&format!("renderer/assets/provider-logos/{}.svg", PROVIDER_ICON_SLUGS[0]));
    let directory = first.parent().unwrap().to_path_buf();
    let forbidden = regex::Regex::new(r"(?i)<(?:foreignObject|image|script)\b|\bon\w+\s*=|data:image").unwrap();
    let view_box = regex::Regex::new(r#"(?i)\bviewBox=["']\s*([^"']+)"#).unwrap();
    for entry in std::fs::read_dir(&directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("svg") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(!forbidden.is_match(&source), "{name} must remain an isolated vector asset");
        let numbers: Vec<f64> = view_box
            .captures(&source)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().split_whitespace().map(|n| n.parse::<f64>().unwrap_or(f64::NAN)).collect())
            .unwrap_or_default();
        assert_eq!(numbers.len(), 4, "{name} needs a viewBox");
        let (width, height) = (numbers[2], numbers[3]);
        assert!(width > 0.0 && height > 0.0, "{name} needs positive dimensions");
        assert!((width / height).max(height / width) <= 2.0, "{name} must use a compact logomark viewBox");
    }
}

/// ts: Azure retains its provider artwork after the Pi identity rename
#[test]
fn azure_retains_its_provider_artwork_after_the_pi_identity_rename() {
    assert_eq!(resolve_provider_icon_slug("azure", None), Some("azure-openai-responses"));
    assert_eq!(resolve_provider_icon_slug("azure-openai-responses", None), Some("azure-openai-responses"));
}
