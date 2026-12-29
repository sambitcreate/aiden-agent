//! The server's own keys in the process's secret registry, so that command output, provider errors
//! and `serve.log` never show one: saved provider credentials (`auth.json`), keys in `models.json`,
//! and provider and web search keys from the environment.

use std::path::Path;

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use aiden_pi_ai::catalog_generated::BUILTIN_PROVIDERS;
use aiden_pi_ai::env_api_keys::api_key_env_vars;
use aiden_secrets::stored_secrets::{credential_secrets, remember_stored_secrets, retain_stored_secrets};

fn is_provider_api_key_env(name: &str) -> bool {
    BUILTIN_PROVIDERS.iter().any(|p| api_key_env_vars(p.id).is_some_and(|vars| vars.contains(&name)))
}

fn stored_form(entry: &Value) -> String {
    match entry.get("ciphertext").and_then(Value::as_str) {
        Some(ciphertext) => ciphertext.to_owned(),
        None => aiden_json::to_string(entry),
    }
}

/// Stop masking the credentials `auth.json` no longer holds; `entries` is `None` without a file.
pub(super) fn forget_changed_credentials(file: &Path, entries: Option<&Object>) {
    retain_stored_secrets(file, |id| entries.and_then(|entries| entries.get(id)).map(stored_form));
}

/// Mask the credential just read from, or saved as, `entry`.
pub(super) fn remember_credential(file: &Path, id: &str, entry: &Value, credential: &Value) {
    let secrets = credential.as_object().map(credential_secrets).unwrap_or_default();
    remember_stored_secrets(file, id, &stored_form(entry), secrets);
}

/// Marks the entry of a key as it is sent, with the environment variables of `$NAME` filled in.
const FILLED_IN: &str = "#filled-in";

/// Mask the key that the `configured` value of a provider in `models.json` stands for.
pub(super) fn remember_filled_in_key(file: &Path, id: &str, configured: &str, key: &str) {
    remember_stored_secrets(file, &format!("{id}{FILLED_IN}"), configured, [key]);
}

/// Mask the `apiKey` values of `models.json`; `providers` is its provider map.
pub(super) fn remember_configured_keys(file: &Path, providers: Option<&Object>) {
    let key_of = |id: &str| providers?.get(id.strip_suffix(FILLED_IN).unwrap_or(id))?.get("apiKey")?.as_str();
    retain_stored_secrets(file, key_of);
    for id in providers.into_iter().flatten().map(|(id, _)| id) {
        if let Some(key) = key_of(id) {
            remember_stored_secrets(file, id, key, [key]);
        }
    }
}

/// Mask the keys this process got from its environment.
pub(crate) fn remember_environment_keys(env: &EnvSnapshot) {
    for (name, value) in env.iter().filter(|(name, _)| name.ends_with("_API_KEY") || is_provider_api_key_env(name)) {
        remember_stored_secrets(Path::new("environment"), name, value, [value]);
    }
}
