//! `auth/oauth/github-copilot.js`: GitHub's device code, then a Copilot token that lives for
//! minutes and names the account's API host and models.

use std::collections::BTreeSet;
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_secrets::pi_store::CLASSIFIER_MODELS_FIELD;

use super::device_code::{DevicePolling, Poll, poll_device_code};
use super::shared::{
    LOGIN_CANCELLED, error_code, filled, form_body, get, json_or_null, ok, post, read_json, trusted_http_url,
};
use super::{ProviderOAuth, oauth, progress, text};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthPrompt, AuthPromptKind};
use crate::http::{FetchRequest, FetchResponse};
use crate::pi_remote_catalog::{CancelToken, Credential, credential_access};

const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const USER_AGENT: (&str, &str) = ("user-agent", "GitHubCopilotChat/0.35.0");
const COPILOT_HEADERS: [(&str, &str); 4] = [
    USER_AGENT,
    ("editor-version", "vscode/1.107.0"),
    ("editor-plugin-version", "copilot-chat/0.35.0"),
    ("copilot-integration-id", "vscode-chat"),
];
const COPILOT_API_VERSION: &str = "2026-06-01";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const EXPIRY_MARGIN_MS: i64 = 5 * 60 * 1_000;
const INDIVIDUAL_BASE_URL: &str = "https://api.individual.githubcopilot.com";
const MODEL_REQUEST_TIMEOUT_MS: i64 = 5_000;

/// `normalizeDomain`: the host of a GitHub Enterprise URL or domain.
fn normalize_domain(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = if trimmed.contains("://") { trimmed.to_owned() } else { format!("https://{trimmed}") };
    url::Url::parse(&url).ok()?.host_str().filter(|host| !host.is_empty()).map(str::to_owned)
}

/// `getGitHubCopilotBaseUrl`: the token names its proxy (`proxy-ep=proxy.…`); the API is beside it.
fn base_url(token: &str, enterprise: Option<&str>) -> String {
    let proxy = token.split_once("proxy-ep=").and_then(|(_, rest)| rest.split(';').next());
    if let Some(proxy) = proxy.filter(|proxy| !proxy.is_empty()) {
        return match proxy.strip_prefix("proxy.") {
            Some(host) => format!("https://api.{host}"),
            None => format!("https://{proxy}"),
        };
    }
    enterprise.map_or_else(|| INDIVIDUAL_BASE_URL.to_owned(), |domain| format!("https://copilot-api.{domain}"))
}

fn enterprise_domain(credential: &Credential) -> Option<String> {
    normalize_domain(text(credential, "enterpriseUrl"))
}

/// Where this sign-in's requests go.
pub(super) fn credential_base_url(credential: &Credential) -> String {
    base_url(credential_access(credential).unwrap_or_default(), enterprise_domain(credential).as_deref())
}

/// `parseGitHubCopilotModelCatalog`: what the account may use, and what it may switch on.
#[derive(Default)]
struct AccountModels {
    available: Vec<String>,
    classifiers: Vec<String>,
    policy: Vec<String>,
}

fn account_models(raw: &Value, allow_policy_fallback: bool) -> Result<AccountModels, AuthFailure> {
    struct Model<'a> {
        id: &'a str,
        decisions: bool,
        picker: bool,
        policy: Option<&'a str>,
    }
    let data = raw.get("data").and_then(Value::as_array);
    let data = data.ok_or_else(|| AuthFailure::new("Invalid Copilot models response"))?;
    let models: Vec<Model<'_>> = data
        .iter()
        .filter_map(|item| {
            let capabilities = item.get("capabilities");
            let supports = capabilities.and_then(|found| found.get("supports"));
            if supports.and_then(|found| found.get("tool_calls")).and_then(Value::as_bool) == Some(false) {
                return None;
            }
            Some(Model {
                id: item.get("id").and_then(Value::as_str)?,
                decisions: capabilities.and_then(|found| found.get("type")).and_then(Value::as_str)
                    == Some("decisions"),
                picker: item.get("model_picker_enabled").and_then(Value::as_bool) == Some(true),
                policy: item.get("policy").and_then(|policy| policy.get("state")).and_then(Value::as_str),
            })
        })
        .collect();
    let ids = |keep: &dyn Fn(&Model<'_>) -> bool| -> Vec<String> {
        models.iter().filter(|model| keep(model)).map(|model| model.id.to_owned()).collect()
    };
    // Decision models are never picker-enabled; the catalog lists only those the account can call.
    let classifiers = ids(&|model| model.decisions && model.policy != Some("disabled"));
    let picker = ids(&|model| model.picker && model.policy != Some("disabled"));
    let fallback = allow_policy_fallback && picker.is_empty();
    let known: BTreeSet<String> =
        aiden_pi_ai::catalog::pinned_models("github-copilot").into_iter().map(|model| model.id).collect();
    let policy =
        ids(&|model| model.policy == Some("unconfigured") && known.contains(model.id) && (model.picker || fallback));
    let available = if fallback { ids(&|model| model.policy == Some("enabled")) } else { picker };
    Ok(AccountModels { available, classifiers, policy })
}

