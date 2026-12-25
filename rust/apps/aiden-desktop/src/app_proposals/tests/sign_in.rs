//! What the card of an approved server says about its browser sign-in, which Settings can change too.

use aiden_feature_settings::mcp::McpAuthorizeResult;
use aiden_mcp::fetch_policy::{FetchResponse, FetchSend, McpFetch};
use aiden_mcp::rpc::{McpError, McpFuture};
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
use aiden_rune_test::Harness;
use aiden_shell_core::route::Route;
use rune::{Cx, El, col};

use super::answers::approve;
use super::*;
use crate::hosts::mcp_controls::finish_authorize;

/// The server's address, answered here: it asks for a sign-in and nothing else.
struct Locked;

impl McpFetch for Locked {
    fn fetch<'a>(&'a self, _request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async { Ok(FetchResponse::empty(401)) })
    }
}

/// Keeps a finished browser sign-in for the server.
fn store_sign_in(s: &App, server_id: &str) {
    let servers = s.services.mcp.configured_servers();
    let server = servers.iter().find(|server| server.id == server_id).expect("the server");
    let session = McpOAuthSession {
        tokens: Some(OAuthTokens::bearer("synthetic")),
        ..McpOAuthSession::bound(mcp_oauth_binding_for_server(server).expect("binding"))
    };
    s.services.mcp.oauth().expect("browser sign-in").store().set(server_id, &session, &|| true).expect("saved");
}

/// The cards under the open chat's last saved reply.
fn last_reply_cards(s: &App, _: &mut Cx<App>) -> El {
    let chat = s.services.chats.get(&s.composer_chat_id()).unwrap();
    let reply = chat.as_ref().and_then(|chat| chat.get("messages")?.as_array()?.last().cloned());
    let reply = reply.map(|reply| serde_json::from_str(&aiden_json::to_string(&reply)).expect("the saved reply"));
    col().w(600.0).children(reply.iter().flat_map(|reply| message_cards(s, reply)))
}

#[test]
fn an_approved_servers_card_follows_a_sign_in_and_a_sign_out_wherever_they_happen() {
    let temp = TempDir::new().unwrap();
    let mut s = test_app(&temp);
    s.services.mcp.install_http_fetch(Arc::new(Locked));
    let ask = json!({
        "action": "propose_add", "serverId": "mcp-notes", "name": "Notes", "url": "https://mcp.example.com/mcp",
        "requiresOAuth": true,
    });
    let (chat_id, card) = chat_with(&mut s, "aiden_manage_mcp", ask);
    let (saved, error) = approve(&mut s, &card);
    assert_eq!((saved.status, error), (ProposalStatus::Approved, None));
    let id = saved.oauth_server_id.expect("the server to sign in to");
    s.navigate(Route::Chat { chat_id: chat_id.clone() });
    let mut h = Harness::mount(s, last_reply_cards, (800.0, 600.0), false);
    let button = format!("app-proposal-{}-sign-in", card.id);
    // Each step's own effect on the card, without anything else having it read again.
    let shows = |h: &mut Harness<App>, signed_in: bool, when: &str| {
        h.settle();
        assert_eq!(h.by_label("Signed in").is_some(), signed_in, "{when}");
        assert_eq!(h.by_key(&button).is_some(), !signed_in, "{when}");
    };
    let done = || Ok(McpAuthorizeResult { authorized: true, connection_error: None });
    shows(&mut h, false, "after the approval");

    h.update(|s, _| {
        store_sign_in(s, &id);
        finish_authorize(s, &id, done());
    });
    shows(&mut h, true, "a sign-in started in Settings");
    h.update(|s, _| s.mcp_sign_out(&id).expect("signed out"));
    shows(&mut h, false, "a sign-out in Settings");

    h.update(|s, _| {
        s.app_controls.proposals.signing_in(&id);
        store_sign_in(s, &id);
        finish_authorize(s, &id, done());
    });
    shows(&mut h, true, "a sign-in started on the card");
    h.update(|s, _| s.mcp_sign_out(&id).expect("signed out"));
    shows(&mut h, false, "a sign-out after the card's own sign-in");

    // A refused sign-in says why, until the server is signed in after all.
    h.update(|s, _| {
        s.app_controls.proposals.signing_in(&id);
        finish_authorize(s, &id, Err("The site refused.".to_owned()));
    });
    shows(&mut h, false, "a refused sign-in");
    assert!(h.by_label("The site refused.").is_some());
    // Another program that shares the profile signed in. Coming back to the chat reads it.
    h.update(|s, _| {
        store_sign_in(s, &id);
        s.navigate(Route::Settings { section: None });
        s.navigate(Route::Chat { chat_id: chat_id.clone() });
    });
    shows(&mut h, true, "after coming back to the chat");
    assert!(h.by_label("The site refused.").is_none());
}
