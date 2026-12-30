//! `api/google-vertex.js`: Gemini's protocol at Google Cloud. An API key goes along as it is; every
//! other sign-in is exchanged for a token when the request is sent (`crate::google_credentials`).

use std::sync::Arc;

use super::google_generative_ai::{Parser, build_body};
use super::{Authorizer, Headers, HttpRequest, body_text, default_user_agent};
use crate::provider_env::ProviderEnv;
use crate::types::{Context, Model, SimpleStreamOptions};
use crate::{credential_http, google_credentials};

const CREDENTIALS_MARKER: &str = "gcp-vertex-credentials";
/// Places of more than one region, which have addresses of their own.
const MULTI_REGIONS: [&str; 2] = ["us", "eu"];

/// `resolveApiKey`: not a marker for the other ways to sign in, nor a placeholder such as `<key>`.
fn api_key(options: &SimpleStreamOptions) -> Option<&str> {
    let key = options.api_key.as_deref()?.trim();
    let placeholder =
        key.len() > 2 && key.starts_with('<') && key.ends_with('>') && !key[1..key.len() - 1].contains('>');
    (!key.is_empty() && key != CREDENTIALS_MARKER && !placeholder).then_some(key)
}

fn project(env: &ProviderEnv) -> Result<&str, String> {
    let project = env.get("GOOGLE_CLOUD_PROJECT").or_else(|| env.get("GCLOUD_PROJECT"));
    let missing =
        "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options.";
    project.ok_or_else(|| missing.to_owned())
}

fn location(env: &ProviderEnv) -> Result<&str, String> {
    let missing = "Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION or pass location in options.";
    env.get("GOOGLE_CLOUD_LOCATION").ok_or_else(|| missing.to_owned())
}

/// `baseUrlIncludesApiVersion`: a part of the path such as `v1` or `v1beta1`.
fn has_version(base_url: &str) -> bool {
    let path = base_url.split_once("://").map_or(base_url, |(_, rest)| rest);
    path.split('/').skip(1).any(|part| {
        let Some(version) = part.strip_prefix('v') else { return false };
        let (major, beta) = version.split_once("beta").unwrap_or((version, ""));
        let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
        !major.is_empty() && digits(major) && digits(beta)
    })
}

/// The path of a model: Google's own ones have no publisher in their id.
fn model_path(id: &str) -> String {
    if id.starts_with("publishers/") || id.starts_with("projects/") || id.starts_with("models/") {
        return id.to_owned();
    }
    let (publisher, name) = id.split_once('/').unwrap_or(("google", id));
    format!("publishers/{publisher}/models/{name}")
}

/// `streamSimple` up to the request, and what reads its answer.
pub fn prepare(
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    now_ms: f64,
) -> Result<(HttpRequest, Parser), String> {
    let env = &options.env;
    let key = api_key(options);
    let place = if key.is_some() { None } else { Some((project(env)?, location(env)?)) };
    // The addresses of Pi's list have the place of a person's project still open.
    let own_address = model.base_url.trim().trim_end_matches('/');
    let own_address = Some(own_address).filter(|url| !url.is_empty() && !url.contains("{location}"));
    let base = match (own_address, place) {
        (Some(url), _) if has_version(url) => url.to_owned(),
        (Some(url), _) => format!("{url}/v1"),
        (None, None) => "https://aiplatform.googleapis.com/v1".to_owned(),
        (None, Some((project, location))) => {
            let host = match location {
                "global" => "aiplatform.googleapis.com".to_owned(),
                region if MULTI_REGIONS.contains(&region) => format!("aiplatform.{region}.rep.googleapis.com"),
                region => format!("{region}-aiplatform.googleapis.com"),
            };
            format!("https://{host}/v1/projects/{project}/locations/{location}")
        }
    };
    let body = build_body(model, context, options)?;

    let mut headers = Headers::default();
    headers.set("content-type", Some("application/json"));
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.merge_object(model.headers.as_ref());
    headers.merge_options(&options.headers);
    let authorizer = match key {
        Some(key) => {
            headers.set("x-goog-api-key", Some(key));
            None
        }
        None => {
            let env = env.clone();
            let authorizer: Authorizer =
                Arc::new(move |_| google_credentials::headers(&env, now_ms, &credential_http::send));
            Some(authorizer)
        }
    };
    let request = HttpRequest {
        url: format!("{base}/{}:streamGenerateContent?alt=sse", model_path(&model.id)),
        headers: headers.into_vec(),
        body: body_text(&body),
    };
    Ok((request, Parser::vertex(model, now_ms, authorizer)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_in_an_own_address_is_not_added_again() {
        assert!(has_version("https://gateway.test/v1/x"));
        assert!(has_version("https://gateway.test/v1beta1"));
        assert!(!has_version("https://v1.gateway.test/vertex/v1x"));
    }
}
