//! End-to-end desktop test of provider-key sharing (`main/services/mcp-provider-auth.ts`,
//! `main/handlers/mcp-provider-auth.ts`): a custom connector with `authProvider` gets a built-in
//! provider's saved API key only after Settings → Providers opts the exact key in and
//! Settings → Connectors approves this connection on this device. The connection then sends
//! `Bearer <key>`; a revoked grant, a turned-off opt-in or a replaced key stops it before any
//! request. The key never enters `config.json`. The fake keyring and a loopback MCP service stand
//! in for the Keychain and the network.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

#[path = "../../../../crates/aiden-mcp/tests/parity/fake_provider_mcp.rs"]
mod fake_provider_mcp;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;
use aiden_mcp::server::{McpServer, McpTransport};
use fake_provider_mcp::{FakeProviderMcpServer, LoopbackFetch};

const SERVER_ID: &str = "custom-provider";
const PROVIDER_KEY: &str = "sk-e2e-provider-key";

fn server(fake: &FakeProviderMcpServer) -> McpServer {
    McpServer {
        id: SERVER_ID.to_owned(),
        name: "Fake".to_owned(),
        transport: McpTransport::Http,
        url: Some(fake.https_service_url()),
        auth_provider: Some("openai".to_owned()),
        enabled: true,
        // "Always visible": the workspace chat runs in the codemode lane (TS
        // `workspaceCodemodeEnabled`), where an Auto server's tools stay deferred behind codemode /
        // tool_search; a direct server's tool is declared to the provider at turn start.
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    }
}

fn save_servers(app: &AppHarness, servers: &[McpServer]) {
    let values: Vec<Value> = servers.iter().map(McpServer::to_value).collect();
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", Value::Array(values.clone()));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");
}

