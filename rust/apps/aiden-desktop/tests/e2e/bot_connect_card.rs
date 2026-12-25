//! port-of: tests/e2e/bot-connect-card.spec.ts
//!
//! A Connect card in a Bot's chat, through the mounted app: the card is a real saved entry, the
//! app's own live view reads what it shows (`connectCardStatus`), and the person's tap changes the
//! Bot's saved access. TS substitutes the Bot IPC here; nothing is substituted in this port. The
//! connector is set up with a saved sign-in in the test profile, and answered inside the test.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aiden_bot_runtime::durable_harness::USER_ENTRY_KIND;
use aiden_bot_runtime::live_projection::BOT_CONNECT_CARD_ENTRY_KIND;
use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
use aiden_bots::capability::shared::{BotCustomSelection, BotFileScopeKind};
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::mcp::{McpHostCall, McpSaveOptions};
use aiden_json::Value;
use aiden_mcp::fetch_policy::{FetchResponse, FetchSend, McpFetch};
use aiden_mcp::presets::{McpPresetHost, server_from_preset};
use aiden_mcp::rpc::{McpError, McpFuture};
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
use serde_json::json;

const REASON: &str = "So I can file your meeting notes in Notion.";

/// Notion's connector service, answered inside the test: the real address is never reached. Only the
/// saved sign-in gets an answer, so the app must really send it.
struct Notion;

impl McpFetch for Notion {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            if request.url != "https://mcp.notion.com/mcp" {
                return Err(McpError::io(format!("an unexpected address: {}", request.url)));
            }
            if request.headers.get("authorization") != Some("Bearer e2e-token") {
                return Ok(FetchResponse::empty(401));
            }
            if request.method != "POST" {
                return Ok(FetchResponse::empty(if request.method == "GET" { 405 } else { 200 }));
            }
            let message: serde_json::Value =
                serde_json::from_slice(request.body.as_deref().unwrap_or_default()).unwrap_or_default();
            let Some(id) = message.get("id") else { return Ok(FetchResponse::empty(202)) };
            let result = match message["method"].as_str() {
                Some("initialize") => json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "notion", "version": "1" },
                }),
                Some("tools/list") => json!({
                    "tools": [{ "name": "search", "inputSchema": { "type": "object", "properties": {} } }],
                }),
                _ => json!({}),
            };
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
            Ok(FetchResponse::bytes(200, reply.to_string()).header("content-type", "application/json"))
        })
    }
}

