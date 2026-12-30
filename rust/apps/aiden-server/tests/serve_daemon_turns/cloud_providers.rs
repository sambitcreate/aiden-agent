//! Rust-only: Mistral, Amazon Bedrock, Azure, Google Vertex AI and Cloudflare through `aiden auth login`
//! and `aiden serve`. One loopback server plays all of them with the answers that were recorded with the
//! pinned Pi client. No key, no AWS profile and no Google sign-in of the person's is read: each test
//! brings its own environment and home folder.

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_json::json;
use aiden_providers::auth_flow::AuthType;
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
use aiden_server::provider_sign_in::{ServerSignIns, SignInTerminal, interactive_login};
use aiden_server::serve_parity::credentials::CliProviderCredentials;
use aiden_testkit::net::Response;

use super::provider_requests::{models_on_the_phone, save_providers, turn};
use super::support::{CapturedRequest, DaemonFixture, FixtureOptions, StepFn};

/// The person at the terminal: answers each question with the next line, and hides nothing by mistake.
struct Typist {
    lines: Mutex<Vec<&'static str>>,
    asked: Mutex<Vec<(String, bool)>>,
}

impl SignInTerminal for Typist {
    fn show(&self, _line: &str) {}
    fn ask(&self, question: &str, hidden: bool) -> Result<String, String> {
        self.asked.lock().unwrap().push((question.to_owned(), hidden));
        let mut lines = self.lines.lock().unwrap();
        if lines.is_empty() { Err("closed".to_owned()) } else { Ok(lines.remove(0).to_owned()) }
    }
}

struct Offline;

impl HttpFetch for Offline {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, FetchError> {
        Ok(FetchResponse::json(404, "{}"))
    }
}

/// `aiden auth login <provider> api_key`; the questions, each with whether its answer was hidden.
async fn login(
    dir: &Path,
    provider: &'static str,
    lines: &[&'static str],
) -> (Result<serde_json::Value, String>, Vec<(String, bool)>) {
    let mut sign_ins = ServerSignIns::new(dir, &EnvSnapshot::empty());
    sign_ins.others.http = Arc::new(Offline);
    let terminal = Arc::new(Typist { lines: Mutex::new(lines.to_vec()), asked: Mutex::default() });
    let store = CliProviderCredentials::new(dir.join("auth.json"));
    let (runtime, person) = (tokio::runtime::Handle::current(), Arc::clone(&terminal));
    let answer = tokio::task::spawn_blocking(move || {
        interactive_login(provider, AuthType::ApiKey, sign_ins, store, runtime, person)
    });
    let answer = answer.await.unwrap();
    let asked = terminal.asked.lock().unwrap().clone();
    (answer, asked)
}

async fn stored(dir: &Path, provider: &str) -> Option<serde_json::Value> {
    CliProviderCredentials::new(dir.join("auth.json")).read(provider).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_login_asks_each_cloud_provider_for_what_it_needs() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, &[&str], serde_json::Value, &[&str]); 8] = [
        (
            "amazon-bedrock",
            &["option-1", "token"],
            serde_json::json!({ "type": "api_key", "key": "token" }),
            &["token"],
        ),
        (
            "amazon-bedrock",
            &["option-2", "work"],
            serde_json::json!({ "type": "api_key", "env": { "AWS_PROFILE": "work" } }),
            &[],
        ),
        ("amazon-bedrock", &["option-3", ""], serde_json::json!({ "type": "api_key" }), &[]),
        ("google-vertex", &["option-1", "key"], serde_json::json!({ "type": "api_key", "key": "key" }), &["API key"]),
        (
            "google-vertex",
            &["option-2", "project", "europe-west4"],
            serde_json::json!({ "type": "api_key",
                "env": { "GOOGLE_CLOUD_PROJECT": "project", "GOOGLE_CLOUD_LOCATION": "europe-west4" } }),
            &[],
        ),
        (
            "google-vertex",
            &["option-3", "project", "global", "/keys/aiden.json"],
            serde_json::json!({ "type": "api_key", "env": { "GOOGLE_CLOUD_PROJECT": "project",
                "GOOGLE_CLOUD_LOCATION": "global", "GOOGLE_APPLICATION_CREDENTIALS": "/keys/aiden.json" } }),
            &[],
        ),
        (
            "cloudflare-workers-ai",
            &["key", "account"],
            serde_json::json!({ "type": "api_key", "key": "key", "env": { "CLOUDFLARE_ACCOUNT_ID": "account" } }),
            &["API key"],
        ),
        (
            "cloudflare-ai-gateway",
            &["key", "account", "gateway"],
            serde_json::json!({ "type": "api_key", "key": "key",
                "env": { "CLOUDFLARE_ACCOUNT_ID": "account", "CLOUDFLARE_GATEWAY_ID": "gateway" } }),
            &["API key"],
        ),
    ];
    for (provider, lines, credential, secrets) in cases {
        let (answer, asked) = login(dir.path(), provider, lines).await;
        assert_eq!(answer.unwrap()["signedIn"], true, "{provider} {lines:?}");
        assert_eq!(stored(dir.path(), provider).await, Some(credential), "{provider} {lines:?}");
        assert_eq!(asked.len(), lines.len(), "{asked:?}");
        for (question, hidden) in asked {
            let secret = question.starts_with("Enter") && secrets.iter().any(|name| question.contains(name));
            assert_eq!(hidden, secret, "{question}");
        }
    }

    // A question left open ends the login, and what was stored before stays.
    let before = stored(dir.path(), "cloudflare-ai-gateway").await;
    let (answer, _) = login(dir.path(), "cloudflare-ai-gateway", &["key", " "]).await;
    assert!(answer.unwrap_err().contains("Check the requested information and try again."));
    assert_eq!(stored(dir.path(), "cloudflare-ai-gateway").await, before);
}

