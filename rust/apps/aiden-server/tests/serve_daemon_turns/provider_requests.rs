//! Rust-only: what `models.json`, a saved model list and an account change in the requests that
//! `aiden serve` sends, seen by a loopback fake of the provider and of pi.dev.

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::provider_env::ProviderEnv;
use aiden_pi_ai::types::{API_ANTHROPIC_MESSAGES, API_AZURE_OPENAI_RESPONSES, API_OPENAI_COMPLETIONS};
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
use aiden_providers::pi_remote_catalog::AIDEN_PI_CATALOG_GENERATED_AT;
use aiden_server::daemon_turns::{
    CliModelRuntime, DaemonChats, DaemonChatsOptions, atomic_json, cli_remote_models, refresh_model_lists,
    resolve_cli_agent_dir,
};
use aiden_shared::command_output::redact_command_output_line;
use aiden_testkit::net::{FakeHttp, Response};

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, anthropic_reply, begin_turn, read_json_file, reply,
};

// Words of this file only: the registry of secrets is one for all tests of this program.
const HEADER_PASS: &str = "walnut-heron-eleven-ladders";
const NAMED_PASS: &str = "saffron-lynx-twelve-kettles";
const TENANT: &str = "cobalt-weasel-nineteen-doors";
pub(super) fn save_providers(dir: &Path, providers: Value) {
    atomic_json(&dir.join("models.json"), &json!({ "providers": providers })).unwrap();
}

fn at<'v>(value: &'v Value, path: &[&str]) -> &'v Value {
    path.iter().fold(value, |inside, name| inside.get(name).unwrap_or_else(|| panic!("{name} in {inside:?}")))
}

/// A turn of a chat of its own; what the owner and the phone are told.
pub(super) async fn turn(
    f: &DaemonFixture,
    daemon: &Arc<DaemonChats>,
    chat: &str,
    provider: &str,
    model: &str,
) -> String {
    let options = BeginTurnOpts { model: Some(model.to_owned()), ..Default::default() };
    match begin_turn(daemon, &f.workspace, provider, chat, options).await {
        Err(refused) => refused,
        Ok(started) => {
            daemon.wait_for_chat_idle(chat).await;
            let events = started.owner.all_events();
            events.iter().map(|(channel, event)| format!("{channel} {}\n", aiden_json::to_string(event))).collect()
        }
    }
}

pub(super) fn models_on_the_phone(dir: &Path, env: &EnvSnapshot) -> String {
    use aiden_remote_host::ports::ModelsPort as _;
    aiden_json::to_string(&cli_remote_models(dir.to_owned(), env.clone()).list().unwrap())
}

/// `getSettings` (remote-chats.ts:132-138): phones start on the model this computer uses for new work, and on
/// no other provider when that one can't answer.
#[test]
fn phones_start_on_the_model_the_agent_profile_names() {
    use aiden_remote_host::ports::ModelsPort as _;
    let dir = tempfile::tempdir().unwrap();
    let keys = [("ANTHROPIC_API_KEY", "a"), ("OPENAI_API_KEY", "o")];
    let defaults = |keys: &[(&str, &str)], settings: Value| {
        atomic_json(&dir.path().join("settings.json"), &settings).unwrap();
        let models = cli_remote_models(dir.path().to_owned(), EnvSnapshot::from_pairs(keys.iter().copied()));
        models.list().unwrap().get("defaults").cloned().unwrap()
    };
    let first = defaults(&keys, json!({}));
    assert_eq!(first.get("providerId").and_then(Value::as_str), Some("anthropic"));
    let chosen = json!({ "defaultProvider": "openai", "defaultModel": "gpt-4.1" });
    assert_eq!(defaults(&keys, chosen.clone()), json!({ "providerId": "openai", "modelId": "gpt-4.1" }));
    assert_eq!(defaults(&keys[..1], chosen), json!({ "providerId": "openai" }));
}

