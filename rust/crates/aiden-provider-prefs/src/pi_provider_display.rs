//! Port of `renderer/lib/pi-provider-display.ts`: the featured first view of Pi-native
//! providers and provider/product icon slugs.

/// `FEATURED_PI_PROVIDER_IDS`, in product order.
pub const FEATURED_PI_PROVIDER_IDS: [&str; 12] = [
    "openai",
    "anthropic",
    "google",
    "xai",
    "concentrate",
    "openrouter",
    "deepseek",
    "vercel-ai-gateway",
    "opencode",
    "opencode-go",
    "zai-coding-cn",
    "kimi-coding",
];

/// `PROVIDER_ICON_SLUGS`: every bundled `renderer/assets/provider-logos/<slug>.svg`.
pub const PROVIDER_ICON_SLUGS: [&str; 43] = [
    "amazon-bedrock",
    "ant-ling",
    "anthropic",
    "antigravity",
    "apple-foundation-models",
    "azure-openai-responses",
    "cerebras",
    "claude",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "concentrate",
    "deepseek",
    "fireworks",
    "github-copilot",
    "google",
    "google-vertex",
    "grok",
    "groq",
    "huggingface",
    "kimi-coding",
    "lmstudio",
    "minimax",
    "minimax-cn",
    "mistral",
    "moonshotai",
    "moonshotai-cn",
    "nvidia",
    "ollama",
    "openai",
    "openai-codex",
    "opencode",
    "opencode-go",
    "openrouter",
    "tailscale",
    "together",
    "vercel-ai-gateway",
    "xai",
    "xiaomi",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "zai",
    "zai-coding-cn",
];

/// `/^custom:<name>(?:-(?:[2-9]|[1-9]\d+))?$/`: a numeric collision sibling from 2 up.
fn is_custom_local(provider_id: &str, name: &str) -> bool {
    let Some(rest) = provider_id.strip_prefix("custom:").and_then(|r| r.strip_prefix(name)) else { return false };
    if rest.is_empty() {
        return true;
    }
    let Some(n) = rest.strip_prefix('-') else { return false };
    let bytes = n.as_bytes();
    !bytes.is_empty()
        && bytes.iter().all(u8::is_ascii_digit)
        && if bytes.len() == 1 { bytes[0] >= b'2' } else { bytes[0] != b'0' }
}

/// `resolveProviderIconSlug`: product marks for Claude/Grok models, provider marks otherwise,
/// and nothing for unknown custom or future providers.
pub fn resolve_provider_icon_slug(provider_id: &str, model_id: Option<&str>) -> Option<&'static str> {
    let provider = aiden_shared::js::trim(provider_id).to_lowercase();
    let model = model_id.map(|m| aiden_shared::js::trim(m).to_lowercase()).unwrap_or_default();
    if provider == "anthropic" && model.contains("claude") {
        return Some("claude");
    }
    if provider == "xai" && model.contains("grok") {
        return Some("grok");
    }
    if is_custom_local(&provider, "lmstudio") {
        return Some("lmstudio");
    }
    if is_custom_local(&provider, "ollama") {
        return Some("ollama");
    }
    let alias = match provider.as_str() {
        "gemini" => Some("google"),
        "azure" => Some("azure-openai-responses"),
        "lm-studio" => Some("lmstudio"),
        "moonshot" => Some("moonshotai"),
        _ => None,
    };
    alias.or_else(|| PROVIDER_ICON_SLUGS.iter().copied().find(|slug| *slug == provider))
}

/// `splitPiBuiltinProviders`: featured providers in product order, everything else under More
/// in catalog order.
pub fn split_pi_builtin_providers<T: Clone>(providers: &[T], id: impl Fn(&T) -> &str) -> (Vec<T>, Vec<T>) {
    let featured = FEATURED_PI_PROVIDER_IDS
        .iter()
        .filter_map(|fid| providers.iter().rev().find(|p| id(p) == *fid).cloned())
        .collect();
    let more = providers.iter().filter(|p| !FEATURED_PI_PROVIDER_IDS.contains(&id(p))).cloned().collect();
    (featured, more)
}
