//! Rust-only: signing in to a built-in provider's account, from the dialog or setup's card to the
//! chat that uses it. One loopback fake answers for every hosted provider; the "browser" is the
//! recording opener and, for a redirect, a request of this test. Nothing reaches a provider.

use std::io::{Read as _, Write as _};
use std::sync::Arc;

use aiden_core::OpenRequest;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_providers::builtin_setup::{BUILTIN_AUTH_ANSWER, BUILTIN_DIALOG, open_builtin_setup};
use aiden_json::{Value, json};
use aiden_testkit::net::{FakeHttp, Request, Response};

const HOUR_MS: i64 = 3_600_000;

/// Starts the app with `answer` in place of every hosted provider. An address it does not know is
/// refused, as pi.dev's catalog is here.
fn launch(
    options: Options,
    answer: impl Fn(&Request) -> Option<Response> + Send + Sync + 'static,
) -> (AppHarness, Arc<FakeHttp>) {
    let hosted = Arc::new(FakeHttp::start(move |request| answer(request).unwrap_or_else(|| Response::text(404, ""))));
    let options = Options { hosted_providers: Some(hosted.url()), ..options };
    (AppHarness::launch(options), hosted)
}

pub(crate) fn event_stream(events: &[Value]) -> Response {
    let body: String = events
        .iter()
        .map(|event| match event.get("type").and_then(Value::as_str) {
            Some(name) => format!("event: {name}\ndata: {}\n\n", aiden_json::to_string(event)),
            None => format!("data: {}\n\n", aiden_json::to_string(event)),
        })
        .collect();
    Response::text(200, body).with_header("content-type", "text/event-stream")
}