/// The gateway refuses the request and repeats the headers it was sent.
fn refuse_and_repeat_the_headers() -> StepFn {
    Box::new(|stream, _, headers| {
        use std::io::Write as _;
        let body = format!("refused {} {} {}", headers["x-gateway-key"], headers["x-named"], headers["x-tenant-token"]);
        let head = format!("HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
        stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes())).ok();
        stream.flush().ok();
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_through_github_copilot_answers_on_serve() {
    let env = EnvSnapshot::from_pairs([("COPILOT_GITHUB_TOKEN", "copilot-access")]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env), ..FixtureOptions::default() }).await;
    save_providers(&f.dir, json!({ "github-copilot": { "baseUrl": f.server.base_url.as_str() } }));
    let claude = aiden_pi_ai::catalog::pinned_models("github-copilot")
        .into_iter()
        .find(|model| model.api == API_ANTHROPIC_MESSAGES)
        .expect("a Claude model");
    f.server.push_step(anthropic_reply("Hello from Claude at GitHub."));
    let told = turn(&f, &f.daemon, "copilot", "github-copilot", &claude.id).await;
    assert!(told.contains("Hello from Claude at GitHub."), "{told}");
    let sent = &f.server.requests()[0];
    assert!(sent.path.starts_with("/v1/messages"), "{}", sent.path);
    assert_eq!(sent.headers["authorization"], "Bearer copilot-access");
    assert_eq!(sent.headers["x-initiator"], "user");
    assert_eq!(sent.headers["openai-intent"], "conversation-edits");
    assert!(!sent.headers.contains_key("x-api-key"));
    f.daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headers_and_compat_of_models_json_reach_the_request_and_nothing_else() {
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let lines = Arc::clone(&log);
    let env = EnvSnapshot::from_pairs([("GATEWAY_PASS", NAMED_PASS), ("REGION", "eu")]);
    let f = DaemonFixture::new(FixtureOptions {
        env: Some(env.clone()),
        on_diagnostic: Some(Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_owned()))),
        ..FixtureOptions::default()
    })
    .await;
    let settings = |compat: Value| {
        json!({ "gateway": {
            "api": API_OPENAI_COMPLETIONS, "baseUrl": format!("{}/v1", f.server.base_url), "apiKey": "gateway-key",
            "authHeader": true,
            "headers": { "X-Gateway-Key": HEADER_PASS, "X-Named": "${GATEWAY_PASS}", "X-Region": "$REGION-1", "X-Who": "provider" },
            "compat": compat,
            "modelOverrides": { "test": { "headers": { "X-Who": "override", "X-Over": "yes" } } },
            "models": [
                { "id": "test", "headers": { "x-who": "model", "X-Tenant-Token": TENANT },
                  "compat": { "chatTemplateKwargs": { "enable_thinking": false } }, "maxTokens": 64 },
                { "id": "plain" }
            ]
        } })
    };
    save_providers(&f.dir, settings(json!({ "maxTokensField": "max_tokens" })));

    // The very first request already: the gateway repeats what it was sent.
    f.server.push_step(refuse_and_repeat_the_headers());
    let first = turn(&f, &f.daemon, "first", "gateway", "test").await;
    assert!(first.contains("refused [redacted] [redacted] [redacted]"), "{first}");

    f.server.push_step(reply("With headers."));
    let told = turn(&f, &f.daemon, "headers", "gateway", "test").await;
    assert!(told.contains("With headers."), "{told}");
    let sent = &f.server.requests()[1];
    for (name, value) in [
        ("x-gateway-key", HEADER_PASS),
        ("x-named", NAMED_PASS),
        ("x-region", "eu-1"),
        ("x-who", "model"),
        ("x-over", "yes"),
        ("x-tenant-token", TENANT),
        ("authorization", "Bearer gateway-key"),
    ] {
        assert_eq!(sent.headers.get(name).map(String::as_str), Some(value), "{name}");
    }
    assert!(sent.body.get("max_tokens").is_some() && sent.body.get("max_completion_tokens").is_none());

    // The other model of the provider gets the provider's headers only.
    f.server.push_step(reply("Plain."));
    turn(&f, &f.daemon, "plain", "gateway", "plain").await;
    let sent = f.server.requests().last().cloned().unwrap();
    assert_eq!(sent.headers["x-who"], "provider");
    assert!(!sent.headers.contains_key("x-tenant-token"));

    // The setting is what changed the field.
    save_providers(&f.dir, settings(json!({ "maxTokensField": "max_completion_tokens" })));
    f.server.push_step(reply("Again."));
    turn(&f, &f.daemon, "again", "gateway", "test").await;
    let sent = f.server.requests().last().cloned().unwrap();
    assert!(sent.body.get("max_completion_tokens").is_some() && sent.body.get("max_tokens").is_none());

    // The same after the settings were read again.
    f.server.push_step(refuse_and_repeat_the_headers());
    let refused = turn(&f, &f.daemon, "refused", "gateway", "test").await;
    assert!(refused.contains("refused [redacted] [redacted] [redacted]"), "{refused}");
    let shown = [first, refused, models_on_the_phone(&f.dir, &env), log.lock().unwrap().join("\n")].join("\n");
    for secret in [HEADER_PASS, NAMED_PASS, TENANT] {
        assert!(!shown.contains(secret), "{shown}");
        assert!(!redact_command_output_line(&format!("curl says {secret}\n")).contains(secret));
    }
    assert!(!shown.contains("X-Gateway-Key") && shown.contains("gateway"), "{shown}");

    // A header that is gone is an ordinary word again.
    save_providers(&f.dir, json!({}));
    CliModelRuntime::open_with_env(&f.dir, env).unwrap();
    for secret in [HEADER_PASS, NAMED_PASS, TENANT] {
        assert!(redact_command_output_line(&format!("curl says {secret}\n")).contains(secret));
    }
    f.daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_that_cannot_be_filled_in_stops_the_request_and_says_why() {
    let env = EnvSnapshot::from_pairs([("GATEWAY_PASS", "maroon-ibex-forty-pencils")]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env), ..FixtureOptions::default() }).await;
    let with = |value: &str| {
        json!({ "gateway": { "api": API_OPENAI_COMPLETIONS, "baseUrl": format!("{}/v1", f.server.base_url), "apiKey": "k",
            "headers": { "X-Named": value }, "models": [{ "id": "test" }] } })
    };
    save_providers(&f.dir, with("$GATEWAY_PASS and $GONE"));
    let told = turn(&f, &f.daemon, "gone", "gateway", "test").await;
    let reason = "Failed to resolve provider \\\"gateway\\\" header \\\"X-Named\\\" from environment variable: GONE";
    assert!(told.replace("\\\\", "\\").contains(reason) || told.contains(&reason.replace('\\', "")), "{told}");
    assert!(!told.contains("maroon-ibex"), "{told}");
    save_providers(&f.dir, with("!security find-generic-password"));
    let told = turn(&f, &f.daemon, "command", "gateway", "test").await;
    assert!(told.contains("is a shell command") && !told.contains("find-generic-password"), "{told}");
    assert_eq!(f.server.request_count(), 0);
    f.daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_providers_own_key_never_goes_to_a_custom_address_in_place_of_a_missing_one() {
    let own = [("OPENAI_API_KEY", "umber-otter-thirty-lanterns")];
    let env = EnvSnapshot::from_pairs(own);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env.clone()), ..FixtureOptions::default() }).await;
    let openai = json!({ "api": API_OPENAI_COMPLETIONS, "baseUrl": format!("{}/v1", f.server.base_url),
        "apiKey": "$GONE", "authHeader": true, "models": [{ "id": "house-model" }] });
    save_providers(&f.dir, json!({ "openai": openai }));
    let told = turn(&f, &f.daemon, "gone", "openai", "house-model").await;
    assert_eq!(f.server.request_count(), 0, "{told}");
    assert!(told.contains("Failed to resolve API key for provider") && told.contains("variable: GONE"), "{told}");
    assert!(!told.contains("umber-otter"), "{told}");
    assert!(!models_on_the_phone(&f.dir, &env).contains("house-model"));
    let both = EnvSnapshot::from_pairs([own[0], ("GONE", "a-key-of-the-gateway")]);
    assert!(models_on_the_phone(&f.dir, &both).contains("house-model"));
    f.daemon.stop().await;
}

