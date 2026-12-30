//! Rust-only: Mistral, Amazon Bedrock, Azure, Google Vertex AI and Cloudflare, from the setup dialog to
//! the chat. One loopback fake answers for all of them with what was recorded with the pinned Pi client;
//! the home folder with the AWS profile is this test's own.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_providers::builtin_setup::{BUILTIN_AUTH_ANSWER, BUILTIN_DIALOG};
use aiden_json::{Value, json};
use aiden_testkit::net::{Request, Response};

use crate::account_sign_in::{choose, launch, set_up_with, store, stored, to};

/// The recorded answer of whichever provider `request` is for.
fn answer(request: &Request) -> Option<Response> {
    let path = request.path.split('?').next().unwrap_or_default();
    let case = if path.starts_with("/api.mistral.ai/") {
        "mistral-text"
    } else if path.ends_with("/converse-stream") {
        "bedrock-text"
    } else if path.starts_with("/house.openai.azure.com/") {
        "azure-text"
    } else if path.ends_with(":streamGenerateContent") {
        "vertex-api-key"
    } else if path.ends_with("/chat/completions") {
        "cloudflare-gateway-compat"
    } else {
        return None;
    };
    Some(Response::recorded(case))
}

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.settle();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

/// Sends a message with `model` in a chat of its own; the request that carried it.
fn ask(app: &mut AppHarness, hosted: &aiden_testkit::net::FakeHttp, id: &str, model: &str, said: &str) -> Request {
    app.click_button("New Agent");
    choose(app, id, model);
    let question = format!("A question for {id}");
    app.send(&question);
    app.wait_for_reply(said);
    let sent = hosted.requests();
    sent.into_iter().rev().find(|request| request.body_text().contains(&question)).expect("the chat's request")
}

/// Every provider that Pi has is in the list, and a key that was stored for it, by this app or by
/// Electron, answers a chat.
#[test]
fn a_stored_sign_in_of_each_cloud_provider_answers_a_chat() {
    let options = Options::default()
        .with_workspace("Aiden E2E workspace")
        .with_env("AZURE_OPENAI_RESOURCE_NAME", "house")
        .with_env("CLOUDFLARE_ACCOUNT_ID", "another-account");
    let (mut app, hosted) = launch(options, answer);
    app.finish_lm_studio_onboarding();
    let key = |env: Value| json!({ "type": "api_key", "key": "stored-key", "env": env });
    let account = json!({ "CLOUDFLARE_ACCOUNT_ID": "account", "CLOUDFLARE_GATEWAY_ID": "gateway" });
    let bearer = Some("Bearer stored-key");
    for (id, model, said, env, path, header, value) in [
        (
            "mistral",
            "mistral-medium-latest",
            "Hello ✓",
            json!({}),
            "/api.mistral.ai/v1/chat/completions",
            "authorization",
            bearer,
        ),
        (
            "amazon-bedrock",
            "us.anthropic.claude-opus-5-5",
            "Hello ✓",
            json!({}),
            "/bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-opus-5-5/converse-stream",
            "authorization",
            bearer,
        ),
        (
            "azure",
            "gpt-6.2-sol",
            "Hi",
            json!({}),
            "/house.openai.azure.com/openai/v1/responses",
            "api-key",
            Some("stored-key"),
        ),
        (
            "google-vertex",
            "gemini-4-argon",
            "Hello",
            json!({}),
            "/aiplatform.googleapis.com/v1/publishers/google/models/gemini-4-argon:streamGenerateContent",
            "x-goog-api-key",
            Some("stored-key"),
        ),
        (
            "cloudflare-workers-ai",
            "@cf/zai-org/glm-5.3",
            "Hi",
            account.clone(),
            "/api.cloudflare.com/client/v4/accounts/account/ai/v1/chat/completions",
            "authorization",
            bearer,
        ),
        (
            "cloudflare-ai-gateway",
            "workers-ai/@cf/zai-org/glm-5.3",
            "Hi",
            account,
            "/gateway.ai.cloudflare.com/v1/account/gateway/compat/chat/completions",
            "cf-aig-authorization",
            bearer,
        ),
    ] {
        store(&mut app, id, key(env));
        app.pump();
        let listed = app.state().providers.list.iter().find(|provider| provider.id == id).cloned();
        assert!(listed.is_some_and(|provider| provider.has_key), "{id} is set up");
        let sent = ask(&mut app, &hosted, id, model, said);
        assert_eq!(sent.path.split('?').next(), Some(path), "{id}");
        assert_eq!(sent.header(header), value, "{id} {header}");
    }
}

