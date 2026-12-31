//! End-to-end desktop test of the durable MCP credential-cleanup journal
//! (`main/services/mcp-credential-cleanup.ts`): a removal that crashed after the portable config was
//! published leaves `pending-mcp-credential-cleanup.json`; the next launch replays it and the
//! connector's OAuth sign-in, provider grant, preset key and sealed field values leave secure
//! storage. The fake keyring and the harness profile stand in for the real Keychain.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use std::collections::BTreeMap;
use std::path::Path;

use aiden_e2e::{AppHarness, Options};
use aiden_json::Value;
use aiden_mcp::presets::preset_secret_id;
use aiden_mcp::secrets::{
    mcp_field_secret_id, plan_mcp_field_secrets, serialize_mcp_field_secret_record, stage_mcp_field_secrets,
};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::cleanup::pending_mcp_credential_cleanup_for_remove;
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
use aiden_mcp_oauth::journal::{McpCredentialCleanupJournal, PENDING_MCP_CREDENTIAL_CLEANUP_FILE};
use aiden_mcp_oauth::provider_auth::mcp_provider_grant_key;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};

const SERVER_ID: &str = "custom-fake";
const PRESET_BINDING: &str = "preset-binding";

fn server() -> McpServer {
    McpServer {
        id: SERVER_ID.to_owned(),
        name: "Fake".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.example.test/mcp".to_owned()),
        oauth: true,
        enabled: true,
        headers: BTreeMap::from([("X-Team".to_owned(), "blue".to_owned())]),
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

/// The old identity's credentials: an OAuth sign-in, a provider grant, a preset key and a sealed
/// header value, each stored the way the app stores it.
fn seed_credentials(app: &AppHarness, server: &McpServer) {
    let oauth = app.state().services.mcp.oauth().expect("App::new installs browser sign-in");
    let mut session = McpOAuthSession::bound(mcp_oauth_binding_for_server(server).unwrap());
    session.tokens = Some(OAuthTokens {
        access_token: "access-1".to_owned(),
        token_type: "Bearer".to_owned(),
        ..OAuthTokens::default()
    });
    session.grant_id = Some("grant-1".to_owned());
    oauth.store().set(&server.id, &session, &|| true).expect("store the sign-in");

    let key_store = &app.state().services.provider_services.key_store;
    key_store.set_provider_key(&preset_secret_id(&server.id), "old-preset", PRESET_BINDING).expect("preset key");
    key_store.set_internal_key(&mcp_provider_grant_key(&server.id), "old-grant", 1024).expect("grant");
    // A sealed field record (`mcp-fields:<id>`) for the header value, exactly as a save writes it.
    let next = std::cell::Cell::new(0u64);
    let mut ids = || {
        next.set(next.get() + 1);
        format!("{:032x}", next.get())
    };
    let plan = plan_mcp_field_secrets(server, &mut ids).expect("field plan");
    let record = stage_mcp_field_secrets(None, &plan, &mut ids).expect("stage").record.expect("record");
    key_store
        .set_internal_key(
            &mcp_field_secret_id(&server.id),
            &serialize_mcp_field_secret_record(&record),
            aiden_chat_orchestration::mcp::controls::MAX_FIELD_SECRET_RECORD_CHARS,
        )
        .expect("fields");
}

fn credentials_present(app: &AppHarness, server: &McpServer) -> bool {
    let oauth = app.state().services.mcp.oauth().expect("installed");
    let key_store = &app.state().services.provider_services.key_store;
    oauth.sign_in_state(server).has_session
        || key_store.get_provider_key(&preset_secret_id(&server.id), PRESET_BINDING).is_some()
        || key_store.get_key_strict(&mcp_provider_grant_key(&server.id)).unwrap().is_some()
        || key_store.get_key_strict(&mcp_field_secret_id(&server.id)).unwrap().is_some()
}

/// The portable config without the server (what publishing a removal leaves behind).
fn remove_server_from_file(config_dir: &Path, server_id: &str) {
    let path = config_dir.join("config.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".to_owned());
    let mut doc = aiden_json::parse(&text).unwrap_or(Value::Null);
    if let Some(list) = doc.as_object_mut().and_then(|obj| obj.get_mut("mcpServers")).and_then(Value::as_array_mut) {
        list.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(server_id));
    }
    std::fs::write(&path, aiden_json::to_string_pretty(&doc)).expect("write config.json");
}

fn journal_path(user_data: &Path) -> std::path::PathBuf {
    user_data.join(PENDING_MCP_CREDENTIAL_CLEANUP_FILE)
}

#[test]
fn a_removal_interrupted_before_its_cleanup_is_finished_at_the_next_launch() {
    let server = server();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    save_servers(&app, std::slice::from_ref(&server));
    seed_credentials(&app, &server);
    assert!(credentials_present(&app, &server));

    let user_data = app.paths().user_data.clone();
    let config_dir = app.paths().config_dir.clone();
    let journal = journal_path(&user_data);
    let journal_for_crash = journal.clone();
    let pending_server = server.clone();
    let mut app = app.relaunch_after_crash(move |_profile| {
        // The crash landed between the config publication and the credential deletion: the server
        // is gone from config.json and only the journal remembers what must leave secure storage.
        remove_server_from_file(&config_dir, SERVER_ID);
        McpCredentialCleanupJournal::new(&user_data)
            .write(&pending_mcp_credential_cleanup_for_remove(Some(&pending_server), SERVER_ID).unwrap())
            .expect("write the pending journal");
        assert!(journal_for_crash.is_file(), "the journal exists before the launch");
    });

    assert!(app.state().services.mcp.configured_servers().is_empty());
    let oauth = app.state().services.mcp.oauth().expect("installed");
    let key_store = &app.state().services.provider_services.key_store;
    assert!(!oauth.sign_in_state(&server).has_session, "the sign-in is gone");
    assert!(
        key_store.get_provider_key(&preset_secret_id(&server.id), PRESET_BINDING).is_none(),
        "the preset key is gone"
    );
    assert!(
        key_store.get_key_strict(&mcp_provider_grant_key(&server.id)).unwrap().is_none(),
        "the provider grant is gone"
    );
    assert!(
        key_store.get_key_strict(&mcp_field_secret_id(&server.id)).unwrap().is_none(),
        "the sealed field record is gone"
    );
    assert!(!journal.is_file(), "the journal is cleared once the cleanup committed");
    let state = app.state().services.mcp.oauth().expect("installed").sign_in_state(&server);
    assert!(!state.authorized && !state.has_session, "{state:?}");
    app.pump();
}

#[test]
fn removing_a_connector_through_settings_leaves_no_journal_behind() {
    let server = server();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    save_servers(&app, std::slice::from_ref(&server));
    seed_credentials(&app, &server);

    // Facts and stored credentials are here before the removal.
    assert!(app.state().services.mcp.oauth().expect("installed").sign_in_state(&server).has_session);
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Mcp);
    app.wait_until("Connectors tab", |a| a.has_state("tab", "Connectors", "selected"));
    crate::open_connector_advanced(&mut app, SERVER_ID);
    app.click_button("Remove Fake");
    app.wait_until("remove dialog", |a| a.button("Remove").is_some());
    app.click_button("Remove");
    app.wait_until("connector removed", |a| a.button("Remove Fake").is_none());

    assert!(app.state().services.mcp.configured_servers().is_empty());
    assert!(!credentials_present(&app, &server), "Remove cleared the sign-in, grant, preset key and sealed values");
    assert!(
        !journal_path(&app.paths().user_data).is_file(),
        "a committed removal does not leave a journal that could clear a future server's credentials"
    );
}