/// Pi reads a provider's settings from the environment whatever the provider is called in `models.json`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_with_a_name_of_its_own_reads_the_settings_of_its_api() {
    let env = EnvSnapshot::from_pairs([("AZURE_OPENAI_API_VERSION", "2031-02-03")]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env), ..FixtureOptions::default() }).await;
    let azure = FakeHttp::start(|_| Response::text(400, "no"));
    let company = json!({ "api": API_AZURE_OPENAI_RESPONSES, "baseUrl": format!("{}/openai/v1", azure.url()),
        "apiKey": "company-key", "models": [{ "id": "house-model" }] });
    save_providers(&f.dir, json!({ "company": company }));
    turn(&f, &f.daemon, "azure", "company", "house-model").await;
    let asked: Vec<String> = azure.requests().iter().map(|request| request.path.clone()).collect();
    assert!(asked.iter().any(|path| path.contains("api-version=2031-02-03")), "{asked:?}");
    f.daemon.stop().await;
}

/// The agent folder can be named with `~` where no shell fills it in, as in a service file.
#[test]
fn a_tilde_in_the_agent_folders_name_is_the_home_folder() {
    let folder = |named: &str| {
        let env = EnvSnapshot::from_pairs([("HOME", "/home/ada"), ("AIDEN_CODING_AGENT_DIR", named)]);
        resolve_cli_agent_dir(&env)
    };
    assert_eq!(folder("~/work/agent"), Path::new("/home/ada/work/agent"));
    assert_eq!(folder("~"), Path::new("/home/ada"));
    assert_eq!(folder("/srv/~agent"), Path::new("/srv/~agent"));
    assert_eq!(folder(""), Path::new("/home/ada/.aiden/agent"));
}

