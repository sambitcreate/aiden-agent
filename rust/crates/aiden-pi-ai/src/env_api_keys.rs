//! `env-api-keys.ts` (pi-ai 1.10.0): the environment variables Pi reads a built-in provider's API
//! key from (`getApiKeyEnvVars`, `findEnvKeys`, `getEnvApiKey`).
//!
//! Some providers are also set up without a key of their own: AWS and Google Cloud have credentials
//! that other programs on the computer use too. [`ambient_sign_in`] knows those as well.

use crate::google_credentials::credentials_file;
use crate::provider_env::ProviderEnv;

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

/// The key of a request with a stored `credential`: its own, or for a provider whose settings and key
/// may come from two places the environment's.
pub fn credential_api_key(
    provider: &str,
    credential: &aiden_json::Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let own = credential.get("key").and_then(aiden_json::Value::as_str).filter(|key| !key.is_empty());
    let shared = matches!(provider, "google-vertex" | "cloudflare-workers-ai" | "cloudflare-ai-gateway");
    own.map(str::to_owned).or_else(|| shared.then(|| env_api_key(provider, env)).flatten())
}

/// How a provider is set up by the environment alone (`auth.apiKey.resolve` without a stored
/// credential). `Debug` is left out on purpose: the key is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct AmbientSignIn {
    /// The key, unless the provider's own credentials sign each request.
    pub key: Option<String>,
}

/// Whether the environment sets `provider` up, and with what. Contacts nobody; for Google Cloud it
/// looks whether the credentials file is there.
pub fn ambient_sign_in(
    provider: &str,
    env: &dyn Fn(&str) -> Option<String>,
    file_exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<AmbientSignIn> {
    let has = |name: &str| env(name).is_some_and(|value| !value.is_empty());
    let keyless = Some(AmbientSignIn { key: None });
    if provider == "amazon-bedrock" {
        let found = has("AWS_BEARER_TOKEN_BEDROCK")
            || has("AWS_PROFILE")
            || (has("AWS_ACCESS_KEY_ID") && has("AWS_SECRET_ACCESS_KEY"))
            || has("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI")
            || has("AWS_CONTAINER_CREDENTIALS_FULL_URI")
            || has("AWS_WEB_IDENTITY_TOKEN_FILE");
        return keyless.filter(|_| found);
    }
    let key = env_api_key(provider, env);
    match provider {
        "google-vertex" if key.is_none() => keyless.filter(|_| {
            (has("GOOGLE_CLOUD_PROJECT") || has("GCLOUD_PROJECT"))
                && has("GOOGLE_CLOUD_LOCATION")
                && file_exists(&credentials_file(&ProviderEnv::of(provider, None, env)))
        }),
        "cloudflare-workers-ai" if !has("CLOUDFLARE_ACCOUNT_ID") => None,
        "cloudflare-ai-gateway" if !(has("CLOUDFLARE_ACCOUNT_ID") && has("CLOUDFLARE_GATEWAY_ID")) => None,
        _ => key.map(|key| AmbientSignIn { key: Some(key) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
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

    fn found(provider: &str, pairs: &[(&'static str, &'static str)], file: &str) -> Option<Option<String>> {
        ambient_sign_in(provider, &env(pairs), &|path| path == std::path::Path::new(file)).map(|found| found.key)
    }

    #[test]
    fn each_way_aws_is_set_up_counts_and_none_of_them_is_a_key() {
        assert_eq!(found("amazon-bedrock", &[("AWS_ACCESS_KEY_ID", "id"), ("AWS_REGION", "eu-west-1")], ""), None);
        for pairs in [
            &[("AWS_BEARER_TOKEN_BEDROCK", "token")][..],
            &[("AWS_PROFILE", "work")],
            &[("AWS_ACCESS_KEY_ID", "id"), ("AWS_SECRET_ACCESS_KEY", "secret")],
            &[("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/role")],
            &[("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://localhost/role")],
            &[("AWS_WEB_IDENTITY_TOKEN_FILE", "/token")],
        ] {
            assert_eq!(found("amazon-bedrock", pairs, ""), Some(None), "{pairs:?}");
        }
    }

    #[test]
    fn vertex_needs_a_key_or_a_credentials_file_with_its_project_and_location() {
        let adc = "/home/pat/.config/gcloud/application_default_credentials.json";
        let all = [("HOME", "/home/pat"), ("GCLOUD_PROJECT", "project"), ("GOOGLE_CLOUD_LOCATION", "europe-west4")];
        if cfg!(not(windows)) {
            assert_eq!(found("google-vertex", &all, adc), Some(None));
        }
        assert_eq!(found("google-vertex", &all, "/elsewhere"), None);
        assert_eq!(found("google-vertex", &all[..2], adc), None);
        assert_eq!(found("google-vertex", &[("GOOGLE_CLOUD_API_KEY", "key")], ""), Some(Some("key".into())));
    }

    #[test]
    fn cloudflare_needs_its_ids_beside_the_key() {
        let all = [("CLOUDFLARE_API_KEY", "key"), ("CLOUDFLARE_ACCOUNT_ID", "a"), ("CLOUDFLARE_GATEWAY_ID", "g")];
        assert_eq!(found("cloudflare-workers-ai", &all[..1], ""), None);
        assert_eq!(found("cloudflare-workers-ai", &all[..2], ""), Some(Some("key".into())));
        assert_eq!(found("cloudflare-ai-gateway", &all[..2], ""), None);
        assert_eq!(found("cloudflare-ai-gateway", &all, ""), Some(Some("key".into())));
        assert_eq!(found("cloudflare-ai-gateway", &all[1..], ""), None);
    }

    #[test]
    fn a_stored_key_comes_first_and_only_cloudflare_and_vertex_fill_in_a_missing_one() {
        let environment = env(&[("CLOUDFLARE_API_KEY", "ambient"), ("MISTRAL_API_KEY", "ambient")]);
        let key =
            |provider: &str, credential: aiden_json::Value| credential_api_key(provider, &credential, &environment);
        let ids = aiden_json::json!({ "type": "api_key", "env": { "CLOUDFLARE_ACCOUNT_ID": "account" } });
        assert_eq!(key("cloudflare-workers-ai", ids).as_deref(), Some("ambient"));
        let own = aiden_json::json!({ "type": "api_key", "key": "own" });
        assert_eq!(key("cloudflare-workers-ai", own).as_deref(), Some("own"));
        assert_eq!(key("mistral", aiden_json::json!({ "type": "api_key" })), None);
    }
}