fn github_failure(response: &FetchResponse, what: &str) -> AuthFailure {
    let code = error_code(&json_or_null(response));
    AuthFailure::new(format!("{what} failed with status {}{code}", response.status))
}

fn github_form(url: &str, fields: &[(&str, &str)]) -> FetchRequest {
    let headers = [("accept", "application/json"), ("content-type", "application/x-www-form-urlencoded"), USER_AGENT];
    post(url, &headers, form_body(fields))
}

fn copilot_headers<'a>(bearer: &'a str, more: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut headers = vec![("accept", "application/json"), ("authorization", bearer)];
    headers.extend(COPILOT_HEADERS);
    headers.extend(more);
    headers
}

impl ProviderOAuth {
    pub(super) fn login_github_copilot(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let prompt = AuthPrompt::new(AuthPromptKind::Text, "GitHub Enterprise URL/domain (blank for github.com)")
            .with_placeholder("company.ghe.com");
        let input = interaction.prompt(prompt)?;
        if signal.is_aborted() {
            return Err(AuthFailure::new(LOGIN_CANCELLED));
        }
        let enterprise = normalize_domain(&input);
        if enterprise.is_none() && !input.trim().is_empty() {
            return Err(AuthFailure::new("Invalid GitHub Enterprise URL/domain"));
        }
        let domain = enterprise.as_deref().unwrap_or("github.com");

        let github = self.github_device_token(domain, interaction, &signal)?;
        let mut credential = self.copilot_token(&github, enterprise.as_deref(), &signal)?;
        let base = credential_base_url(&Value::Object(credential.clone()));
        let token = credential.get("access").and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut models = self.copilot_models(&base, &token, &signal, 2)?;
        if !models.policy.is_empty() {
            progress(interaction, "Enabling models...")?;
            for id in std::mem::take(&mut models.policy) {
                match self.enable_copilot_model(&base, &token, &id, &signal)? {
                    // Best effort: a model that stays off is only not listed.
                    Enabled::No => {}
                    Enabled::Yes if models.available.contains(&id) => {}
                    Enabled::Yes => models.available.push(id),
                    Enabled::RateLimited => break,
                }
            }
        }
        add_models(&mut credential, models);
        Ok(Value::Object(credential))
    }

    pub(super) fn refresh_github_copilot(
        &self,
        credential: &Credential,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let enterprise = enterprise_domain(credential);
        let mut refreshed = self.copilot_token(text(credential, "refresh"), enterprise.as_deref(), signal)?;
        let base = credential_base_url(&Value::Object(refreshed.clone()));
        let token = refreshed.get("access").and_then(Value::as_str).unwrap_or_default().to_owned();
        let models = self.copilot_models(&base, &token, signal, 0)?;
        add_models(&mut refreshed, models);
        // Electron signs a Bot's approval with this list, and takes a changed one for another
        // account. Nothing here reads it, so a refresh leaves it as it was.
        match credential.get(CLASSIFIER_MODELS_FIELD) {
            Some(kept) => refreshed.insert(CLASSIFIER_MODELS_FIELD, kept.clone()),
            None => refreshed.remove(CLASSIFIER_MODELS_FIELD),
        };
        Ok(Value::Object(refreshed))
    }

    fn github_device_token(
        &self,
        domain: &str,
        interaction: &AuthInteraction,
        signal: &CancelToken,
    ) -> Result<String, AuthFailure> {
        let start = format!("https://{domain}/login/device/code");
        let response = self.send(github_form(&start, &[("client_id", CLIENT_ID), ("scope", "read:user")]), signal)?;
        if !ok(&response) {
            return Err(github_failure(&response, "GitHub device code request"));
        }
        let json = json_or_null(&response);
        let (Some(device_code), Some(user_code), Some(expires_in)) =
            (filled(&json, "device_code"), filled(&json, "user_code"), json.get("expires_in").and_then(Value::as_f64))
        else {
            return Err(AuthFailure::new("Invalid device code response fields"));
        };
        let verification_uri = trusted_http_url(json.get("verification_uri"))
            .ok_or_else(|| AuthFailure::new("Untrusted verification_uri in device code response"))?;
        let interval_seconds = json.get("interval").and_then(Value::as_f64);
        interaction.notify(AuthEvent::DeviceCode {
            user_code,
            verification_uri,
            interval_seconds,
            expires_in_seconds: Some(expires_in),
        })?;
        let polling = DevicePolling {
            now_ms: self.now_ms.as_ref(),
            pause: self.pause.as_ref(),
            interval_seconds,
            expires_in_seconds: Some(expires_in),
            wait_before_first_poll: true,
        };
        let token = format!("https://{domain}/login/oauth/access_token");
        let fields =
            [("client_id", CLIENT_ID), ("device_code", device_code.as_str()), ("grant_type", DEVICE_CODE_GRANT)];
        poll_device_code(&polling, signal, || {
            let response = self.send(github_form(&token, &fields), signal)?;
            if !ok(&response) {
                return Err(github_failure(&response, "GitHub device token request"));
            }
            let json = json_or_null(&response);
            if let Some(token) = filled(&json, "access_token") {
                return Ok(Poll::Complete(token));
            }
            match json.get("error").and_then(Value::as_str) {
                Some("authorization_pending") => Ok(Poll::Pending),
                Some("slow_down") => Ok(Poll::SlowDown(json.get("interval").and_then(Value::as_f64))),
                Some(_) => Err(AuthFailure::new(format!("Device flow failed{}", error_code(&json)))),
                None => Err(AuthFailure::new("Invalid device token response")),
            }
        })
    }