fn recorded(case: &str) -> StepFn {
    let answer = Response::recorded(case);
    Box::new(move |stream, _, _| {
        use std::io::Write as _;
        let kind = &answer.headers[0].1;
        let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\nconnection: close\r\n\r\n");
        stream.write_all(head.as_bytes()).unwrap();
        for chunk in &answer.chunks {
            stream.write_all(chunk).unwrap();
        }
        stream.flush().unwrap();
    })
}

/// One turn with `model`, answered with the recorded `case`; the request that was sent.
async fn answered(f: &DaemonFixture, provider: &str, model: &str, case: &str, said: &str) -> CapturedRequest {
    f.server.push_step(recorded(case));
    let told = turn(f, &f.daemon, &format!("{provider}-{case}-{}", f.server.request_count()), provider, model).await;
    assert!(told.contains(said) && !told.contains("\"error\""), "{provider}: {told}");
    f.server.requests().last().cloned().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_cloud_provider_answers_a_turn_with_what_the_environment_has() {
    let home = tempfile::tempdir().unwrap();
    // The fixture's address is known only after it started, so Azure's comes from `models.json`.
    let env = EnvSnapshot::from_pairs([
        ("HOME", home.path().to_str().unwrap()),
        ("MISTRAL_API_KEY", "mistral-env-key"),
        ("AWS_ACCESS_KEY_ID", "AKIDENVIRONMENT"),
        ("AWS_SECRET_ACCESS_KEY", "aws-env-secret"),
        ("AWS_REGION", "eu-west-1"),
        ("AZURE_OPENAI_API_KEY", "azure-env-key"),
        ("GOOGLE_CLOUD_API_KEY", "vertex-env-key"),
        ("CLOUDFLARE_API_KEY", "cloudflare-env-key"),
        ("CLOUDFLARE_ACCOUNT_ID", "account"),
        ("CLOUDFLARE_GATEWAY_ID", "gateway"),
    ]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env.clone()), ..FixtureOptions::default() }).await;
    let at = |path: &str| json!({ "baseUrl": format!("{}{path}", f.server.base_url) });
    save_providers(
        &f.dir,
        json!({ "mistral": at(""), "amazon-bedrock": at(""), "azure": at("/openai/v1"), "google-vertex": at(""),
            "cloudflare-workers-ai": at("/accounts/{CLOUDFLARE_ACCOUNT_ID}/ai/v1"),
            "cloudflare-ai-gateway": at("/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/compat") }),
    );
    let phone = models_on_the_phone(&f.dir, &env);
    let glm = "workers-ai/@cf/zai-org/glm-5.3";
    let cases = [
        (
            "mistral",
            "mistral-medium-latest",
            "mistral-text",
            "Hello",
            "/v1/chat/completions",
            "authorization",
            "Bearer mistral-env-key",
        ),
        (
            "amazon-bedrock",
            "us.anthropic.claude-opus-5-5",
            "bedrock-text",
            "Hello",
            "/model/us.anthropic.claude-opus-5-5/converse-stream",
            "authorization",
            "AWS4-HMAC-SHA256 Credential=AKIDENVIRONMENT/",
        ),
        ("azure", "gpt-6.2-sol", "azure-text", "Hi", "/openai/v1/responses", "api-key", "azure-env-key"),
        (
            "google-vertex",
            "gemini-4-argon",
            "vertex-api-key",
            "Hello",
            "/v1/publishers/google/models/gemini-4-argon:streamGenerateContent",
            "x-goog-api-key",
            "vertex-env-key",
        ),
        (
            "cloudflare-workers-ai",
            "@cf/zai-org/glm-5.3",
            "cloudflare-gateway-compat",
            "Hi",
            "/accounts/account/ai/v1/chat/completions",
            "authorization",
            "Bearer cloudflare-env-key",
        ),
        (
            "cloudflare-ai-gateway",
            glm,
            "cloudflare-gateway-compat",
            "Hi",
            "/account/gateway/compat/chat/completions",
            "cf-aig-authorization",
            "Bearer cloudflare-env-key",
        ),
    ];
    for (provider, model, case, said, path, header, value) in cases {
        assert!(phone.contains(&format!("\"{provider}\"")), "{provider} is offered");
        let sent = answered(&f, provider, model, case, said).await;
        assert_eq!(sent.path.split('?').next(), Some(path), "{provider}");
        let sent_value = sent.headers.get(header).map_or("", String::as_str);
        assert!(sent_value.starts_with(value), "{provider} {header}: {:?}", sent.headers.keys());
    }
    f.daemon.stop().await;
}

