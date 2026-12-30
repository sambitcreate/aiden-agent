//! `api/bedrock-converse-stream.js`: Amazon Bedrock's Converse API, for every model family there.
//!
//! The request goes out with a bearer token, or is signed on its way (`crate::aws`): the keys can
//! need a service of their own, and the body is only final once every hook has seen it.

mod parser;
mod request;

use std::sync::Arc;

use super::{Authorizer, Headers, HttpRequest, body_text, default_user_agent};
use crate::aws::credentials::{Credentials, environment_keys, resolve};
use crate::aws::dns_suffix;
use crate::aws::profiles::{Profiles, profile_name};
use crate::aws::sigv4::{Scope, Unsigned, sign};
use crate::credential_http::encode_uri;
use crate::provider_env::ProviderEnv;
use crate::types::{Context, Model, SimpleStreamOptions};
pub use parser::Parser;

const DEFAULT_REGION: &str = "us-east-1";

/// Where a request goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub region: String,
    /// The address without a slash at its end.
    pub endpoint: String,
}

/// `getConfiguredBedrockRegion(options)`.
fn configured_region(env: &ProviderEnv) -> Option<&str> {
    env.get("AWS_REGION").or_else(|| env.get("AWS_DEFAULT_REGION"))
}

/// `getStandardBedrockEndpointRegion(baseUrl)`: the region of one of Bedrock's own addresses.
fn standard_endpoint_region(base_url: &str) -> Option<String> {
    let host = url::Url::parse(base_url).ok()?.host_str()?.to_ascii_lowercase();
    let rest = host.strip_prefix("bedrock-runtime.").or_else(|| host.strip_prefix("bedrock-runtime-fips."))?;
    let region = rest.strip_suffix(".amazonaws.com").or_else(|| rest.strip_suffix(".amazonaws.com.cn"))?;
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    (!region.is_empty() && region.bytes().all(plain)).then(|| region.to_owned())
}

/// `arn:aws:bedrock:<region>:…`, the id of an inference profile.
fn arn_region(model_id: &str) -> Option<&str> {
    let mut parts = model_id.split(':');
    let (arn, partition, service, region) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let known = arn == "arn" && (partition == "aws" || partition.starts_with("aws-")) && service == "bedrock";
    parts.next().filter(|_| known && !region.is_empty()).map(|_| region)
}

/// The region and the address of a request. The addresses of Pi's list count only while neither the
/// person nor their profile names a region; any other one is always used.
pub fn target(model: &Model, env: &ProviderEnv) -> Result<Target, String> {
    let configured = configured_region(env);
    let ambient_profile = env.from_environment("AWS_PROFILE").is_some();
    let listed = standard_endpoint_region(&model.base_url);
    let own_endpoint = listed.is_none() || (configured.is_none() && !ambient_profile);
    let region = arn_region(&model.id)
        .or(configured)
        .or(listed.as_deref().filter(|_| own_endpoint))
        .or((!ambient_profile).then_some(DEFAULT_REGION))
        .map(str::to_owned);
    let region = match region {
        Some(region) => region,
        None => {
            let profiles = Profiles::load(env);
            let region = profiles.get(profile_name(env)).and_then(|profile| profile.get("region"));
            region.cloned().ok_or("Region is missing")?
        }
    };
    let endpoint = if own_endpoint && !model.base_url.trim().is_empty() {
        model.base_url.trim().trim_end_matches('/').to_owned()
    } else {
        format!("https://bedrock-runtime.{region}.{}", dns_suffix(&region))
    };
    Ok(Target { region, endpoint })
}

/// A header the signature or the token owns (`isReservedHeader`).
fn reserved(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("x-amz-") || name == "authorization" || name == "host"
}

/// Signs the request when it is sent, with keys looked up at that moment.
fn signer(region: String, env: ProviderEnv, now_ms: f64) -> Authorizer {
    Arc::new(move |request: &HttpRequest| {
        let skip = env.get("AWS_BEDROCK_SKIP_AUTH") == Some("1");
        // A profile that was chosen at sign-in wins over the keys of the environment.
        let own_keys = env.from_credential("AWS_PROFILE").is_none().then(|| environment_keys(&env)).flatten();
        let credentials = match own_keys {
            _ if skip => Credentials::new("dummy-access-key", "dummy-secret-key", None),
            Some(keys) => keys,
            None => resolve(&env, &region, now_ms)?,
        };
        let (_, address) = request.url.split_once("://").ok_or("The address of Amazon Bedrock is not complete.")?;
        let (host, path) = address.split_at(address.find('/').unwrap_or(address.len()));
        let unsigned = Unsigned { method: "POST", host, path, headers: &request.headers, body: &request.body };
        Ok(sign(&unsigned, &credentials, &Scope { region: &region, service: "bedrock", now_ms }))
    })
}

/// `streamSimple` up to the request, and what reads its answer.
pub fn prepare(
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    now_ms: f64,
) -> Result<(HttpRequest, Parser), String> {
    let env = &options.env;
    let target = target(model, env)?;
    let body = request::build_body(model, context, options)?;

    let mut headers = Headers::default();
    headers.set("user-agent", Some(&options.user_agent.clone().unwrap_or_else(default_user_agent)));
    headers.set("content-type", Some("application/json"));
    let own = |name: &str| !reserved(name);
    for (name, value) in model.headers.iter().flatten().filter(|(name, _)| own(name)) {
        headers.set(name, value.as_str());
    }
    for (name, value) in options.headers.iter().filter(|(name, value)| own(name) && value.is_some()) {
        headers.set(name, value.as_deref());
    }
    let token = options.api_key.as_deref().filter(|key| !key.is_empty());
    let token = token.or_else(|| env.get("AWS_BEARER_TOKEN_BEDROCK"));
    let token = token.filter(|_| env.get("AWS_BEDROCK_SKIP_AUTH") != Some("1"));
    let mut authorizer = None;
    match token {
        Some(token) => headers.set("authorization", Some(&format!("Bearer {token}"))),
        None => authorizer = Some(signer(target.region, env.clone(), now_ms)),
    }

    let request = HttpRequest {
        url: format!("{}/model/{}/converse-stream", target.endpoint, encode_uri(&model.id)),
        headers: headers.into_vec(),
        body: body_text(&body),
    };
    Ok((request, Parser::new(model, now_ms, authorizer)))
}
