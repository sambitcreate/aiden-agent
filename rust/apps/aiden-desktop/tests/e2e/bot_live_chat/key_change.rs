//! A running Bot reply ends when what it may use changes: a provider's key, a connector or its sign-in
//! (`invalidateBotRuntimeInventoryAuthority` in `main/services/secrets.ts`, `portable-config.ts` and
//! `mcp-oauth-store.ts`).

use aiden_desktop::providers::services::provider_connection;
use aiden_e2e::{AppHarness, Options};
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};

use super::outside_content::{create_bot, launch, open};
use super::pause_and_stop::{asked_model, running};

const BOT: &str = "bot-keyed";

/// Asks the Bot something its model starts to answer and never finishes.
#[must_use]
fn answering(app: &mut AppHarness, prompt: &str) -> aiden_fake_provider::StreamedReplyController {
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("a reply that hangs");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("the Bot's model is asked", |a| asked_model(a, BOT, prompt));
    reply
}

fn signed_in(grant: &str, token: &str) -> McpOAuthSession {
    McpOAuthSession {
        tokens: Some(OAuthTokens {
            access_token: token.to_owned(),
            token_type: "Bearer".to_owned(),
            ..OAuthTokens::default()
        }),
        grant_id: Some(grant.to_owned()),
        ..McpOAuthSession::bound("https://mail.example.test/mcp")
    }
}

/// rust-only: a new key for a provider, a removed connector and a connector signed out each end the reply
/// that was checked before; a connector's renewed token doesn't, or a Bot's own call would end its reply
#[test]
fn a_running_reply_ends_when_a_key_or_a_connector_changes_and_not_when_a_token_is_renewed() {
    let mut app = launch(Options::default().empty());
    crate::mcp_turn::add_fixture_server(&app, &[]);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let sign_ins = std::sync::Arc::clone(app.state().services.mcp.oauth().expect("browser sign-in").store());
    sign_ins.set("mcp-mail", &signed_in("grant-1", "first"), &|| true).expect("the sign-in");

    let _news = answering(&mut app, "What is in the news?");
    sign_ins.set("mcp-mail", &signed_in("grant-1", "renewed"), &|| true).expect("the renewed token");
    let ended = app.try_wait_until(1_000, &|a| !running(a, BOT));
    assert!(!ended, "a renewed token changes nothing");
    sign_ins.clear("mcp-mail", &|| true).expect("sign out");
    app.wait_until("the sign-out ended the reply", |a| !running(a, BOT));

    let _television = answering(&mut app, "What is on television?");
    let provider = app.state().services.providers.all().into_iter().next().expect("a provider");
    let keys = &app.state().services.provider_services.key_store;
    keys.save(&provider_connection(&provider), "another key").expect("the new key");
    app.wait_until("the new key ended the reply", |a| !running(a, BOT));

    let _dinner = answering(&mut app, "What is for dinner?");
    let remove = |document: &mut aiden_json::Value| {
        document.as_object_mut().expect("config.json").insert("mcpServers", aiden_json::json!([]));
        Ok(())
    };
    app.state().services.stores.portable.update(remove, &|| true, None).expect("remove the connector");
    app.wait_until("the removed connector ended the reply", |a| !running(a, BOT));
}