/// With a key for every provider: what the phone and `aiden run` are offered can be sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_model_that_serve_offers_has_a_transport() {
    let dir = tempfile::tempdir().unwrap();
    let own = [
        ("AWS_BEARER_TOKEN_BEDROCK", "some-token"),
        ("AZURE_OPENAI_RESOURCE_NAME", "some-resource"),
        ("CLOUDFLARE_ACCOUNT_ID", "some-account"),
        ("CLOUDFLARE_GATEWAY_ID", "some-gateway"),
    ];
    let keys = aiden_pi_ai::env_api_keys::api_key_env_names().map(|name| (name, "some-key"));
    let env = EnvSnapshot::from_pairs(keys.chain(own));
    let runtime = CliModelRuntime::open_with_env(dir.path(), env.clone()).unwrap();
    let offered = runtime.list_available_providers();
    let mut checked = 0;
    for (provider, id) in offered.iter().flat_map(|one| one.models.iter().map(|id| (&*one.id, id))) {
        let (model, _) = runtime.get_model(provider, id).unwrap();
        let settings = ProviderEnv::of(provider, None, &|name| env.get(name).map(str::to_owned));
        let options = aiden_pi_ai::SimpleStreamOptions {
            api_key: Some("some-key".to_owned()),
            env: settings,
            ..Default::default()
        };
        let request = aiden_pi_ai::transport::prepare(&model, &aiden_pi_ai::Context::default(), &options, 0.0);
        let url =
            request.map(|(request, _)| request.url).unwrap_or_else(|refused| panic!("{provider}/{id}: {refused}"));
        assert!(url.starts_with("https://") && !url.contains('{'), "{provider}/{id}: {url}");
        checked += 1;
    }
    assert!(offered.len() > 20 && checked > 500, "{} providers, {checked} models", offered.len());
    let phone = models_on_the_phone(dir.path(), &env);
    for id in ["amazon-bedrock", "azure", "cloudflare-ai-gateway", "cloudflare-workers-ai", "google-vertex", "mistral"]
    {
        assert!(offered.iter().any(|one| one.id == id), "{id}");
        assert!(phone.contains(&format!("\"{id}\"")), "{id}");
    }
}