    /// `refreshGitHubCopilotAccessToken`: trades the lasting GitHub token for a Copilot one.
    fn copilot_token(
        &self,
        github: &str,
        enterprise: Option<&str>,
        signal: &CancelToken,
    ) -> Result<Object, AuthFailure> {
        let url = format!("https://api.{}/copilot_internal/v2/token", enterprise.unwrap_or("github.com"));
        let bearer = format!("Bearer {github}");
        let response = self.send(get(&url, &copilot_headers(&bearer, &[])), signal)?;
        if !ok(&response) {
            return Err(github_failure(&response, "Copilot token request"));
        }
        let json = json_or_null(&response);
        let (Some(token), Some(expires_at)) = (filled(&json, "token"), json.get("expires_at").and_then(Value::as_f64))
        else {
            return Err(AuthFailure::new("Invalid Copilot token response fields"));
        };
        let mut credential = oauth(&token, github, expires_at * 1_000.0 - EXPIRY_MARGIN_MS as f64);
        if let Some(enterprise) = enterprise {
            credential.insert("enterpriseUrl", Value::from(enterprise));
        }
        Ok(credential)
    }

    fn copilot_models(
        &self,
        base: &str,
        token: &str,
        signal: &CancelToken,
        max_retries: u32,
    ) -> Result<AccountModels, AuthFailure> {
        let bearer = format!("Bearer {token}");
        let headers = copilot_headers(&bearer, &[("x-github-api-version", COPILOT_API_VERSION)]);
        let response = self.copilot_request(get(&format!("{base}/models"), &headers), signal, max_retries)?;
        if !ok(&response) {
            return Err(github_failure(&response, "Copilot models request"));
        }
        let json = read_json(&response).map_err(|_| AuthFailure::new("Invalid Copilot models response"))?;
        // Some Individual accounts switch every picker flag off despite enabled policies; other
        // account types keep strict picker semantics.
        account_models(&json, base == INDIVIDUAL_BASE_URL)
    }

    /// Some models (Claude, Grok) must be switched on for the account before their first use.
    fn enable_copilot_model(
        &self,
        base: &str,
        token: &str,
        id: &str,
        signal: &CancelToken,
    ) -> Result<Enabled, AuthFailure> {
        let bearer = format!("Bearer {token}");
        let more = [
            ("content-type", "application/json"),
            ("openai-intent", "chat-policy"),
            ("x-interaction-type", "chat-policy"),
        ];
        let request = post(
            &format!("{base}/models/{id}/policy"),
            &copilot_headers(&bearer, &more),
            "{\"state\":\"enabled\"}".to_owned(),
        );
        match self.copilot_request(request, signal, 2) {
            Err(failure) if signal.is_aborted() => Err(failure),
            Err(_) => Ok(Enabled::No),
            Ok(response) if response.status == 429 => Ok(Enabled::RateLimited),
            Ok(response) => Ok(if ok(&response) { Enabled::Yes } else { Enabled::No }),
        }
    }

    /// `fetchWithRateLimitRetry`: five seconds in all. A `Retry-After` given as a date is not
    /// waited for.
    fn copilot_request(
        &self,
        mut request: FetchRequest,
        signal: &CancelToken,
        max_retries: u32,
    ) -> Result<FetchResponse, AuthFailure> {
        let deadline = (self.now_ms)() + MODEL_REQUEST_TIMEOUT_MS;
        let mut retry = 0;
        loop {
            let left = deadline - (self.now_ms)();
            request.timeout_ms = left.clamp(1, MODEL_REQUEST_TIMEOUT_MS).unsigned_abs();
            let response = self.send(request.clone(), signal)?;
            if response.status != 429 || retry == max_retries {
                return Ok(response);
            }
            let wait = match response.header("retry-after").filter(|value| !value.is_empty()) {
                None => 500.0 * f64::from(1_u32 << retry),
                Some(value) => match value.trim().parse::<f64>().ok().filter(|seconds| seconds.is_finite()) {
                    Some(seconds) => (seconds * 1_000.0).max(0.0),
                    None => return Ok(response),
                },
            };
            if wait >= (deadline - (self.now_ms)()) as f64 {
                return Ok(response);
            }
            (self.pause)(Duration::from_millis(wait as u64), signal);
            retry += 1;
        }
    }
}

enum Enabled {
    Yes,
    No,
    RateLimited,
}

fn add_models(credential: &mut Object, models: AccountModels) {
    let list = |ids: Vec<String>| Value::Array(ids.into_iter().map(Value::from).collect());
    credential.insert("availableModelIds", list(models.available));
    credential.insert(CLASSIFIER_MODELS_FIELD, list(models.classifiers));
}