/// A Chat Completions reply.
fn completion(text: &str) -> Response {
    let chunk = |delta: Value, finish: Value| {
        json!({ "id": "c", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
    };
    event_stream(&[
        chunk(json!({ "role": "assistant", "content": text }), Value::Null),
        chunk(json!({}), json!("stop")),
    ])
}

/// A Messages reply.
pub(crate) fn message(text: &str) -> Response {
    let usage = json!({ "input_tokens": 1, "output_tokens": 1 });
    event_stream(&[
        json!({ "type": "message_start", "message": { "id": "m", "type": "message", "role": "assistant", "model": "m",
            "content": [], "stop_reason": null, "usage": usage.clone() } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": usage }),
        json!({ "type": "message_stop" }),
    ])
}

fn to(hosted: &FakeHttp, path: &str) -> Vec<Request> {
    hosted.requests().into_iter().filter(|request| request.path.split('?').next() == Some(path)).collect()
}

fn opened(app: &AppHarness) -> Vec<String> {
    let urls = app.opener.requests().into_iter().filter_map(|request| match request {
        OpenRequest::Url(url) => Some(url),
        _ => None,
    });
    urls.collect()
}

/// Opens the setup of `id` from Settings → Providers.
fn set_up(app: &mut AppHarness, id: &str) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Providers);
    let provider = app.state().providers.list.iter().find(|provider| provider.id == id).cloned().expect("listed");
    app.h.update(move |s, tx| open_builtin_setup(s, &provider, Some("oauth"), tx));
    app.pump();
    app.click_key("builtin-provider-start");
}

fn stored(app: &AppHarness, id: &str) -> Option<Value> {
    app.state().services.provider_services.pi_credentials.read(id, None).expect("readable").map(Value::Object)
}

/// The model the person picks in the composer: the open chat's own one once it has messages.
pub(crate) fn choose(app: &mut AppHarness, provider: &str, model: &str) {
    app.h.update(|s, _| aiden_feature_models::ModelsHost::choose_model(s, provider, model));
    app.pump();
}

#[test]
fn a_copilot_account_signs_in_with_a_code_and_chats_with_its_own_models() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), |request| {
        Some(match request.path.as_str() {
            "/github.com/login/device/code" => Response::json(
                r#"{"device_code":"d","user_code":"ABCD-1234","interval":1,"expires_in":900,"verification_uri":"https://github.com/login/device"}"#,
            ),
            "/github.com/login/oauth/access_token" => Response::json(r#"{"access_token":"gho_1"}"#),
            "/api.github.com/copilot_internal/v2/token" => {
                Response::json(r#"{"token":"copilot-token","expires_at":4102444800}"#)
            }
            "/api.individual.githubcopilot.com/models" => Response::json(
                r#"{"data":[{"id":"gemini-4-carbon","model_picker_enabled":true,"policy":{"state":"enabled"}}]}"#,
            ),
            "/api.individual.githubcopilot.com/chat/completions" => completion("Hello from Copilot."),
            _ => return None,
        })
    });
    app.finish_lm_studio_onboarding();
    set_up(&mut app, "github-copilot");
    app.wait_until("GitHub's question", |a| a.h.by_key(BUILTIN_AUTH_ANSWER).is_some());
    assert!(!app.is_disabled("button", "Continue"), "an empty answer is github.com");
    app.click_button("Continue");
    app.wait_until("the code", |a| a.has_text("Use code ABCD-1234 in the browser that just opened."));
    assert_eq!(opened(&app), ["https://github.com/login/device"]);
    app.wait_until("the account", |a| a.h.by_key(BUILTIN_DIALOG).is_none());
    let listed = |a: &AppHarness| a.state().providers.list.iter().find(|p| p.id == "github-copilot").cloned().unwrap();
    app.wait_until("its models", |a| listed(a).models == ["gemini-4-carbon"]);
    assert!(listed(&app).has_key);
    assert_eq!(stored(&app, "github-copilot").unwrap().get("refresh"), Some(&json!("gho_1")));

    app.click_button("Back to app");
    choose(&mut app, "github-copilot", "gemini-4-carbon");
    app.send("Hi");
    app.wait_for_reply("Hello from Copilot.");
    let chat = &to(&hosted, "/api.individual.githubcopilot.com/chat/completions")[0];
    assert_eq!(chat.header("authorization"), Some("Bearer copilot-token"));
}

#[test]
fn setup_signs_in_to_openrouter_and_goes_on_with_it() {
    let (mut app, hosted) = launch(Options::default().empty(), |request| {
        Some(match request.path.as_str() {
            "/openrouter.ai/api/v1/auth/keys" => Response::json(r#"{"key":"sk-or-account"}"#),
            _ => return None,
        })
    });
    app.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());
    app.fill(aiden_feature_onboarding::view::NAME_KEY, aiden_e2e::E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("the connection methods", |a| a.role("heading", "Connect your AI").is_some());
    app.click_key("onboarding-choice-openrouter");
    app.wait_until("its methods", |a| a.h.by_key("onboarding-builtin-method-openrouter-oauth").is_some());
    app.click_key("onboarding-builtin-method-openrouter-oauth");
    app.wait_until("the page", |a| !opened(a).is_empty());

    // The browser comes back to the address that the page was given.
    let page = url::Url::parse(&opened(&app)[0]).unwrap();
    assert_eq!(page.host_str(), Some("openrouter.ai"));
    let callback = page.query_pairs().find(|(name, _)| name == "callback_url").expect("a callback").1.into_owned();
    let callback = url::Url::parse(&callback).unwrap();
    let mut browser = std::net::TcpStream::connect(("127.0.0.1", callback.port().unwrap())).unwrap();
    write!(browser, "GET {}?code=c HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n", callback.path()).unwrap();
    let mut answer = String::new();
    browser.read_to_string(&mut answer).unwrap();
    assert!(answer.contains("Your OpenRouter account is connected"), "{answer}");

    app.wait_until("the account", |a| a.state().live_toasts().iter().any(|toast| toast == "OpenRouter connected."));
    app.click_starting("button", "Continue");
    app.wait_until("the next step", |a| a.role("heading", "Project folder & safety").is_some());
    assert_eq!(app.state().providers.selection.provider_id, "openrouter");
    assert_eq!(stored(&app, "openrouter").unwrap().get("access"), Some(&json!("sk-or-account")));
    assert_eq!(to(&hosted, "/openrouter.ai/api/v1/auth/keys").len(), 1);
}

/// What Electron stored is used as it is: an expired token is refreshed for the first message, and
/// the rotated one is kept for the next.
#[test]
fn an_expired_claude_sign_in_is_refreshed_for_the_chat_that_needs_it() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), |request| {
        Some(match request.path.split('?').next().unwrap_or_default() {
            "/platform.claude.com/v1/oauth/token" => {
                Response::json(r#"{"access_token":"sk-ant-oat01-new","refresh_token":"rt-2","expires_in":28800}"#)
            }
            "/api.anthropic.com/v1/messages" => message("Hello from Claude."),
            _ => return None,
        })
    });
    app.finish_lm_studio_onboarding();
    let credential = expired(&app, "sk-ant-oat01-old");
    store(&mut app, "anthropic", credential);
    choose(&mut app, "anthropic", "claude-haiku-5-5");
    app.send("Hi");
    app.wait_for_reply("Hello from Claude.");
    app.send("Again");
    app.wait_until("the second message", |_| to(&hosted, "/api.anthropic.com/v1/messages").len() >= 2);

    let refreshes = to(&hosted, "/platform.claude.com/v1/oauth/token");
    assert_eq!(refreshes.len(), 1);
    assert!(refreshes[0].body_text().contains("\"rt-1\""));
    for chat in to(&hosted, "/api.anthropic.com/v1/messages") {
        assert_eq!(chat.header("authorization"), Some("Bearer sk-ant-oat01-new"));
        assert_eq!(chat.header("x-api-key"), None);
    }
    assert_eq!(stored(&app, "anthropic").unwrap().get("refresh"), Some(&json!("rt-2")));
}