/// Bedrock with a profile that is on the computer: chosen in the dialog, stored without any key, and used
/// to sign the chat's request.
#[test]
fn an_aws_profile_is_chosen_in_the_setup_and_signs_the_chat() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), answer);
    app.finish_lm_studio_onboarding();
    let folder = app.paths().home.join(".aws");
    std::fs::create_dir_all(&folder).unwrap();
    let profile = "[house]\naws_access_key_id = AKIDHOUSE\naws_secret_access_key = house-secret\nregion = eu-west-1\n";
    std::fs::write(folder.join("credentials"), profile).unwrap();

    set_up_with(&mut app, "amazon-bedrock", "api_key");
    app.wait_until("the ways in", |a| a.has_text("Select Amazon Bedrock authentication method:"));
    snap(&mut app, "bedrock-setup-method");
    app.click_button("AWS profile");
    app.wait_until("the profile", |a| a.h.by_key(BUILTIN_AUTH_ANSWER).is_some());
    let explained = "Amazon Bedrock supports AWS profiles, IAM credentials, and role-based credentials.";
    assert!(app.has_text_containing(explained), "what the answer means stays beside the question");
    snap(&mut app, "bedrock-setup-profile");
    app.fill(BUILTIN_AUTH_ANSWER, "house");
    app.click_button("Continue");
    app.wait_until("the setup is over", |a| a.h.by_key(BUILTIN_DIALOG).is_none());
    let credential = json!({ "type": "api_key", "env": { "AWS_PROFILE": "house" } });
    assert_eq!(stored(&app, "amazon-bedrock"), Some(credential));
    let row = |a: &AppHarness| a.state().providers.list.iter().find(|p| p.id == "amazon-bedrock").cloned().unwrap();
    app.wait_until("the provider is set up", |a| row(a).has_key);

    app.click_button("Back to app");
    let sent = ask(&mut app, &hosted, "amazon-bedrock", "us.anthropic.claude-opus-5-5", "Hello ✓");
    let signature = sent.header("authorization").unwrap_or_default();
    assert!(signature.starts_with("AWS4-HMAC-SHA256 Credential=AKIDHOUSE/"), "{signature}");
}

/// Cloudflare's three questions; an open one stores nothing.
#[test]
fn cloudflares_ids_are_asked_for_in_the_setup() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), answer);
    app.finish_lm_studio_onboarding();
    let id = "cloudflare-ai-gateway";
    let answer = |app: &mut AppHarness, question: &str, text: &str| {
        app.wait_until(question, |a| a.has_text(question));
        app.fill(BUILTIN_AUTH_ANSWER, text);
        app.click_button("Continue");
    };
    set_up_with(&mut app, id, "api_key");
    answer(&mut app, "Enter Cloudflare API key", "entered-key");
    answer(&mut app, "Enter Cloudflare account ID", " ");
    app.wait_until("the reason", |a| a.has_text_containing("Nothing was entered."));
    assert_eq!(stored(&app, id), None);

    app.click_key("builtin-provider-start");
    answer(&mut app, "Enter Cloudflare API key", "entered-key");
    answer(&mut app, "Enter Cloudflare account ID", "account");
    answer(&mut app, "Enter Cloudflare AI Gateway ID", "gateway");
    app.wait_until("the setup is over", |a| a.h.by_key(BUILTIN_DIALOG).is_none());
    app.click_button("Back to app");
    let sent = ask(&mut app, &hosted, id, "workers-ai/@cf/zai-org/glm-5.3", "Hi");
    assert_eq!(sent.path, "/gateway.ai.cloudflare.com/v1/account/gateway/compat/chat/completions");
    assert_eq!(sent.header("cf-aig-authorization"), Some("Bearer entered-key"));
    assert_eq!(to(&hosted, "/gateway.ai.cloudflare.com/v1/account/gateway/compat/chat/completions").len(), 1);
}
