//! `main/services/mcp-provider-auth.ts` wired into the manager: a connector with `authProvider`
//! receives a built-in provider's saved API key only after the key was opted in and this exact
//! connection was approved, re-checks both on every connection, and stops the moment either is
//! revoked or the key is replaced. The credential is never sent without a grant.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

#[path = "../../aiden-mcp/tests/parity/fake_provider_mcp.rs"]
mod fake_provider_mcp;

use std::sync::{Arc, Mutex, PoisonError};

use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::mcp::controls::{McpSecretStore, MemoryMcpSecretStore};
use aiden_chat_orchestration::mcp::provider_auth::McpProviderAuthService;
use aiden_core::EnvSnapshot;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::provider_auth::{
    McpProviderCredentialSource, McpProviderStoredCredential, mcp_provider_grant_key,
};
use fake_provider_mcp::{FakeProviderMcpServer, LoopbackFetch};

/// A provider credential the test can rotate, plus the opt-in record kept in the secret store.
struct Source {
    key: Mutex<Option<String>>,
    store: Arc<MemoryMcpSecretStore>,
}

impl McpProviderCredentialSource for Source {
    fn is_builtin(&self, provider_id: &str) -> bool {
        provider_id == "openai"
    }

    fn stored_credential(&self, provider_id: &str) -> Result<Option<McpProviderStoredCredential>, String> {
        if provider_id != "openai" {
            return Ok(None);
        }
        Ok(self
            .key
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .map(|key| McpProviderStoredCredential::ApiKey(Some(key))))
    }

    fn shared_fingerprint(&self, provider_id: &str) -> Result<Option<String>, String> {
        let record = self.store.get_strict(aiden_mcp_oauth::provider_auth::MCP_PROVIDER_KEY_SHARING_KEY)?;
        Ok(aiden_mcp_oauth::provider_auth::parse_mcp_provider_key_sharing(record.as_deref()).get(provider_id).cloned())
    }
}

struct Fixture {
    manager: Arc<McpManager>,
    service: Arc<McpProviderAuthService>,
    source: Arc<Source>,
    store: Arc<MemoryMcpSecretStore>,
    config: Arc<Mutex<Vec<McpServer>>>,
    fake: Arc<FakeProviderMcpServer>,
    _dir: tempfile::TempDir,
}

fn connector(fake: &FakeProviderMcpServer) -> McpServer {
    McpServer {
        id: "provider".to_owned(),
        name: "Provider".to_owned(),
        transport: McpTransport::Http,
        url: Some(fake.https_service_url()),
        auth_provider: Some("openai".to_owned()),
        enabled: true,
        ..McpServer::default()
    }
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProviderMcpServer::start();
    let config = Arc::new(Mutex::new(vec![connector(&fake)]));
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
    manager.install_http_fetch(Arc::new(LoopbackFetch));
    let store = Arc::new(MemoryMcpSecretStore::new());
    let source = Arc::new(Source { key: Mutex::new(Some("sk-test".to_owned())), store: Arc::clone(&store) });
    let secrets: Arc<dyn McpSecretStore> = store.clone();
    let service = Arc::new(McpProviderAuthService::new(secrets, source.clone()));
    manager.install_provider_auth(Arc::clone(&service));
    Fixture { manager, service, source, store, config, fake, _dir: dir }
}

fn configured(fixture: &Fixture) -> McpServer {
    fixture.config.lock().unwrap_or_else(PoisonError::into_inner)[0].clone()
}

fn opt_in(fixture: &Fixture) {
    fixture.service.set_sharing("openai", true).expect("opt in");
}

fn status(fixture: &Fixture) -> aiden_mcp::status::McpStatusView {
    fixture.manager.status("provider")
}

#[test]
fn a_provider_connector_without_a_grant_never_reaches_the_server() {
    let fixture = fixture();
    opt_in(&fixture);

    let view = status(&fixture);
    assert!(!view.connected, "{view:?}");
    assert!(view.error.as_deref().unwrap_or_default().contains("Approve this provider credential"), "{view:?}");
    assert!(fixture.fake.authorizations().is_empty(), "nothing was sent without a grant");
}

#[test]
fn an_approved_connector_sends_the_shared_key_as_its_bearer_token() {
    let fixture = fixture();
    opt_in(&fixture);
    fixture.service.set_grant(&configured(&fixture), true).expect("grant");
    assert!(fixture.service.has_grant(&configured(&fixture)).unwrap());

    let view = status(&fixture);
    assert!(view.connected, "{:?}", view.error);
    assert_eq!(view.tools, vec!["echo".to_owned()]);
    assert!(
        fixture.fake.authorizations().iter().any(|header| header.as_deref() == Some("Bearer sk-test")),
        "the shared key is the bearer credential: {:?}",
        fixture.fake.authorizations()
    );
    // The grant and the opt-in record live encrypted in the secret store, never in the server.
    let config = aiden_json::to_string(&configured(&fixture).to_value());
    assert!(!config.contains("sk-test"));
    assert!(fixture.store.get_strict(&mcp_provider_grant_key("provider")).unwrap().is_some());
}