/// What `aiden auth login` stored signs the turn, and comes before the environment's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_uses_the_profile_and_the_account_that_were_entered() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".aws")).unwrap();
    let profile = "[work]\naws_access_key_id = AKIDPROFILE\naws_secret_access_key = profile-secret\n";
    std::fs::write(home.path().join(".aws/credentials"), profile).unwrap();
    let env = EnvSnapshot::from_pairs([
        ("HOME", home.path().to_str().unwrap()),
        ("AWS_ACCESS_KEY_ID", "AKIDENVIRONMENT"),
        ("AWS_SECRET_ACCESS_KEY", "aws-env-secret"),
        ("CLOUDFLARE_ACCOUNT_ID", "another-account"),
    ]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env.clone()), ..FixtureOptions::default() }).await;
    save_providers(
        &f.dir,
        json!({ "amazon-bedrock": { "baseUrl": f.server.base_url.as_str() },
            "cloudflare-workers-ai": { "baseUrl": format!("{}/{{CLOUDFLARE_ACCOUNT_ID}}", f.server.base_url) } }),
    );
    let (model, glm) = ("us.anthropic.claude-opus-5-5", "@cf/zai-org/glm-5.3");
    assert!(!models_on_the_phone(&f.dir, &env).contains(glm), "an account without a key is no sign-in");
    login(&f.dir, "amazon-bedrock", &["option-2", "work"]).await.0.unwrap();
    login(&f.dir, "cloudflare-workers-ai", &["entered-key", "entered-account"]).await.0.unwrap();
    assert!(models_on_the_phone(&f.dir, &env).contains(glm));

    let sent = answered(&f, "amazon-bedrock", model, "bedrock-text", "Hello").await;
    assert!(sent.headers["authorization"].contains("Credential=AKIDPROFILE/"), "{}", sent.headers["authorization"]);
    let sent = answered(&f, "cloudflare-workers-ai", glm, "cloudflare-gateway-compat", "Hi").await;
    assert_eq!(sent.path, "/entered-account/chat/completions");
    assert_eq!(sent.headers["authorization"], "Bearer entered-key");

    // A profile that is not there: the reason, and no secret.
    login(&f.dir, "amazon-bedrock", &["option-2", "gone"]).await.0.unwrap();
    let count = f.server.request_count();
    let told = turn(&f, &f.daemon, "gone", "amazon-bedrock", model).await;
    assert!(told.contains("gone") && !told.contains("secret"), "{told}");
    assert_eq!(f.server.request_count(), count);
    f.daemon.stop().await;
}