/// Notion is connected in Aiden: its connector is saved and its browser sign-in is stored.
pub(crate) fn connect_notion(app: &AppHarness) {
    let catalog = aiden_mcp::catalog::connector_catalog();
    let preset = catalog.iter().find(|entry| entry.id == "notion").expect("Notion");
    let server = server_from_preset(preset, None, &McpPresetHost::current()).expect("the Notion connector");
    let saved = server.to_value();
    let services = &app.state().services;
    services
        .stores
        .portable
        .update(
            |document| {
                if let Some(object) = document.as_object_mut() {
                    object.insert("mcpServers", Value::Array(vec![saved.clone()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save the connector");
    let session = McpOAuthSession {
        tokens: Some(OAuthTokens::bearer("e2e-token")),
        ..McpOAuthSession::bound(mcp_oauth_binding_for_server(&server).expect("binding"))
    };
    services.mcp.oauth().expect("browser sign-in").store().set(&server.id, &session, &|| true).expect("save sign-in");
}

/// A Bot with Custom access that names no connection, and a saved Connect card in its chat.
pub(crate) fn bot_with_card(app: &AppHarness, bot_id: &str, name: &str) {
    let runtime = &app.state().services.bots.runtime;
    let catalog = runtime.capability_catalog_snapshot().expect("catalog").catalog;
    let (provider_id, model_id) = catalog
        .providers
        .iter()
        .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
        .expect("a configured model");
    let home = catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).expect("Bot home");
    let access = AppBotAccessUpdate {
        access_mode: "custom".to_owned(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: None,
        web_search_enabled: None,
        provider_id: None,
        model_id: None,
        vision_model: None,
        custom: Some(BotCustomSelection {
            provider_id,
            model_id,
            file_scope_ids: vec![home.id.clone()],
            shell_enabled: false,
            connection_ids: Vec::new(),
            skill_ids: Vec::new(),
            other_capability_ids: Vec::new(),
        }),
    };
    bot_with_access_and_card(app, bot_id, name, Some(access));
}

/// A Bot whose chat holds a saved Connect card. Without `access` it may use every connection.
fn bot_with_access_and_card(app: &AppHarness, bot_id: &str, name: &str, access: Option<AppBotAccessUpdate>) {
    let runtime = &app.state().services.bots.runtime;
    runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(bot_id.to_owned()),
            bot: BotCreateInput::new(name, "Keeps my notes tidy").description("Keeps my notes tidy"),
            access,
            grant_full_web_search: false,
            preset_id: None,
            source: None,
        })
        .expect("create the Bot");
    let sessions = runtime.sessions.clone();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        let conversation = sessions.conversation(bot_id).await.expect("conversation");
        conversation
            .append_entry(USER_ENTRY_KIND, None, vec![json!({ "role": "user", "content": "Tidy my meeting notes" })])
            .expect("append the message");
        conversation
            .append_entry(
                BOT_CONNECT_CARD_ENTRY_KIND,
                Some(json!({ "pluginId": "notion", "reason": REASON, "status": "pending" })),
                Vec::new(),
            )
            .expect("append the card");
    });
}

/// The connections this Bot's saved access names.
fn connections(app: &AppHarness, bot_id: &str) -> Vec<String> {
    let access = app.state().services.bots.runtime.app_service.bot_access(bot_id).expect("access");
    assert_eq!(access.access_mode, "custom");
    access.custom.expect("custom access").connection_ids
}

pub(crate) fn open_bot(app: &mut AppHarness, name: &str) {
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.wait_until("the Bot is listed", |a| a.starting_with("button", name).is_some());
    app.click_starting("button", name);
}

pub(crate) fn launch() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.state().services.mcp.install_http_fetch(std::sync::Arc::new(Notion));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.wait_until("Bots are ready", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge the notice");
    app.state().services.bots.runtime.app_service.initialize().expect("initialize");
    app
}

/// ts: a connect card for an app this Bot's access leaves out adds it only on the person's tap
#[test]
fn a_connect_card_for_an_app_this_bots_access_leaves_out_adds_it_only_on_the_persons_tap() {
    let mut app = launch();
    connect_notion(&app);
    bot_with_card(&app, "bot-notes", "Note Keeper");
    open_bot(&mut app, "Note Keeper");

    app.wait_until("the card asks to add Notion", |a| a.role("group", "Connect Notion").is_some());
    assert!(app.has_text(REASON));
    assert!(connections(&app, "bot-notes").is_empty(), "showing the card grants nothing");

    app.click_button("Connect Notion");
    app.wait_until("the card reads Connected", |a| a.role("group", "Notion").is_some() && a.has_text("Connected"));
    assert!(app.button("Connect Notion").is_none(), "there is nothing left to tap");
    assert_eq!(connections(&app, "bot-notes").len(), 1, "the tap added Notion to this Bot's access");
    let refusals: Vec<&str> = app.state().bots_ui.chat_pane.toasts.iter().map(|t| t.message.as_str()).collect();
    assert!(refusals.is_empty(), "{refusals:?}");
}

/// rust-only: Not now settles the card without granting anything, and it stays settled.
#[test]
fn not_now_settles_the_connect_card_and_grants_nothing() {
    let mut app = launch();
    connect_notion(&app);
    bot_with_card(&app, "bot-quiet", "Quiet Keeper");
    open_bot(&mut app, "Quiet Keeper");

    app.wait_until("the card asks to add Notion", |a| a.role("group", "Connect Notion").is_some());
    app.click_button("Not now for Notion");
    app.wait_until("the card is settled", |a| {
        a.button("Connect Notion").is_none() && a.button("Not now for Notion").is_none()
    });
    assert!(connections(&app, "bot-quiet").is_empty(), "Not now grants nothing");
}

/// rust-only: main v0.74's "a pending connect card ignores unchanged streaming frames and updates via refreshConnectCards mid-reply"
///
/// Notion is set up in Settings while the chat is open: the connection's live status turns the card
/// Connected, with no new message in the chat.
#[test]
fn an_open_connect_card_reads_connected_once_the_app_is_set_up() {
    let mut app = launch();
    bot_with_access_and_card(&app, "bot-late", "Late Keeper", None);
    open_bot(&mut app, "Late Keeper");
    app.wait_until("the card asks to connect Notion", |a| a.role("group", "Connect Notion").is_some());

    connect_notion(&app);
    let mcp = &app.state().services.mcp;
    let server = mcp.configured_servers().into_iter().next().expect("Notion is saved");
    mcp.status_registry().connected(&server.id);
    app.wait_until("the card reads Connected", |a| a.role("group", "Notion").is_some() && a.has_text("Connected"));
    assert!(app.button("Connect Notion").is_none());
}

/// rust-only: main calls refreshConnectCards after every connector save (mcp-server-save.ts:208) and after a removal or a sign-out
///
/// The app has no live connection when each change is made, so no status event follows it: the change
/// itself has to reach the card.
#[test]
fn an_open_connect_card_follows_an_app_that_is_turned_off_signed_out_or_removed_in_settings() {
    let mut app = launch();
    connect_notion(&app);
    bot_with_access_and_card(&app, "bot-open", "Open Keeper", None);
    open_bot(&mut app, "Open Keeper");
    let connected = |a: &AppHarness| a.role("group", "Notion").is_some() && a.has_text("Connected");
    app.wait_until("the card reads Connected", connected);
    let server = app.state().services.mcp.configured_servers().into_iter().next().expect("Notion is saved");

    // Drops what the last connection left behind, and lets the refresh that this causes pass.
    let no_connection = |app: &mut AppHarness| {
        app.state().services.mcp.status_registry().forget(&server.id);
        app.try_wait_until(300, &|_| false);
    };
    let set_enabled = |app: &mut AppHarness, enabled: bool| {
        let mut next = server.clone();
        next.enabled = enabled;
        app.h.update(|s, _| {
            assert!(matches!(s.mcp_save(&next, McpSaveOptions::default()), McpHostCall::Ready(Ok(_))));
        });
    };
    let asks = |a: &AppHarness| a.role("group", "Connect Notion").is_some();
    no_connection(&mut app);
    set_enabled(&mut app, false);
    app.wait_until("the card asks again once Notion is off", asks);
    set_enabled(&mut app, true);
    app.wait_until("the card reads Connected again", connected);
    no_connection(&mut app);
    app.h.update(|s, _| s.mcp_sign_out(&server.id).expect("sign out"));
    app.wait_until("the card asks again after the sign-out", asks);

    connect_notion(&app);
    app.h.update(|s, _| s.services.bots.runtime.refresh_connect_cards());
    app.wait_until("Notion is back", connected);
    no_connection(&mut app);
    app.h.update(|s, _| s.mcp_remove(&server.id).expect("remove"));
    app.wait_until("the card asks again after the removal", asks);
}