fn open_settings_page(app: &mut AppHarness, name: &str) {
    if app.role("navigation", "Settings").is_none() {
        app.click_button("Settings");
        app.h.settle();
    }
    if app.button(name).is_some_and(|node| !app.hittable(&node)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button(name);
}

/// Scrolls `key` into view (as a person scrolls the dialog) and clicks the control named `name`.
fn click_in_view(app: &mut AppHarness, key: &str, name: &str) {
    let key = key.to_owned();
    app.h.update(move |_, tx| tx.scroll_into_view(&key));
    app.pump();
    app.h.settle();
    app.click_button(name);
}

fn status(app: &AppHarness) -> aiden_mcp::status::McpStatusView {
    app.state().services.mcp.status(SERVER_ID)
}

#[test]
fn a_provider_key_reaches_only_an_opted_in_and_approved_connector() {
    let fake = FakeProviderMcpServer::start();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    // The desktop's real transport, over the fake's plain-HTTP loopback endpoint.
    app.state().services.mcp.install_http_fetch(std::sync::Arc::new(LoopbackFetch));
    // A saved OpenAI API key (`Settings → Providers`), which today only the native setup stores.
    app.state().services.provider_services.store_pi_api_key("openai", PROVIDER_KEY, false).expect("store the key");
    app.h.update(|state, _| state.reload_providers());
    app.pump();
    save_servers(&app, &[server(&fake)]);

    // Without the opt-in and the grant nothing is sent and nothing is contacted.
    let view = status(&app);
    assert!(!view.connected);
    assert!(view.error.as_deref().unwrap_or_default().contains("Approve this provider credential"), "{view:?}");
    assert!(fake.authorizations().is_empty(), "a connector without a grant never reaches the server");

    // Settings → Providers: let custom connectors use the exact saved key.
    open_settings_page(&mut app, "Providers");
    app.wait_until("Providers heading", |a| a.role("heading", "Providers").is_some());
    app.click_key("provider-manage-openai");
    app.wait_until("built-in setup", |a| a.role("heading", "Set up OpenAI").is_some());
    app.click_key("builtin-provider-advanced");
    app.pump();
    app.wait_until("the connector key-sharing switch", |a| {
        a.role("switch", "Let custom connectors use the OpenAI key").is_some()
    });
    assert!(!app.has_state("switch", "Let custom connectors use the OpenAI key", "checked"), "off by default");
    app.click_role("switch", "Let custom connectors use the OpenAI key");
    assert!(app.has_state("switch", "Let custom connectors use the OpenAI key", "checked"), "the opt-in was recorded");
    app.click_key("builtin-provider-dialog-cancel");

    // Settings → Connectors: approve the key for this exact saved connection.
    open_settings_page(&mut app, "Connectors");
    app.wait_until("Connectors heading", |a| a.role("heading", "Connectors").is_some());
    app.click_button("Edit Fake");
    app.wait_until("Allow the key", |a| a.button("Allow the key").is_some());
    click_in_view(&mut app, "mcp-provider-auth-consent", "Allow the key");
    app.wait_until("approved on this device", |a| a.has_text("Approved on this device."));

    // The connector now authenticates with the shared key.
    let view = status(&app);
    assert!(view.connected, "{:?}", view.error);
    assert_eq!(view.tools, vec!["echo".to_owned()]);
    assert!(
        fake.authorizations().iter().any(|header| header.as_deref() == Some(format!("Bearer {PROVIDER_KEY}").as_str())),
        "the shared key is the bearer credential: {:?}",
        fake.authorizations()
    );
    let config = std::fs::read_to_string(app.paths().config_dir.join("config.json")).unwrap_or_default();
    assert!(!config.contains(PROVIDER_KEY), "the API key never enters config.json");
    let keys = std::fs::read_to_string(app.paths().user_data.join("provider-keys.json")).unwrap_or_default();
    assert!(!keys.contains(PROVIDER_KEY), "the key is encrypted at rest");

    // Stop sharing from the same consent control: the revoked grant stops the connector at once.
    click_in_view(&mut app, "mcp-provider-auth-consent", "Stop sharing the key");
    app.wait_until("sharing stopped", |a| {
        a.has_text("Not approved on this device. Saving the server does not grant access.")
    });
    app.state().services.mcp.disconnect(SERVER_ID);
    let sent = fake.authorizations().len();
    let view = status(&app);
    assert!(!view.connected);
    assert!(view.error.as_deref().unwrap_or_default().contains("Approve this provider credential"), "{view:?}");
    assert_eq!(fake.authorizations().len(), sent, "a revoked grant dispatches nothing");
    click_in_view(&mut app, "mcp-provider-auth-consent", "Allow the key");
    app.wait_until("approved again", |a| a.has_text("Approved on this device."));
    assert!(status(&app).connected, "the re-approved connection authenticates again");

    // A replacement key (saved in Settings → Providers) is not the key that was opted in.
    app.state().services.provider_services.store_pi_api_key("openai", "sk-replaced-key", false).expect("rotate");
    app.state().services.mcp.disconnect(SERVER_ID);
    let sent = fake.authorizations().len();
    let view = status(&app);
    assert!(!view.connected);
    assert!(
        !fake.authorizations()[sent..].iter().any(|header| header.as_deref() == Some("Bearer sk-replaced-key")),
        "a replaced key is never shared"
    );

    // And with the opt-in turned off, the still-approved connection stops before any request.
    let auth = app.state().services.mcp.provider_auth().expect("installed");
    auth.set_sharing("openai", false).expect("opt out");
    app.state().services.mcp.disconnect(SERVER_ID);
    let sent = fake.authorizations().len();
    assert!(!status(&app).connected);
    assert_eq!(fake.authorizations().len(), sent, "no request reaches the server once sharing is off");

    // A turn in this workspace chat, attended by the window, declares the connector's tool
    // (`canUseProviderAuthenticatedMcp`: renderer owner + workspace + access).
    app.click_button("Cancel");
    app.pump();
    app.click_button("Back to app");
    app.pump();
    app.state().services.provider_services.store_pi_api_key("openai", PROVIDER_KEY, false).expect("restore");
    auth.set_sharing("openai", true).expect("opt in again");
    app.state().services.mcp.disconnect(SERVER_ID);
    let before = fake.authorizations().len();
    app.fill(COMPOSER_INPUT_KEY, "Which tools do you have?");
    app.click_button("Send message");
    app.wait_until("the reply", |a| a.has_text_containing(E2E_ASSISTANT_RESPONSE));
    let declared: Vec<String> = app
        .provider
        .requests()
        .iter()
        .filter_map(|request| request.body.get("tools").and_then(Value::as_array).cloned())
        .flatten()
        .filter_map(|tool| {
            tool.get("name")
                .or_else(|| tool.get("function").and_then(|function| function.get("name")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert!(declared.iter().any(|name| name.ends_with("echo")), "the attended turn declares it: {declared:?}");
    assert!(
        fake.authorizations()[before..]
            .iter()
            .all(|header| header.as_deref() == Some(format!("Bearer {PROVIDER_KEY}").as_str())),
        "every request of the turn's discovery carried only the shared key"
    );
}
