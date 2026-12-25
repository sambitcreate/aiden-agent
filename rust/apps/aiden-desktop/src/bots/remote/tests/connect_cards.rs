//! What a phone with a Bot's chat open sees of its connect cards.

use aiden_bot_runtime::live_projection::BOT_CONNECT_CARD_ENTRY_KIND;
use aiden_mcp::presets::{McpPresetHost, server_from_preset};
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
use aiden_remote_host::streams::Pull;

use super::*;

#[test]
fn a_phone_with_the_chat_open_sees_an_app_that_was_saved_or_removed_here_without_a_connection() {
    let (_tmp, app, runtime) = bot_app();
    let catalog = aiden_mcp::catalog::connector_catalog();
    let preset = catalog.iter().find(|entry| entry.id == "notion").expect("Notion");
    let server = server_from_preset(preset, None, &McpPresetHost::current()).expect("the Notion connector");
    let session = McpOAuthSession {
        tokens: Some(OAuthTokens::bearer("test-token")),
        ..McpOAuthSession::bound(mcp_oauth_binding_for_server(&server).expect("binding"))
    };
    let sign_ins = app.services.mcp.oauth().expect("browser sign-in");
    sign_ins.store().set(&server.id, &session, &|| true).expect("save the sign-in");
    let save = |servers: Vec<Value>| {
        let put = |document: &mut Value| {
            document.as_object_mut().expect("config").insert("mcpServers", Value::Array(servers.clone()));
            Ok(())
        };
        app.services.stores.portable.update(put, &|| true, None).expect("save the connectors");
    };

    test_runtime().block_on(async {
        let chat = runtime.sessions.conversation("bot-a").await.expect("the chat");
        let card = serde_json::json!({ "pluginId": "notion", "reason": "For notes.", "status": "pending" });
        chat.append_entry(BOT_CONNECT_CARD_ENTRY_KIND, Some(card), Vec::new()).expect("the card");
        let phone = build_remote_bots_extensions(&runtime, None).sessions.expect("Bot chats are served");
        let audience = aiden_remote_server::bots::BotSessionAudience { cards: true, ..Default::default() };
        let admit = || Ok(());
        let mut stream =
            phone.open_events(TEST_DEVICE_ID, "bot-a", audience, None, &admit).await.expect("the phone's stream");
        let changes = [("pending", None), ("connected", Some(vec![server.to_value()])), ("pending", Some(vec![]))];
        for (status, servers) in changes {
            if let Some(servers) = servers {
                save(servers);
                runtime.refresh_connect_cards();
            }
            let shown = format!("\"status\":\"{status}\"");
            let told = async {
                loop {
                    match stream.pull() {
                        Pull::Frames(frames) if frames.iter().any(|frame| frame.contains(&shown)) => break,
                        Pull::Frames(_) => {}
                        Pull::Wait => assert!(stream.changed().await, "the stream closed"),
                        ended => panic!("the stream ended: {ended:?}"),
                    }
                }
            };
            let told = tokio::time::timeout(std::time::Duration::from_secs(20), told).await;
            assert!(told.is_ok(), "the phone never heard {status}");
        }
    });
}
