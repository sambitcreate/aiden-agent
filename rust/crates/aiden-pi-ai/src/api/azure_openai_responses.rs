//! `api/azure-openai-responses.js` and `api/azure-openai-config.js`: OpenAI's Responses protocol at
//! the address of a person's own Azure resource, which names its deployments itself.

use aiden_json::Value;

use super::openai_responses::{self, Compat};
use super::{Headers, HttpRequest, body_text, default_user_agent};
use crate::provider_env::ProviderEnv;
use crate::types::{CacheRetention, Context, Model, SimpleStreamOptions};

const DEFAULT_API_VERSION: &str = "v1";
/// Pi's text, without the options a program would pass.
const NO_ENDPOINT: &str = "Azure OpenAI base URL is required. Set AZURE_OPENAI_BASE_URL or AZURE_OPENAI_RESOURCE_NAME, or pass \
     azureBaseUrl, azureResourceName, or model.baseUrl.";

/// `resolveDeploymentName`: `AZURE_OPENAI_DEPLOYMENT_NAME_MAP` is `model=deployment,…`.
pub fn deployment_name<'a>(model: &'a Model, env: &'a ProviderEnv) -> &'a str {
    let map = env.get("AZURE_OPENAI_DEPLOYMENT_NAME_MAP").unwrap_or_default();
    // The last entry of a model counts, as in a map that is filled from the left.
    let named = map.split(',').rev().find_map(|entry| {
        let mut parts = entry.trim().split('=');
        let (id, name) = (parts.next()?, parts.next()?);
        (!name.is_empty() && id.trim() == model.id).then(|| name.trim())
    });
    named.filter(|name| !name.is_empty()).unwrap_or(&model.id)
}

/// `resolveAzureBaseUrl`: the address without a slash at its end.
pub fn base_url(model: &Model, env: &ProviderEnv) -> Result<String, String> {
    let given = env.get("AZURE_OPENAI_BASE_URL").map(str::trim).filter(|url| !url.is_empty()).map(str::to_owned);
    let resource =
        || env.get("AZURE_OPENAI_RESOURCE_NAME").map(|name| format!("https://{name}.openai.azure.com/openai/v1"));
    let listed = || (!model.base_url.is_empty()).then(|| model.base_url.clone());
    let address = given.or_else(resource).or_else(listed).ok_or(NO_ENDPOINT)?;
    let wrong = || format!("Invalid Azure OpenAI base URL: {address}");
    let mut url = url::Url::parse(address.trim().trim_end_matches('/')).map_err(|_| wrong())?;
    let host = url.host_str().ok_or_else(wrong)?;
    let azure = [".openai.azure.com", ".cognitiveservices.azure.com", ".ai.azure.com"];
    // What the Azure portal shows is one of these, the protocol is below /openai/v1.
    let bare = ["", "/openai", "/openai/v1/responses"].contains(&url.path().trim_end_matches('/'));
    if bare && azure.iter().any(|suffix| host.ends_with(suffix)) {
        url.set_path("/openai/v1");
        url.set_query(None);
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// `getCompat` of this protocol: it has fewer of OpenAI's own additions.
fn compat(model: &Model) -> Compat {
    Compat {
        supports_strict_mode: model.compat_bool("supportsStrictMode").unwrap_or(true),
        supports_long_cache_retention: false,
        supports_explicit_prompt_cache_mode: false,
        supports_max_output_tokens: true,
        supports_mid_convo_effort: false,
        ..openai_responses::compat(model)
    }
}

/// `streamSimple` up to the request.
pub fn build_request(model: &Model, context: &Context, options: &SimpleStreamOptions) -> Result<HttpRequest, String> {
    let api_key = options.api_key.as_deref().filter(|key| !key.is_empty());
    let api_key = api_key.ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
    let base_url = base_url(model, &options.env)?;
    // The name of the session goes along whatever the cache is told to do.
    let body_options = SimpleStreamOptions { cache_retention: Some(CacheRetention::Short), ..options.clone() };
    let mut body = openai_responses::build_body(model, context, &body_options, &compat(model));
    body.insert("model", Value::from(deployment_name(model, &options.env)));

    let mut headers = Headers::default();
    headers.set("accept", Some("application/json"));
    headers.set("content-type", Some("application/json"));
    headers.set("api-key", Some(api_key));
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.merge_object(model.headers.as_ref());
    headers.merge_options(&options.headers);
    let version = options.env.get("AZURE_OPENAI_API_VERSION").unwrap_or(DEFAULT_API_VERSION);
    Ok(HttpRequest {
        url: format!("{base_url}/responses?api-version={}", crate::credential_http::encode_uri(version)),
        headers: headers.into_vec(),
        body: body_text(&body),
    })
}