/// A provider of the person's own may name a protocol that this app doesn't speak. A built-in one has none
/// like that any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_without_a_transport_is_not_offered_and_what_is_saved_for_it_stays() {
    let env = EnvSnapshot::from_pairs([("MISTRAL_API_KEY", "mistral-key")]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env.clone()), ..FixtureOptions::default() }).await;
    let odd = json!({ "api": "some-other-protocol", "baseUrl": f.server.base_url.as_str(), "apiKey": "odd-key",
        "models": [{ "id": "own-model" }] });
    let saved = json!({ "odd-gateway": odd });
    save_providers(&f.dir, saved.clone());
    assert!(!models_on_the_phone(&f.dir, &env).contains("own-model"));
    assert!(CliModelRuntime::open_with_env(&f.dir, env.clone()).unwrap().get_provider("odd-gateway").is_none());
    let told = turn(&f, &f.daemon, "odd", "odd-gateway", "own-model").await;
    let why = "odd-gateway doesn't work in this version of Aiden yet. Choose another provider.";
    assert!(told.contains(why), "{told}");
    assert_eq!(f.server.request_count(), 0);
    assert_eq!(read_json_file(&f.dir.join("models.json")), json!({ "providers": saved }));

    // With a protocol of its own, a built-in's name is only a name.
    for (id, chat) in [("google-vertex", "own-vertex"), ("mistral", "own-mistral")] {
        let own = json!({ "api": API_OPENAI_COMPLETIONS, "baseUrl": format!("{}/v1", f.server.base_url),
            "apiKey": "gateway-key", "models": [{ "id": "own-model" }] });
        save_providers(&f.dir, Value::Object(Object::from_iter([(id, own)])));
        assert!(models_on_the_phone(&f.dir, &env).contains("own-model"));
        f.server.push_step(reply("Through a gateway."));
        let told = turn(&f, &f.daemon, chat, id, "own-model").await;
        assert!(told.contains("Through a gateway."), "{told}");
    }
    // One model of a provider can speak a protocol of its own too.
    let mixed = json!({ "api": API_OPENAI_COMPLETIONS, "baseUrl": format!("{}/v1", f.server.base_url), "apiKey": "own-key",
        "models": [{ "id": "own-model" }, { "id": "odd-model", "api": "some-other-protocol" }] });
    save_providers(&f.dir, json!({ "mixed": mixed }));
    let phone = models_on_the_phone(&f.dir, &env);
    assert!(phone.contains("own-model") && !phone.contains("odd-model"), "{phone}");
    let told = turn(&f, &f.daemon, "refused", "mixed", "odd-model").await;
    assert!(told.contains("from mixed doesn't work in this version of Aiden yet. Choose another model."), "{told}");
    f.daemon.stop().await;
}

/// pi.dev, answered by a loopback server: `(fake server, what the refresh fetches with)`.
struct PiDev(FakeHttp);

impl HttpFetch for PiDev {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let path = request.url.strip_prefix("https://pi.dev").expect("only pi.dev is asked");
        let request = FetchRequest { url: format!("{}{path}", self.0.url()), ..request.clone() };
        aiden_providers::http::UreqFetch.fetch(&request)
    }
}

/// An HTTP date after the list this app was built with.
pub fn newer(seconds: i64) -> String {
    let at = time::OffsetDateTime::from_unix_timestamp(AIDEN_PI_CATALOG_GENERATED_AT / 1000 + seconds).unwrap();
    let (weekday, month) = (at.weekday().to_string(), at.month().to_string());
    let (hour, minute, second) = at.to_hms();
    format!("{}, {:02} {} {} {hour:02}:{minute:02}:{second:02} GMT", &weekday[..3], at.day(), &month[..3], at.year())
}

