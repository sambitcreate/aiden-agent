//! `env-api-keys.ts` (pi-ai 1.10.0): the environment variables Pi reads a built-in provider's API
//! key from (`getApiKeyEnvVars`, `findEnvKeys`, `getEnvApiKey`).
//!
//! Ambient credentials that are not an API key (Vertex ADC, Bedrock IAM/profile credentials) are
//! not ported: they resolve no string key here, so those providers need a stored credential.

/// `ANTHROPIC_AUTH_TOKEN`: listed for discovery, but never returned as an API key (requests pass it
/// as `Authorization: Bearer`).
pub const ANTHROPIC_AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
/// `ANTHROPIC_OAUTH_TOKEN`.
pub const ANTHROPIC_OAUTH_TOKEN_ENV: &str = "ANTHROPIC_OAUTH_TOKEN";
/// `ANTHROPIC_API_KEY`.
pub const ANTHROPIC_API_KEY_ENV: &str = "ANTHROPIC_API_KEY";

/// Each provider with the variables Pi reads its key from, in Pi's lookup order.
const API_KEY_ENV_VARS: &[(&str, &[&str])] = &[
    ("github-copilot", &["COPILOT_GITHUB_TOKEN"]),
    ("anthropic", &[ANTHROPIC_AUTH_TOKEN_ENV, ANTHROPIC_OAUTH_TOKEN_ENV, ANTHROPIC_API_KEY_ENV]),
    ("ant-ling", &["ANT_LING_API_KEY"]),
    ("qwen-token-plan", &["QWEN_TOKEN_PLAN_TEAM_API_KEY", "QWEN_TOKEN_PLAN_API_KEY"]),
    ("qwen-token-plan-cn", &["QWEN_TOKEN_PLAN_TEAM_CN_API_KEY", "QWEN_TOKEN_PLAN_CN_API_KEY"]),
    ("qwen-token-plan-individual", &["QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY", "QWEN_TOKEN_PLAN_API_KEY"]),
    ("qwen-token-plan-individual-cn", &["QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY", "QWEN_TOKEN_PLAN_CN_API_KEY"]),
    ("openai", &["OPENAI_API_KEY"]),
    ("azure", &["AZURE_OPENAI_API_KEY"]),
    ("nvidia", &["NVIDIA_API_KEY"]),
    ("deepseek", &["DEEPSEEK_API_KEY"]),
    ("google", &["GEMINI_API_KEY"]),
    ("google-vertex", &["GOOGLE_CLOUD_API_KEY"]),
    ("groq", &["GROQ_API_KEY"]),
    ("cerebras", &["CEREBRAS_API_KEY"]),
    ("xai", &["XAI_API_KEY"]),
    ("typesafe", &["TYPESAFE_API_KEY"]),
    ("radius", &["RADIUS_API_KEY"]),
    ("openrouter", &["OPENROUTER_API_KEY"]),
    ("vercel-ai-gateway", &["AI_GATEWAY_API_KEY"]),
    ("zai", &["ZAI_API_KEY"]),
    ("zai-coding-cn", &["ZAI_CODING_CN_API_KEY"]),
    ("mistral", &["MISTRAL_API_KEY"]),
    ("minimax", &["MINIMAX_API_KEY"]),
    ("minimax-cn", &["MINIMAX_CN_API_KEY"]),
    ("moonshotai", &["MOONSHOT_API_KEY"]),
    ("moonshotai-cn", &["MOONSHOT_API_KEY"]),
    ("huggingface", &["HF_TOKEN"]),
    ("fireworks", &["FIREWORKS_API_KEY"]),
    ("together", &["TOGETHER_API_KEY"]),
    ("baseten", &["BASETEN_API_KEY"]),
    ("opencode", &["OPENCODE_API_KEY"]),
    ("opencode-go", &["OPENCODE_API_KEY"]),
    ("kimi-coding", &["KIMI_API_KEY"]),
    ("meta", &["META_API_KEY"]),
    ("cloudflare-workers-ai", &["CLOUDFLARE_API_KEY"]),
    ("cloudflare-ai-gateway", &["CLOUDFLARE_API_KEY"]),
    ("xiaomi", &["XIAOMI_API_KEY"]),
    ("xiaomi-token-plan-cn", &["XIAOMI_TOKEN_PLAN_CN_API_KEY"]),
    ("xiaomi-token-plan-ams", &["XIAOMI_TOKEN_PLAN_AMS_API_KEY"]),
    ("xiaomi-token-plan-sgp", &["XIAOMI_TOKEN_PLAN_SGP_API_KEY"]),
];

