//! What a provider changes about a model and its sign-in before a protocol builds the request:
//! `providers/cloudflare-stream.js`, `providers/cloudflare-auth.js` and `providers/azure.js`.

use std::borrow::Cow;

use aiden_json::Value;

use crate::api::azure_openai_responses;
use crate::provider_env::ProviderEnv;
use crate::types::{API_AZURE_OPENAI_RESPONSES, API_GOOGLE_VERTEX, API_OPENAI_COMPLETIONS, Model, SimpleStreamOptions};

pub const CLOUDFLARE_AI_GATEWAY: &str = "cloudflare-ai-gateway";
pub const CLOUDFLARE_WORKERS_AI: &str = "cloudflare-workers-ai";
const AZURE: &str = "azure";
/// What Pi's lists leave open in an address of Cloudflare's, and how a person knows it.
const CLOUDFLARE_IDS: [(&str, &str); 2] =
    [("CLOUDFLARE_ACCOUNT_ID", "account ID"), ("CLOUDFLARE_GATEWAY_ID", "AI Gateway ID")];

fn is_cloudflare(provider: &str) -> bool {
    provider == CLOUDFLARE_AI_GATEWAY || provider == CLOUDFLARE_WORKERS_AI
}

/// Whether what `address` leaves open is filled in when a request is made: from the sign-in or the
/// environment, and with a word about what is missing if neither has it.
pub(crate) fn completes(provider: &str, api: &str, address: &str) -> bool {
    match address.trim() {
        "" => api == API_AZURE_OPENAI_RESPONSES || provider == AZURE,
        address if is_cloudflare(provider) => {
            let filled =
                CLOUDFLARE_IDS.iter().fold(address.to_owned(), |url, (id, _)| url.replace(&format!("{{{id}}}"), ""));
            !filled.contains(['{', '}'])
        }
        address => api == API_GOOGLE_VERTEX && !address.replace("{location}", "").contains(['{', '}']),
    }
}

/// `resolveCloudflareModel` and `resolveAzureModel`: the model with the address of this person.
pub(crate) fn model_of<'m>(model: &'m Model, env: &ProviderEnv) -> Result<Cow<'m, Model>, String> {
    let base_url = if is_cloudflare(&model.provider) {
        let mut url = model.base_url.clone();
        for (id, name) in CLOUDFLARE_IDS {
            let open = format!("{{{id}}}");
            if url.contains(&open) {
                let value = env.get(id).ok_or_else(|| {
                    format!("Cloudflare needs your {name}. Sign in to Cloudflare again and enter it, or set {id}.")
                })?;
                url = url.replace(&open, value);
            }
        }
        url
    } else if model.provider == AZURE && model.api == API_OPENAI_COMPLETIONS {
        azure_openai_responses::base_url(model, env)?
    } else {
        return Ok(Cow::Borrowed(model));
    };
    Ok(Cow::Owned(Model { base_url, ..model.clone() }))
}

/// The gateway's own key goes into a header of its own: the usual ones are for the key of the
/// provider behind it, which the gateway holds.
pub(crate) fn options_of<'o>(model: &Model, options: &'o SimpleStreamOptions) -> Cow<'o, SimpleStreamOptions> {
    let key = options.api_key.as_deref().filter(|key| !key.is_empty() && model.provider == CLOUDFLARE_AI_GATEWAY);
    let Some(key) = key else { return Cow::Borrowed(options) };
    let mut headers = vec![
        ("cf-aig-authorization".to_owned(), Some(format!("Bearer {key}"))),
        ("Authorization".to_owned(), None),
        ("x-api-key".to_owned(), None),
    ];
    headers.extend(options.headers.iter().cloned());
    Cow::Owned(SimpleStreamOptions { api_key: None, headers, ..options.clone() })
}

/// `withDeploymentName`: Azure's chat completions name the deployment, not the model.
pub(crate) fn body_of(model: &Model, env: &ProviderEnv, body: String) -> String {
    if model.provider != AZURE || model.api != API_OPENAI_COMPLETIONS {
        return body;
    }
    let deployment = azure_openai_responses::deployment_name(model, env);
    match aiden_json::parse(&body) {
        Ok(Value::Object(mut body)) if deployment != model.id => {
            body.insert("model", Value::from(deployment));
            aiden_json::to_string(&Value::Object(body))
        }
        _ => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_complete_when_only_known_parts_are_open() {
        let gateway = "https://g.test/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/openai";
        assert!(completes(CLOUDFLARE_AI_GATEWAY, "openai-responses", gateway));
        assert!(!completes(CLOUDFLARE_AI_GATEWAY, "openai-responses", "https://g.test/{OTHER}"));
        assert!(!completes("someone", "openai-responses", gateway));
        assert!(completes("google-vertex", API_GOOGLE_VERTEX, "https://{location}-aiplatform.googleapis.com"));
        assert!(completes(AZURE, API_OPENAI_COMPLETIONS, ""));
        assert!(!completes("someone", API_OPENAI_COMPLETIONS, ""));
    }

    #[test]
    fn a_missing_id_of_cloudflare_is_named() {
        let model = Model {
            provider: CLOUDFLARE_WORKERS_AI.to_owned(),
            base_url: "https://c.test/{CLOUDFLARE_ACCOUNT_ID}/ai".to_owned(),
            ..Model::default()
        };
        let error = model_of(&model, &ProviderEnv::default()).unwrap_err();
        assert!(error.contains("account ID") && error.contains("CLOUDFLARE_ACCOUNT_ID"), "{error}");
    }
}