fn list_with(provider: &str, new_id: &str) -> Value {
    let mut model = aiden_pi_ai::catalog::pinned_models(provider)
        .into_iter()
        .find(|model| model.api == API_OPENAI_COMPLETIONS)
        .expect("a chat model");
    model.id = new_id.to_owned();
    model.name = "Brand new".to_owned();
    aiden_json::to_value(&model).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refreshed_list_is_saved_and_a_restarted_serve_uses_it() {
    let env = EnvSnapshot::from_pairs([("DEEPSEEK_API_KEY", "deepseek-key-otter"), ("GROQ_API_KEY", "groq-key-otter")]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env.clone()), ..FixtureOptions::default() }).await;
    save_providers(&f.dir, json!({ "deepseek": { "baseUrl": f.server.base_url.as_str() } }));
    let store = f.dir.join("models-store.json");
    // The npm CLI's file, with a model of another kind and a provider that is not set up here.
    let image = json!({ "id": "image-1", "type": "image", "provider": "groq", "api": "openai-images" });
    let others = json!({ "models": [], "checkedAt": 5, "lastModified": 0 });
    atomic_json(
        &store,
        &json!({ "groq": { "models": [image.clone()], "checkedAt": 1, "lastModified": 1, "etag": "\"npm\"" }, "xai": others.clone() }),
    )
    .unwrap();

    let answers = Arc::new(Mutex::new(true));
    let up = Arc::clone(&answers);
    let pi_dev = Arc::new(PiDev(FakeHttp::start(move |request| {
        let provider = request.path.trim_start_matches("/api/models/providers/");
        if !*up.lock().unwrap() {
            return Response::text(503, "down");
        }
        match provider {
            "deepseek" | "groq" => {
                Response::json(&aiden_json::to_string(&Value::Array(vec![list_with(provider, "brand-new")])))
                    .with_header("last-modified", newer(60))
                    .with_header("etag", "\"v1\"")
            }
            _ => Response::text(404, ""),
        }
    })));

    assert!(!models_on_the_phone(&f.dir, &env).contains("brand-new"), "nothing is fetched before the command");
    let told = turn(&f, &f.daemon, "before", "deepseek", "brand-new").await;
    assert!(told.contains("unavailable"), "{told}");
    assert!(pi_dev.0.requests().is_empty());

    let refreshed = refresh_model_lists(&f.dir, &env, pi_dev.clone()).await.unwrap();
    assert_eq!(refreshed, json!({ "aborted": false, "errors": {} }));
    let mut asked: Vec<String> = pi_dev.0.requests().iter().map(|request| request.path.clone()).collect();
    asked.sort();
    assert_eq!(asked, ["/api/models/providers/deepseek", "/api/models/providers/groq"], "only what is set up");
    for request in pi_dev.0.requests() {
        assert!(!format!("{:?}", request.headers).contains("otter"), "no key is sent to pi.dev");
    }
    let saved = read_json_file(&store);
    assert_eq!(*at(&saved, &["xai"]), others);
    let groq = at(&saved, &["groq", "models"]).as_array().unwrap();
    assert_eq!(
        groq.iter().map(|model| at(model, &["id"]).as_str().unwrap()).collect::<Vec<_>>(),
        ["brand-new", "image-1"]
    );
    assert_eq!(groq[1], image);
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&store).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);

    // serve is started again: it lists the new model and talks to it.
    f.daemon.stop().await;
    let options = DaemonChatsOptions { env: env.clone(), ..DaemonChatsOptions::default() };
    let daemon = DaemonChats::with_options(&f.dir, options);
    let phone = models_on_the_phone(&f.dir, &env);
    assert!(phone.contains("brand-new") && phone.contains("deepseek"), "{phone}");
    f.server.push_step(reply("From the new model."));
    let told = turn(&f, &daemon, "after", "deepseek", "brand-new").await;
    assert!(told.contains("From the new model."), "{told}");
    assert_eq!(f.server.requests().last().unwrap().body.get("model"), Some(&json!("brand-new")));

    // Within four hours nothing is asked. After that a failure is named and the list stays.
    refresh_model_lists(&f.dir, &env, pi_dev.clone()).await.unwrap();
    assert_eq!(pi_dev.0.requests().len(), 2);
    let mut aged: Object = read_json_file(&store).as_object().unwrap().clone();
    for id in ["deepseek", "groq"] {
        let mut entry = aged.get(id).and_then(Value::as_object).unwrap().clone();
        let earlier = entry.get("checkedAt").and_then(Value::as_f64).unwrap() - 5.0 * 3_600_000.0;
        entry.insert("checkedAt", Value::from(earlier));
        aged.insert(id, Value::Object(entry));
    }
    atomic_json(&store, &Value::Object(aged.clone())).unwrap();
    *answers.lock().unwrap() = false;
    let failed = refresh_model_lists(&f.dir, &env, pi_dev.clone()).await.unwrap();
    assert_eq!(*at(&failed, &["errors", "groq"]), json!("Model catalog request failed for groq: 503"));
    assert_eq!(at(&failed, &["errors"]).as_object().unwrap().len(), 2);
    assert_eq!(read_json_file(&store), Value::Object(aged));
    assert!(models_on_the_phone(&f.dir, &env).contains("brand-new"));

    // A damaged file is not replaced, and the built-in lists still work.
    std::fs::write(&store, "{ damaged").unwrap();
    let failed = refresh_model_lists(&f.dir, &env, pi_dev).await.unwrap();
    assert_eq!(at(&failed, &["errors"]).as_object().unwrap().len(), 2, "{failed:?}");
    assert_eq!(std::fs::read_to_string(&store).unwrap(), "{ damaged");
    let phone = models_on_the_phone(&f.dir, &env);
    assert!(phone.contains("deepseek") && !phone.contains("brand-new"), "{phone}");
    daemon.stop().await;
}