/// `getApiKeyEnvVars(provider)`: the variables in Pi's lookup order.
pub fn api_key_env_vars(provider: &str) -> Option<&'static [&'static str]> {
    API_KEY_ENV_VARS.iter().find(|(id, _)| *id == provider).map(|(_, vars)| *vars)
}

/// `getProviders()` as far as [`find_env_keys`] knows them: every provider with a key variable.
pub fn api_key_env_providers() -> Vec<&'static str> {
    API_KEY_ENV_VARS.iter().map(|(id, _)| *id).collect()
}

/// Every variable a provider's key is read from, for an app that captures named variables only.
pub fn api_key_env_names() -> impl Iterator<Item = &'static str> {
    API_KEY_ENV_VARS.iter().flat_map(|(_, vars)| vars.iter().copied())
}

/// `findEnvKeys(provider, env)`: the provider's variables that hold a non-empty value.
pub fn find_env_keys(provider: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<Vec<&'static str>> {
    let found: Vec<&'static str> = api_key_env_vars(provider)?
        .iter()
        .copied()
        .filter(|name| env(name).is_some_and(|value| !value.is_empty()))
        .collect();
    (!found.is_empty()).then_some(found)
}

/// `getEnvApiKey(provider, env)`: the first variable that holds a key (Anthropic skips
/// `ANTHROPIC_AUTH_TOKEN`).
pub fn env_api_key(provider: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let found = find_env_keys(provider, env)?;
    let name = if provider == "anthropic" {
        found.into_iter().find(|name| *name != ANTHROPIC_AUTH_TOKEN_ENV)?
    } else {
        found.first().copied()?
    };
    env(name).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn anthropic_skips_the_bearer_auth_token_and_prefers_the_oauth_token() {
        let lookup = env(&[("ANTHROPIC_AUTH_TOKEN", "bearer"), ("ANTHROPIC_API_KEY", "key")]);
        assert_eq!(env_api_key("anthropic", &lookup).as_deref(), Some("key"));
        let lookup = env(&[("ANTHROPIC_OAUTH_TOKEN", "oauth"), ("ANTHROPIC_API_KEY", "key")]);
        assert_eq!(env_api_key("anthropic", &lookup).as_deref(), Some("oauth"));
        assert_eq!(env_api_key("anthropic", &env(&[("ANTHROPIC_AUTH_TOKEN", "bearer")])), None);
    }

    #[test]
    fn a_provider_reads_its_own_variables_in_order_and_ignores_empty_values() {
        let lookup = env(&[("QWEN_TOKEN_PLAN_TEAM_API_KEY", ""), ("QWEN_TOKEN_PLAN_API_KEY", "shared")]);
        assert_eq!(env_api_key("qwen-token-plan", &lookup).as_deref(), Some("shared"));
        assert_eq!(env_api_key("openrouter", &env(&[("OPENROUTER_API_KEY", "or")])).as_deref(), Some("or"));
        assert_eq!(env_api_key("openai", &env(&[("OPENROUTER_API_KEY", "or")])), None);
        assert_eq!(env_api_key("lmstudio", &env(&[("OPENAI_API_KEY", "k")])), None);
    }
}