/// `cleanupRetiredMcpServerCredentials`: a saved SSE server is dropped when the config is read, and
/// its sign-in and sealed values go with it. A server that is still configured keeps its own.
#[test]
fn the_sign_in_of_a_retired_sse_connector_leaves_secure_storage_at_the_next_launch() {
    let server = server();
    let mut kept = self::server();
    kept.id = "custom-kept".to_owned();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    save_servers(&app, &[server.clone(), kept.clone()]);
    seed_credentials(&app, &server);
    seed_credentials(&app, &kept);

    let config = app.paths().config_dir.join("config.json");
    let mut app = app.relaunch_with(move |_| {
        let mut doc = aiden_json::parse(&std::fs::read_to_string(&config).unwrap()).unwrap();
        let servers = doc.as_object_mut().and_then(|obj| obj.get_mut("mcpServers")).and_then(Value::as_array_mut);
        let saved =
            servers.unwrap().iter_mut().find(|entry| entry.get("id").and_then(Value::as_str) == Some(SERVER_ID));
        saved.and_then(Value::as_object_mut).unwrap().insert("transport", Value::from("sse"));
        std::fs::write(&config, aiden_json::to_string_pretty(&doc)).unwrap();
    });
    let held = |app: &AppHarness| {
        let key_store = &app.state().services.provider_services.key_store;
        app.state().services.mcp.oauth().expect("installed").sign_in_state(&server).has_session
            || key_store.get_key_strict(&mcp_provider_grant_key(SERVER_ID)).unwrap().is_some()
            || key_store.get_key_strict(&mcp_field_secret_id(SERVER_ID)).unwrap().is_some()
    };
    app.wait_until("the retired connector's credentials to go", |a| !held(a));
    assert!(credentials_present(&app, &kept));
    let ids: Vec<String> = app.state().services.mcp.configured_servers().into_iter().map(|server| server.id).collect();
    assert_eq!(ids, ["custom-kept"]);
}
