//! `McpManager`'s browser sign-in wiring (`mcp-oauth.ts`, `mcp-credential-cleanup.ts`): saving a
//! connector whose credential identity changed leaves its old sign-in behind
//! (`pendingMcpCredentialCleanupForSave` → `mcpCredentialCleanupAfterConfig`), an unrelated edit
//! keeps it, Remove clears it, and a background connection of a server with no sign-in never opens
//! a browser.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::mcp::controls::{
    McpLaunchConfirm, McpPublish, McpSaveRequest, McpSettingsControls, MemoryMcpSecretStore,
};
use aiden_core::EnvSnapshot;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::app::McpOAuthServices;
use aiden_mcp_oauth::identity::mcp_oauth_binding_for_server;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
use aiden_mcp_oauth::store::{McpOAuthSessionStore, McpOAuthStoreError};

#[derive(Default)]
struct MemorySessions(Mutex<BTreeMap<String, McpOAuthSession>>);

impl McpOAuthSessionStore for MemorySessions {
    fn get(&self, server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner).get(server_id).cloned().unwrap_or_default())
    }

    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        _is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(server_id.to_owned(), session.clone());
        Ok(())
    }

    fn clear(&self, server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(server_id);
        Ok(())
    }
}

struct Never;

impl McpLaunchConfirm for Never {
    fn confirm(&self, _effective: &McpServer) -> bool {
        false
    }
}

struct Fixture {
    manager: Arc<McpManager>,
    controls: McpSettingsControls,
    sessions: Arc<MemorySessions>,
    opened: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

fn remote(url: &str) -> McpServer {
    McpServer {
        id: "remote".to_owned(),
        name: "Remote".to_owned(),
        transport: McpTransport::Http,
        url: Some(url.to_owned()),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    }
}

fn fixture(server: &McpServer) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(Mutex::new(vec![server.clone()]));
    let loader = {
        let config = Arc::clone(&config);
        Arc::new(move || config.lock().unwrap_or_else(PoisonError::into_inner).clone())
    };
    let manager = Arc::new(McpManager::new(
        loader,
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(aiden_core::SystemClock::default()),
    ));
    let sessions = Arc::new(MemorySessions::default());
    let opened = Arc::new(Mutex::new(Vec::new()));
    let open = {
        let opened = Arc::clone(&opened);
        Arc::new(move |url: &str| {
            opened.lock().unwrap_or_else(PoisonError::into_inner).push(url.to_owned());
            Ok(())
        })
    };
    manager.install_oauth_services(McpOAuthServices::new(manager.oauth_options(
        sessions.clone(),
        open,
        "0.0.0-test".to_owned(),
    )));
    let secrets = Arc::new(MemoryMcpSecretStore::new());
    let publish: McpPublish = {
        let config = Arc::clone(&config);
        Arc::new(move |saved: &McpServer| {
            let mut servers = config.lock().unwrap_or_else(PoisonError::into_inner);
            servers.retain(|existing| existing.id != saved.id);
            servers.push(saved.clone());
            Ok(())
        })
    };
    let controls = McpSettingsControls::new(Arc::clone(&manager), secrets, publish, Arc::new(Never));
    Fixture { manager, controls, sessions, opened, _dir: dir }
}

fn sign_in(fixture: &Fixture, server: &McpServer) {
    let mut session = McpOAuthSession::bound(mcp_oauth_binding_for_server(server).unwrap());
    session.tokens = Some(OAuthTokens {
        access_token: "access-1".to_owned(),
        token_type: "Bearer".to_owned(),
        ..OAuthTokens::default()
    });
    session.grant_id = Some("grant-1".to_owned());
    fixture.sessions.set(&server.id, &session, &|| true).unwrap();
}

fn signed_in(fixture: &Fixture, server: &McpServer) -> bool {
    fixture.manager.oauth().unwrap().sign_in_state(server).has_session
}

#[test]
fn moving_a_signed_in_connector_to_another_address_clears_its_old_sign_in() {
    let server = remote("https://mcp.example.test/mcp");
    let fixture = fixture(&server);
    sign_in(&fixture, &server);
    assert!(signed_in(&fixture, &server));

    let moved = remote("https://other.example.test/mcp");
    fixture.controls.save(&moved, McpSaveRequest { approve_launch: false, from_editor: true }).expect("saved");
    assert!(!signed_in(&fixture, &moved), "the old address's sign-in never follows the connector");
    assert!(fixture.sessions.0.lock().unwrap().get("remote").is_none());
}

#[test]
fn renaming_a_signed_in_connector_keeps_its_sign_in() {
    let server = remote("https://mcp.example.test/mcp");
    let fixture = fixture(&server);
    sign_in(&fixture, &server);
    let renamed = McpServer { name: "Renamed".to_owned(), ..server.clone() };
    fixture.controls.save(&renamed, McpSaveRequest { approve_launch: false, from_editor: true }).expect("saved");
    let state = fixture.manager.oauth().unwrap().sign_in_state(&renamed);
    assert!(state.authorized, "a name is not part of the credential identity: {state:?}");
}

#[test]
fn removing_a_connector_clears_its_sign_in() {
    let server = remote("https://mcp.example.test/mcp");
    let fixture = fixture(&server);
    sign_in(&fixture, &server);
    fixture.controls.forget_removed(&server.id).expect("cleanup");
    assert!(!signed_in(&fixture, &server));
}

#[test]
fn a_turn_never_contacts_or_opens_a_browser_for_a_server_without_a_sign_in() {
    // An unroutable documentation address: a connection attempt would fail loudly, not hang.
    let server = remote("https://mcp.example.test/mcp");
    let fixture = fixture(&server);
    let turn = fixture.manager.turn_tools(None, None, false);
    assert!(turn.tools.is_empty());
    assert!(fixture.opened.lock().unwrap().is_empty(), "a turn never opens the browser");
    let status = fixture.manager.status("remote");
    assert!(!status.connected);
    assert!(status.error.is_some_and(|error| error.contains("sign")), "the status says a sign-in is needed");
    assert!(fixture.opened.lock().unwrap().is_empty(), "checking the status never opens the browser");
}
