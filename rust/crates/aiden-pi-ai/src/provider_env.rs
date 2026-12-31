//! `utils/provider-env.js`: the settings a provider reads beside its key, such as an AWS profile, a
//! Google Cloud project or an Azure endpoint. A stored credential carries its own; the environment
//! the app was started with fills in the rest.
//!
//! Pi reads `process.env` where it needs a value. Here whoever resolves the credential hands the
//! environment over, so nothing below the app reads the process's own.

use std::collections::BTreeMap;

use aiden_json::Object;

/// What each provider reads, for an app that captures named variables only
/// (`ambientProviderEnv` in `subagent-inference-process.ts`, plus what the AWS SDK itself reads).
const PROVIDER_ENV_NAMES: &[(&str, &[&str])] = &[
    (
        "amazon-bedrock",
        &[
            "HOME",
            "USERPROFILE",
            "AWS_ACCESS_KEY_ID",
            "AWS_BEARER_TOKEN_BEDROCK",
            "AWS_BEDROCK_FORCE_CACHE",
            "AWS_BEDROCK_SKIP_AUTH",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_PROFILE",
            "AWS_REGION",
            "AWS_DEFAULT_REGION",
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "AWS_CONTAINER_CREDENTIALS_FULL_URI",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_ROLE_ARN",
            "AWS_ROLE_SESSION_NAME",
            "AWS_CONFIG_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AWS_EC2_METADATA_DISABLED",
            "AWS_EC2_METADATA_SERVICE_ENDPOINT",
            "AWS_ENDPOINT_URL_STS",
            "AWS_ENDPOINT_URL_SSO",
            "AWS_ENDPOINT_URL_SSO_OIDC",
            "AWS_ENDPOINT_URL_SIGNIN",
            "AWS_LOGIN_CACHE_DIRECTORY",
        ],
    ),
    (
        "azure",
        &[
            "AZURE_OPENAI_BASE_URL",
            "AZURE_OPENAI_RESOURCE_NAME",
            "AZURE_OPENAI_API_VERSION",
            "AZURE_OPENAI_DEPLOYMENT_NAME_MAP",
        ],
    ),
    (
        "google-vertex",
        &[
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_CLOUD_PROJECT",
            "GCLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
        ],
    ),
    ("cloudflare-workers-ai", &["CLOUDFLARE_ACCOUNT_ID"]),
    ("cloudflare-ai-gateway", &["CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_GATEWAY_ID"]),
];

/// Every variable of [`PROVIDER_ENV_NAMES`], for an app that captures named variables only.
pub fn provider_env_names() -> impl Iterator<Item = &'static str> {
    PROVIDER_ENV_NAMES.iter().flat_map(|(_, names)| names.iter().copied())
}

/// The built-in whose settings a request to `provider` reads: its own, or for a provider that a person
/// named, the one that speaks the same `api`. Pi reads the environment whatever the provider's id is.
pub fn provider_env_of<'a>(provider: &'a str, api: &str) -> &'a str {
    if has_provider_env(provider) {
        return provider;
    }
    match api {
        crate::types::API_BEDROCK_CONVERSE_STREAM => "amazon-bedrock",
        crate::types::API_AZURE_OPENAI_RESPONSES => "azure",
        crate::types::API_GOOGLE_VERTEX => "google-vertex",
        _ => provider,
    }
}

/// Whether a request to `provider` reads more than a key.
pub fn has_provider_env(provider: &str) -> bool {
    PROVIDER_ENV_NAMES.iter().any(|(id, _)| *id == provider)
}

fn text(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

/// The settings of one request. `Debug` shows names only: a value can be a secret.
#[derive(Clone, Default, PartialEq)]
pub struct ProviderEnv {
    credential: BTreeMap<String, String>,
    ambient: BTreeMap<String, String>,
}

impl std::fmt::Debug for ProviderEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderEnv")
            .field("credential", &self.credential.keys().collect::<Vec<_>>())
            .field("ambient", &self.ambient.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ProviderEnv {
    /// The settings of `provider`: what its stored credential holds (`credential.env`) over what it
    /// reads from the environment `ambient` looks up.
    pub fn of(provider: &str, credential: Option<&Object>, ambient: &dyn Fn(&str) -> Option<String>) -> Self {
        let names = PROVIDER_ENV_NAMES.iter().find(|(id, _)| *id == provider).map_or(&[][..], |(_, names)| names);
        let ambient = names.iter().filter_map(|name| Some(((*name).to_owned(), ambient(name)?))).collect();
        Self { ambient, ..Self::default() }.with_credential(credential)
    }

    /// These settings with the ones of a stored credential on top.
    pub fn with_credential(mut self, credential: Option<&Object>) -> Self {
        for (name, value) in credential.into_iter().flat_map(Object::iter) {
            if let Some(value) = value.as_str() {
                self.credential.insert(name.to_string(), value.to_owned());
            }
        }
        self
    }

    /// `getProviderEnvValue(name, env)`: an empty value counts as none.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.from_credential(name).or_else(|| self.from_environment(name))
    }

    /// `env?.[name]`: only what the credential holds.
    pub fn from_credential(&self, name: &str) -> Option<&str> {
        self.credential.get(name).and_then(|value| text(value))
    }

    /// `process.env[name]`.
    pub fn from_environment(&self, name: &str) -> Option<&str> {
        self.ambient.get(name).and_then(|value| text(value))
    }

    /// The keys and tokens among the environment's settings, with their names: what a log or an error
    /// may never show.
    pub fn environment_secrets(&self) -> impl Iterator<Item = (&str, &str)> {
        const SECRETS: [&str; 4] = [
            "AWS_BEARER_TOKEN_BEDROCK",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
        ];
        SECRETS.into_iter().filter_map(|name| Some((name, self.from_environment(name)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credentials_own_setting_wins_and_an_empty_one_is_none() {
        let stored = aiden_json::json!({ "AWS_PROFILE": "work", "AWS_REGION": "" });
        let environment = |name: &str| match name {
            "AWS_PROFILE" => Some("home".to_owned()),
            "AWS_REGION" => Some("eu-west-1".to_owned()),
            "OPENAI_API_KEY" => Some("not for Bedrock".to_owned()),
            _ => None,
        };
        let env = ProviderEnv::of("amazon-bedrock", stored.as_object(), &environment);
        assert_eq!(env.get("AWS_PROFILE"), Some("work"));
        assert_eq!(env.from_environment("AWS_PROFILE"), Some("home"));
        assert_eq!(env.get("AWS_REGION"), Some("eu-west-1"));
        assert_eq!(env.get("OPENAI_API_KEY"), None);
        let shown = format!("{env:?}");
        assert!(shown.contains("AWS_PROFILE") && !shown.contains("work") && !shown.contains("home"), "{shown}");
    }
}
