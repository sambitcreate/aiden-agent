//! The server's own keys in the process's secret registry, so that command output, provider errors
//! and `serve.log` never show one: saved provider credentials (`auth.json`), keys and header
//! secrets in `models.json`, and provider and web search keys from the environment.

use std::collections::BTreeMap;
use std::path::Path;

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use aiden_mcp::secret_groups::extract_header_secrets;
use aiden_pi_ai::catalog_generated::BUILTIN_PROVIDERS;
use aiden_pi_ai::env_api_keys::api_key_env_vars;
use aiden_pi_ai::provider_env::ProviderEnv;
use aiden_provider_prefs::helpers::asks_more_than_a_key;
use aiden_secrets::stored_secrets::{credential_secrets, remember_stored_secrets, retain_stored_secrets};

use super::config_value::variables;
use super::request_headers::{ConfiguredHeaders, all_written};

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
/// A key may join text and variables (`team-$TOKEN`): each variable's value is a secret by itself, too.
pub(super) fn remember_filled_in_key(file: &Path, id: &str, configured: &str, key: &str, env: &EnvSnapshot) {
    let named = variables(configured);
    let secrets = named.iter().filter_map(|name| env.get(name)).chain([key]);
    remember_stored_secrets(file, &format!("{id}{FILLED_IN}"), configured, secrets);
}

/// The entry of one header; `whose` is the model it belongs to, or empty for the whole provider.
fn header_entry(provider_id: &str, whose: &str, name: &str) -> String {
    format!("{provider_id}#header:{whose}:{name}")
}

/// What to mask of a header sent as `value`: a value under a name that says it is a secret, the
/// credential behind its scheme, and whatever came from an environment variable.
fn header_secrets(name: &str, written: &str, value: &str, env: &EnvSnapshot) -> Vec<String> {
    let mut secrets = extract_header_secrets(&BTreeMap::from([(name.to_owned(), value.to_owned())]));
    let variables = variables(written);
    if !variables.is_empty() {
        secrets.extend(variables.iter().filter_map(|name| env.get(name)).map(str::to_owned));
        secrets.push(value.to_owned());
        secrets.extend(value.split_whitespace().skip(1).map(str::to_owned));
    }
    secrets
}

/// Mask the values that the `configured` headers were `sent` with.
pub(super) fn remember_filled_in_headers(
    file: &Path,
    provider_id: &str,
    configured: &ConfiguredHeaders,
    sent: &[(String, String)],
    env: &EnvSnapshot,
) {
    for ((name, written), (_, value)) in configured.values().iter().zip(sent) {
        let entry = format!("{}{FILLED_IN}", header_entry(provider_id, configured.whose(), name));
        remember_stored_secrets(file, &entry, written, header_secrets(name, written, value, env));
    }
}

/// Mask the `apiKey` and header values of `models.json`; `providers` is its provider map.
pub(super) fn remember_configured_secrets(file: &Path, providers: Option<&Object>) {
    let mut written = BTreeMap::new();
    for (id, settings) in providers.into_iter().flatten() {
        let Some(settings) = settings.as_object() else { continue };
        if let Some(key) = settings.get("apiKey").and_then(Value::as_str) {
            written.insert(id.to_string(), (key.to_owned(), vec![key.to_owned()]));
        }
        for (whose, name, value) in all_written(settings) {
            let secrets = extract_header_secrets(&BTreeMap::from([(name.clone(), value.clone())]));
            written.insert(header_entry(id, &whose, &name), (value, secrets));
        }
    }
    retain_stored_secrets(file, |entry| {
        written.get(entry.strip_suffix(FILLED_IN).unwrap_or(entry)).map(|(value, _)| value.as_str())
    });
    for (entry, (value, secrets)) in written {
        remember_stored_secrets(file, &entry, &value, secrets);
    }
}

/// Whether the stored `credential` signs requests to `provider_id`: with a key or an account, or for a
/// provider that asks for more than a key also by saying where its credentials are.
pub(super) fn signs_requests(provider_id: &str, credential: &Value) -> bool {
    super::extract_credential_secret(credential).is_some()
        || (asks_more_than_a_key(provider_id) && credential.get("type").and_then(Value::as_str) == Some("api_key"))
}

/// Mask the keys this process got from its environment.
pub(crate) fn remember_environment_keys(env: &EnvSnapshot) {
    let environment = Path::new("environment");
    for (name, value) in env.iter().filter(|(name, _)| name.ends_with("_API_KEY") || is_provider_api_key_env(name)) {
        remember_stored_secrets(environment, name, value, [value]);
    }
    let aws = ProviderEnv::of("amazon-bedrock", None, &|name| env.get(name).map(str::to_owned));
    for (name, value) in aws.environment_secrets() {
        remember_stored_secrets(environment, name, value, [value]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `X-Auth: team-$TOKEN`: the variable's value is a secret without the words beside it, too.
    #[test]
    fn a_variable_in_a_header_is_masked_without_the_text_it_is_joined_to() {
        let env = EnvSnapshot::from_pairs([("TOKEN", "tk-4f9d2c")]);
        let secrets = header_secrets("X-Note", "team-${TOKEN}/v1", "team-tk-4f9d2c/v1", &env);
        assert!(secrets.contains(&"tk-4f9d2c".to_owned()), "{secrets:?}");
        assert!(secrets.contains(&"team-tk-4f9d2c/v1".to_owned()));
        assert!(header_secrets("X-Note", "plain", "plain", &env).is_empty());
    }
}