#[test]
fn leaving_the_page_or_closing_the_window_ends_a_sign_in() {
    let (mut app, hosted) = launch(Options::default(), |_| None);
    app.finish_lm_studio_onboarding();
    let asks = |a: &AppHarness| a.has_text("Select Anthropic login method:");
    set_up(&mut app, "anthropic");
    app.wait_until("the method", asks);
    app.h.update(|s, tx| {
        aiden_feature_settings::shell::open_section(s, aiden_settings_core::SettingsSection::Appearance, tx);
    });
    app.pump();
    assert!(app.state().providers_ui.builtin.is_none(), "the dialog is gone with its page");

    // The earlier sign-in is over: another one can start.
    set_up(&mut app, "anthropic");
    app.wait_until("the method again", asks);
    app.h.update(|s, tx| assert_eq!(s.handle_close_request(tx), rune::CloseResponse::Close));
    assert!(app.state().providers_ui.builtin.is_none());
    assert_eq!(stored(&app, "anthropic"), None);
    assert!(hosted.requests().is_empty() && opened(&app).is_empty(), "nothing was asked of anyone");
}

/// Stores what a sign-in would have, as Electron leaves it behind.
pub(crate) fn store(app: &mut AppHarness, id: &str, credential: Value) {
    let credential = credential.as_object().unwrap().clone();
    let store = app.state().services.provider_services.pi_credentials.clone();
    store.modify(id, Box::new(move |_| Ok(Some(credential))), None).expect("stored");
    app.h.update(|s, _| s.reload_providers());
}

fn expired(app: &AppHarness, access: &str) -> Value {
    json!({ "type": "oauth", "access": access, "refresh": "rt-1", "expires": (app.state().now() - HOUR_MS) as f64 })
}

/// `assertPiModelAvailable`: a chat may still name a model that the account lost.
#[test]
fn a_saved_model_that_the_account_may_not_use_is_refused_with_nothing_sent() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), |_| None);
    app.finish_lm_studio_onboarding();
    let expires = (app.state().now() + 24 * HOUR_MS) as f64;
    let credential = json!({ "type": "oauth", "access": "copilot-token", "refresh": "gho_1", "expires": expires,
        "availableModelIds": ["gemini-4-carbon"] });
    store(&mut app, "github-copilot", credential);
    let other =
        aiden_pi_ai::catalog::pinned_models("github-copilot").into_iter().find(|model| model.id != "gemini-4-carbon");
    let other = other.expect("another model").id;
    choose(&mut app, "github-copilot", &other);
    // `modelReadinessMessage` (chat-pane.tsx:893-894) holds the composer.
    app.send("Hi");
    app.wait_until("the reason", |a| a.has_text_containing("Choose a model from GitHub Copilot."));
    assert_eq!(app.state().open_chat_id(), None, "nothing started");
    // A turn that starts without the composer is refused as well.
    app.h.update(|s, _| s.send_message("Hi").expect("the message is saved"));
    let refusal = format!("Model \"{other}\" is not currently available through Pi's GitHub Copilot provider.");
    app.wait_until("the refusal", |a| a.has_text_containing(&refusal));
    assert_eq!(to(&hosted, "/api.individual.githubcopilot.com/chat/completions").len(), 0);
}