#[test]
fn a_revoked_grant_stops_the_connector_before_any_request() {
    let fixture = fixture();
    opt_in(&fixture);
    let server = configured(&fixture);
    fixture.service.set_grant(&server, true).expect("grant");
    assert!(status(&fixture).connected);
    let sent = fixture.fake.authorizations().len();

    fixture.service.set_grant(&server, false).expect("revoke");
    fixture.manager.disconnect("provider");
    let view = status(&fixture);
    assert!(!view.connected);
    assert!(view.error.as_deref().unwrap_or_default().contains("Approve this provider credential"));
    assert_eq!(fixture.fake.authorizations().len(), sent, "a revoked grant dispatches nothing");
}

#[test]
fn a_replaced_provider_key_is_never_shared() {
    let fixture = fixture();
    opt_in(&fixture);
    let server = configured(&fixture);
    fixture.service.set_grant(&server, true).expect("grant");
    assert!(status(&fixture).connected);

    // Settings → Providers saved a new key: the recorded fingerprint no longer matches.
    *fixture.source.key.lock().unwrap_or_else(PoisonError::into_inner) = Some("sk-replaced".to_owned());
    fixture.manager.disconnect("provider");
    let sent = fixture.fake.authorizations().len();
    let view = status(&fixture);
    assert!(!view.connected);
    assert!(
        !fixture.fake.authorizations()[sent..].iter().any(|header| header.as_deref() == Some("Bearer sk-replaced"))
    );
    assert!(fixture.service.shared_ids().unwrap().is_empty(), "the opt-in no longer covers the new key");
}

#[test]
fn turning_the_opt_in_off_stops_the_connector() {
    let fixture = fixture();
    opt_in(&fixture);
    let server = configured(&fixture);
    fixture.service.set_grant(&server, true).expect("grant");
    assert!(status(&fixture).connected);
    let sent = fixture.fake.authorizations().len();

    fixture.service.set_sharing("openai", false).expect("opt out");
    fixture.manager.disconnect("provider");
    let view = status(&fixture);
    assert!(!view.connected);
    assert_eq!(fixture.fake.authorizations().len(), sent, "no request reaches the server once sharing is off");
}

#[test]
fn only_the_exact_approved_connection_receives_the_key() {
    let fixture = fixture();
    opt_in(&fixture);
    let approved = configured(&fixture);
    fixture.service.set_grant(&approved, true).expect("grant");

    // The saved address changed after approval: the grant is bound to the connection, not the id.
    {
        let mut config = fixture.config.lock().unwrap_or_else(PoisonError::into_inner);
        config[0].url = Some(format!("{}/other", fixture.fake.https_service_url().trim_end_matches("/mcp")));
    }
    fixture.manager.disconnect("provider");
    let view = status(&fixture);
    assert!(!view.connected);
    assert!(
        view.error.as_deref().unwrap_or_default().contains("Approve this provider credential"),
        "a changed connection needs a new approval: {view:?}"
    );
    assert!(fixture.fake.authorizations().is_empty());
}

#[test]
fn a_provider_without_a_saved_api_key_cannot_be_opted_in() {
    let fixture = fixture();
    *fixture.source.key.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let refused = fixture.service.set_sharing("openai", true);
    assert_eq!(refused.unwrap_err(), "This provider has no saved API key to share.");
    assert!(fixture.service.shared_ids().unwrap().is_empty());
}

/// `admitMcpProviderAuthServers` / `canUseProviderAuthenticatedMcp`: a turn that is not a
/// desktop-attended workspace chat (a phone, a routine, `aiden serve`) never discovers a
/// provider-key connector, even with the opt-in and the grant in place, and never contacts it.
#[test]
fn only_an_admitted_turn_discovers_a_provider_key_connector() {
    let fixture = fixture();
    opt_in(&fixture);
    fixture.service.set_grant(&configured(&fixture), true).expect("grant");

    let unattended = fixture.manager.turn_tools(None, None, false);
    assert!(unattended.tools.is_empty(), "a turn without admission gets no provider-key tools");
    assert!(fixture.fake.authorizations().is_empty(), "the connector was never contacted");

    let attended = fixture.manager.turn_tools_admitting(None, None, false, true, None);
    assert_eq!(attended.tools.len(), 1, "the attended workspace turn discovers it");
    assert!(
        fixture.fake.authorizations().iter().any(|header| header.as_deref() == Some("Bearer sk-test")),
        "{:?}",
        fixture.fake.authorizations()
    );
}

/// The grant and the key are re-checked on every request of a live connection: a key replaced
/// while the connection stays open is never sent, and the old key is not sent again either.
#[test]
fn a_live_connection_rechecks_the_key_on_every_request() {
    let fixture = fixture();
    opt_in(&fixture);
    fixture.service.set_grant(&configured(&fixture), true).expect("grant");
    assert!(status(&fixture).connected);
    let first = fixture.fake.authorizations().len();
    // The cached connection is reused and each status inspection sends requests over it.
    assert!(status(&fixture).connected);
    let sent = fixture.fake.authorizations().len();
    assert!(sent > first, "a reused connection still sends requests");

    // No disconnect: the cached connection is reused for the next request.
    *fixture.source.key.lock().unwrap_or_else(PoisonError::into_inner) = Some("sk-replaced".to_owned());
    let view = status(&fixture);
    assert!(!view.connected, "{view:?}");
    assert_eq!(fixture.fake.authorizations().len(), sent, "no request carries a credential once the key changed");
}
