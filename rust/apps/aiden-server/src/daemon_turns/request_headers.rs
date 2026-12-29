//! The `headers` and `authHeader` of `models.json` (Pi's `provider-composer.ts`). They stay out of
//! [`Model`](aiden_pi_ai::types::Model), so that no list, session or reply can show one: a request
//! gets them last, when it is signed.

use std::collections::BTreeMap;

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};

use super::ProviderAuthPort;
use super::config_value::{missing_variable, resolve_config_value};

/// Headers as `models.json` writes them, and whose they are.
#[derive(Clone, Default)]
pub struct ConfiguredHeaders {
    /// For an error.
    owner: String,
    /// The model they belong to, or empty for the whole provider.
    whose: String,
    values: Vec<(String, String)>,
}

impl ConfiguredHeaders {
    /// Each header with its written value.
    pub(super) fn values(&self) -> &[(String, String)] {
        &self.values
    }

    /// The model they belong to, or empty for the whole provider.
    pub(super) fn whose(&self) -> &str {
        &self.whose
    }

    /// The headers as they are sent (`resolveHeadersOrThrow`).
    ///
    /// # Errors
    /// Names the header and the variable that is not set, or the header whose value is a command.
    pub(super) fn filled_in(&self, env: &EnvSnapshot) -> Result<Vec<(String, String)>, String> {
        let filled = self.values.iter().map(|(name, value)| {
            let about = format!("{} header \"{name}\"", self.owner);
            if value.starts_with('!') {
                return Err(format!(
                    "The {about} in models.json is a shell command, which aiden serve doesn't run. Use an environment variable ($NAME)."
                ));
            }
            resolve_config_value(value, env).map(|value| (name.clone(), value)).ok_or_else(|| {
                let missing = missing_variable(value, env).unwrap_or_default();
                format!("Failed to resolve {about} from environment variable: {missing}")
            })
        });
        filled.collect()
    }
}

/// The headers of a provider in `models.json`.
#[derive(Clone, Default)]
pub(super) struct ProviderHeaders {
    all: Vec<(String, String)>,
    models: BTreeMap<String, Vec<(String, String)>>,
    bearer: bool,
}

/// The headers of the requests for one model.
#[derive(Clone, Default)]
pub(super) struct RequestHeaders {
    provider: ConfiguredHeaders,
    model: ConfiguredHeaders,
    bearer: bool,
}

/// The `headers` of `settings`.
fn written(settings: &Object) -> Vec<(String, String)> {
    let headers = settings.get("headers").and_then(Value::as_object);
    let texts =
        headers.into_iter().flatten().filter_map(|(name, value)| Some((name.to_string(), value.as_str()?.to_owned())));
    texts.collect()
}

/// Every header of the provider `settings`, as `(where, name, value)`.
pub(super) fn all_written(settings: &Object) -> Vec<(String, String, String)> {
    let headers = ProviderHeaders::read(settings);
    let of_models = headers.models.iter().map(|(id, values)| (id.as_str(), values));
    std::iter::once(("", &headers.all))
        .chain(of_models)
        .flat_map(|(whose, values)| {
            values.iter().map(move |(name, value)| (whose.to_owned(), name.clone(), value.clone()))
        })
        .collect()
}

impl ProviderHeaders {
    /// Reads the settings of one provider.
    pub(super) fn read(settings: &Object) -> Self {
        let mut models = BTreeMap::<String, Vec<(String, String)>>::new();
        for (id, changes) in settings.get("modelOverrides").and_then(Value::as_object).into_iter().flatten() {
            models.entry(id.to_string()).or_default().extend(changes.as_object().map(written).unwrap_or_default());
        }
        for definition in settings.get("models").and_then(Value::as_array).into_iter().flatten() {
            let Some(definition) = definition.as_object() else { continue };
            if let Some(id) = definition.get("id").and_then(Value::as_str) {
                models.entry(id.to_owned()).or_default().extend(written(definition));
            }
        }
        Self {
            all: written(settings),
            models,
            bearer: settings.get("authHeader").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// The headers for `model_id`.
    pub(super) fn of(&self, provider_id: &str, model_id: &str) -> RequestHeaders {
        RequestHeaders {
            provider: ConfiguredHeaders {
                owner: format!("provider \"{provider_id}\""),
                whose: String::new(),
                values: self.all.clone(),
            },
            model: ConfiguredHeaders {
                owner: format!("model \"{provider_id}/{model_id}\""),
                whose: model_id.to_owned(),
                values: self.models.get(model_id).cloned().unwrap_or_default(),
            },
            bearer: self.bearer,
        }
    }
}

fn set(headers: &mut Vec<(String, Option<String>)>, name: String, value: String) {
    headers.retain(|(earlier, _)| !earlier.eq_ignore_ascii_case(&name));
    headers.push((name, Some(value)));
}

impl RequestHeaders {
    /// Adds them to `headers`, over an account's own ones; `api_key` is the key of the request
    /// (`withConfiguredAuth`, then `resolveConfiguredModelHeaders`).
    ///
    /// # Errors
    /// A value cannot be filled in, or `authHeader` is on and there is no key.
    pub(super) fn add_to(
        &self,
        headers: &mut Vec<(String, Option<String>)>,
        provider_id: &str,
        api_key: Option<&str>,
        auth: &dyn ProviderAuthPort,
    ) -> Result<(), String> {
        for (name, value) in auth.request_headers(provider_id, &self.provider)? {
            set(headers, name, value);
        }
        if self.bearer {
            let key = api_key.filter(|key| !key.is_empty()).ok_or("authHeader requires a resolved API key")?;
            set(headers, "Authorization".to_owned(), format!("Bearer {key}"));
        }
        for (name, value) in auth.request_headers(provider_id, &self.model)? {
            set(headers, name, value);
        }
        Ok(())
    }
}