/// GitHub takes its token as a bearer for Claude models too, never as an Anthropic key.
#[test]
fn a_claude_model_of_a_copilot_account_answers() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), |request| {
        request
            .path
            .starts_with("/api.individual.githubcopilot.com/v1/messages")
            .then(|| message("Hello from Claude at GitHub."))
    });
    app.finish_lm_studio_onboarding();
    let claude = aiden_pi_ai::catalog::pinned_models("github-copilot")
        .into_iter()
        .find(|model| model.api == aiden_pi_ai::types::API_ANTHROPIC_MESSAGES)
        .expect("a Claude model")
        .id;
    let credential = json!({ "type": "oauth", "access": "copilot-token", "refresh": "gho_1", "expires": 4_102_444_800_000.0,
        "availableModelIds": [claude.as_str()] });
    store(&mut app, "github-copilot", credential);
    choose(&mut app, "github-copilot", &claude);
    app.send("Hi");
    app.wait_for_reply("Hello from Claude at GitHub.");
    let sent = to(&hosted, "/api.individual.githubcopilot.com/v1/messages");
    let turn = sent.iter().find(|request| request.body_text().contains("Hi")).expect("the turn's request");
    assert_eq!(turn.header("authorization"), Some("Bearer copilot-token"));
    assert_eq!(turn.header("x-api-key"), None);
    assert_eq!(turn.header("x-initiator"), Some("user"));
    assert_eq!(turn.header("openai-intent"), Some("conversation-edits"));
}

/// Rust-only: this app can't send to these providers, so they are not offered. A chat that still names
/// one says so, and nothing that is saved for it is lost.
#[test]
fn a_provider_without_a_transport_is_not_offered_and_a_chat_that_names_it_says_why() {
    let options = Options::default()
        .with_workspace("Aiden E2E workspace")
        .with_env("GOOGLE_CLOUD_API_KEY", "ordinary-vertex-credential")
        .with_env("MISTRAL_API_KEY", "ordinary-mistral-credential");
    let (mut app, hosted) = launch(options, |_| None);
    app.finish_lm_studio_onboarding();
    for (id, name, model) in [
        ("google-vertex", "Google Vertex AI", "gemini-4-argon"),
        ("amazon-bedrock", "Amazon Bedrock", "us.anthropic.claude-opus-5-5"),
        ("mistral", "Mistral", "mistral-medium-latest"),
        ("azure", "Azure", "gpt-6.2-sol"),
        ("cloudflare-workers-ai", "Cloudflare Workers AI", "@cf/zai-org/glm-5.3"),
    ] {
        store(&mut app, id, json!({ "type": "api_key", "key": format!("stored-{id}-credential") }));
        app.pump();
        assert!(app.state().providers.list.iter().all(|provider| provider.id != id), "{id}");
        app.click_button("New Agent");
        choose(&mut app, id, model);
        app.send("Hi");
        let why = format!("{name} doesn't work in this version of Aiden yet. Choose another provider.");
        app.wait_until(&why, |a| a.has_text_containing(&why));
        assert!(stored(&app, id).is_some(), "the saved key stays");
        let settings = app.state().services.settings.get().expect("the settings");
        assert_eq!(settings.last_provider_id.as_deref(), Some(id), "the choice stays");
    }
    assert!(hosted.requests().iter().all(|request| !request.body_text().contains("Hi")));
}

/// An account that cannot be read is an error, never a reason to use another key.
#[test]
fn an_unreadable_sign_in_never_falls_back_to_the_environments_key() {
    let options = Options::default().with_workspace("Aiden E2E workspace").with_env("ANTHROPIC_API_KEY", "sk-ant-env");
    let (mut app, hosted) = launch(options, |request| {
        request.path.starts_with("/api.anthropic.com/v1/messages").then(|| message("Hello from Claude."))
    });
    app.finish_lm_studio_onboarding();
    choose(&mut app, "anthropic", "claude-haiku-5-5");
    app.send("Hi");
    app.wait_for_reply("Hello from Claude.");
    let sent = to(&hosted, "/api.anthropic.com/v1/messages").len();
    let file = app.paths().user_data.join(aiden_secrets::pi_store::FILE);
    std::fs::write(file, "{ damaged").unwrap();
    app.send("Again");
    app.wait_until("the failure", |a| a.has_text_containing("Credential store read failed for anthropic"));
    assert_eq!(to(&hosted, "/api.anthropic.com/v1/messages").len(), sent);
}

/// Stop does not wait for the token endpoint. The refresh goes on, because the provider may have
/// retired the old refresh token already.
#[test]
fn stop_ends_a_reply_that_waits_for_its_sign_in_and_the_new_token_is_still_saved() {
    let (answer, answered) = std::sync::mpsc::channel::<()>();
    let answered = std::sync::Mutex::new(answered);
    let (ask, asked) = std::sync::mpsc::channel::<()>();
    // Without a chat title, whose own request would wait for the same token and then go on.
    let options = Options { chat_titles: false, ..Options::default().with_workspace("Aiden E2E workspace") };
    let (mut app, hosted) = launch(options, move |request| {
        (request.path == "/platform.claude.com/v1/oauth/token").then(|| {
            ask.send(()).ok();
            answered.lock().unwrap().recv().ok();
            Response::json(r#"{"access_token":"sk-ant-oat01-new","refresh_token":"rt-2","expires_in":28800}"#)
        })
    });
    app.finish_lm_studio_onboarding();
    let credential = expired(&app, "sk-ant-oat01-old");
    store(&mut app, "anthropic", credential);
    choose(&mut app, "anthropic", "claude-haiku-5-5");
    app.send("Hi");
    app.wait_until("the refresh", |_| asked.try_recv().is_ok());
    app.click_button("Stop generating");
    app.wait_until("the stop", |a| a.button("Stop generating").is_none());
    assert_eq!(stored(&app, "anthropic").unwrap().get("refresh"), Some(&json!("rt-1")), "still held");
    answer.send(()).unwrap();
    app.wait_until("the new token", |a| stored(a, "anthropic").unwrap().get("refresh") == Some(&json!("rt-2")));
    for _ in 0..50 {
        app.pump();
    }
    assert!(to(&hosted, "/api.anthropic.com/v1/messages").is_empty(), "nothing was sent to Claude");
}

/// Voice uses the account as chat does: refreshed first, and never replaced by another key.
#[test]
fn dictation_refreshes_an_expired_openai_account_and_refuses_an_unreadable_one() {
    let options = Options::default().with_env("OPENAI_API_KEY", "sk-env");
    let (mut app, hosted) = launch(options, |request| {
        Some(match request.path.as_str() {
            "/auth.openai.com/api/accounts/oauth/token" => Response::json(
                r#"{"access_token":"account-new","refresh_token":"rt-2","expires_in":3600,"scope":"openid chatgpt.tokens.use.direct"}"#,
            ),
            "/v1/audio/transcriptions" => Response::json(r#"{"text":"spoken words"}"#),
            _ => return None,
        })
    });
    app.finish_lm_studio_onboarding();
    let mut credential = expired(&app, "account-old");
    credential.as_object_mut().unwrap().insert("clientId", json!("issued"));
    store(&mut app, "openai", credential);
    crate::voice_dictation::route_openai_to(&mut app, &format!("{}/v1", hosted.url()));
    crate::voice_dictation::patch_settings(&mut app, json!({ "voiceProvider": "openai", "voiceModel": "whisper-1" }));
    let field = crate::voice_dictation::FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));
    let speak = |app: &mut AppHarness| {
        app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
        for _ in 0..20 {
            app.pump();
        }
        app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    };
    speak(&mut app);
    app.wait_until("the words", |a| {
        *pasted.lock().unwrap() == ["spoken words"]
            && matches!(a.state().dictation_pill.stage, aiden_feature_voice::pill::DictationPillStage::Done { .. })
    });
    let uploads = to(&hosted, "/v1/audio/transcriptions");
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0].header("authorization"), Some("Bearer account-new"));

    let file = app.paths().user_data.join(aiden_secrets::pi_store::FILE);
    std::fs::write(file, "{ damaged").unwrap();
    speak(&mut app);
    for _ in 0..200 {
        app.pump();
    }
    assert_eq!(to(&hosted, "/v1/audio/transcriptions").len(), 1, "the environment's key is not used");
}
