//! `main/services/mcp-credential-cleanup.ts`: the durable `pending-mcp-credential-cleanup.json`
//! journal. A save or removal writes its intent before the portable config is published and
//! reconciles afterwards; a journal left by a crash (or by an older app version) is replayed
//! against the config as it is now, so stored credentials never outlive the identity they were
//! bound to.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::mcp::controls::{
    MAX_FIELD_SECRET_RECORD_CHARS, McpPublish, McpSaveRequest, McpSecretStore, McpSettingsControls,
    MemoryMcpSecretStore, read_field_secret_record,
};
use aiden_core::EnvSnapshot;
use aiden_json::Value;
use aiden_mcp::presets::preset_secret_id;
use aiden_mcp::secrets::{
    McpFieldSecretPlan, mcp_field_secret_id, plan_mcp_field_secrets, serialize_mcp_field_secret_record,
    stage_mcp_field_secrets,
};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::cleanup::{
    PendingCleanupKind, pending_mcp_credential_cleanup_for_remove, pending_mcp_credential_cleanup_for_save,
};
use aiden_mcp_oauth::journal::{McpCredentialCleanupJournal, PENDING_MCP_CREDENTIAL_CLEANUP_FILE};
use aiden_mcp_oauth::provider_auth::mcp_provider_grant_key;

struct Fixture {
    manager: Arc<McpManager>,
    controls: McpSettingsControls,
    store: Arc<MemoryMcpSecretStore>,
    config: Arc<Mutex<Vec<McpServer>>>,
    journal: Arc<McpCredentialCleanupJournal>,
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

/// A configured server whose header value is sealed into the field-secret store.
fn sealed(url: &str) -> McpServer {
    McpServer { headers: BTreeMap::from([("X-Team".to_owned(), "blue".to_owned())]), ..remote(url) }
}

fn counter(start: u64) -> impl FnMut() -> String {
    let next = std::cell::Cell::new(start);
    move || {
        next.set(next.get() + 1);
        format!("{:032x}", next.get())
    }
}

fn plan_for(server: &McpServer) -> McpFieldSecretPlan {
    plan_mcp_field_secrets(server, counter(0)).unwrap()
}

/// Seed the old identity's credentials: a preset API key, a provider grant and a sealed header.
fn seed_old_credentials(fixture: &Fixture, server: &McpServer) {
    fixture.store.set_provider_key(&preset_secret_id(&server.id), "old-preset-key", "old-binding");
    fixture
        .store
        .set_internal(&mcp_provider_grant_key(&server.id), "old-grant", MAX_FIELD_SECRET_RECORD_CHARS)
        .unwrap();
    let record = stage_mcp_field_secrets(None, &plan_for(server), counter(0x900)).unwrap().record.unwrap();
    fixture
        .store
        .set_internal(
            &mcp_field_secret_id(&server.id),
            &serialize_mcp_field_secret_record(&record),
            MAX_FIELD_SECRET_RECORD_CHARS,
        )
        .unwrap();
}

fn old_credentials_present(fixture: &Fixture, server: &McpServer) -> bool {
    let preset = fixture.store.provider_key(&preset_secret_id(&server.id), "old-binding").is_some();
    let grant = fixture.store.get_strict(&mcp_provider_grant_key(&server.id)).unwrap().is_some();
    let fields = read_field_secret_record(fixture.store.as_ref(), &server.id).unwrap().is_some();
    preset || grant || fields
}

fn fixture(servers: Vec<McpServer>, journal_installed: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(Mutex::new(servers));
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
    let journal = Arc::new(McpCredentialCleanupJournal::new(dir.path()));
    if journal_installed {
        manager.install_cleanup_journal(Arc::clone(&journal));
    }
    let store = Arc::new(MemoryMcpSecretStore::new());
    let publish: McpPublish = {
        let config = Arc::clone(&config);
        Arc::new(move |saved: &McpServer| {
            let mut servers = config.lock().unwrap_or_else(PoisonError::into_inner);
            servers.retain(|existing| existing.id != saved.id);
            servers.push(saved.clone());
            Ok(())
        })
    };
    let secrets: Arc<dyn McpSecretStore> = store.clone();
    let controls = McpSettingsControls::new(
        Arc::clone(&manager),
        secrets,
        publish,
        Arc::new(aiden_chat_orchestration::mcp::controls::ApprovalCardShown),
    );
    Fixture { manager, controls, store, config, journal, _dir: dir }
}

/// The journal as the file holds it, or `None` when no cleanup is pending.
fn journal_pending(fixture: &Fixture) -> Option<aiden_mcp_oauth::cleanup::PendingMcpCredentialCleanup> {
    fixture.journal.read().unwrap()
}

#[test]
fn a_changed_credential_identity_writes_the_journal_before_publishing_and_clears_old_credentials_after() {
    let server = sealed("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], true);
    seed_old_credentials(&fixture, &server);
    let journal_path = fixture.journal.path().to_path_buf();
    assert!(journal_path.ends_with(PENDING_MCP_CREDENTIAL_CLEANUP_FILE));

    // Observe the journal from inside the publication: the intent must already be durable there.
    let publish: McpPublish = {
        let config = Arc::clone(&fixture.config);
        let journal = Arc::clone(&fixture.journal);
        Arc::new(move |saved: &McpServer| {
            let pending = journal.read().expect("the journal reads").expect("a cleanup is pending");
            assert_eq!(pending.server_id, "remote");
            assert_eq!(pending.kind, PendingCleanupKind::Replace);
            assert_eq!(
                pending.previous.as_ref().map(|snapshot| snapshot.url.clone()),
                Some(Some("https://old.example.test/mcp".to_owned()))
            );
            assert_eq!(
                pending.target.as_ref().map(|snapshot| snapshot.url.clone()),
                Some(Some("https://new.example.test/mcp".to_owned()))
            );
            let mut servers = config.lock().unwrap_or_else(PoisonError::into_inner);
            servers.retain(|existing| existing.id != saved.id);
            servers.push(saved.clone());
            Ok(())
        })
    };
    let secrets: Arc<dyn McpSecretStore> = fixture.store.clone();
    let controls = McpSettingsControls::new(
        Arc::clone(&fixture.manager),
        secrets,
        publish,
        Arc::new(aiden_chat_orchestration::mcp::controls::ApprovalCardShown),
    );
    let moved = McpServer { headers: BTreeMap::new(), ..remote("https://new.example.test/mcp") };
    controls.save(&moved, McpSaveRequest { approve_launch: false, from_editor: true }).expect("saved");

    assert!(journal_pending(&fixture).is_none(), "a committed save clears its journal");
    assert!(!journal_path.exists());
    assert!(!old_credentials_present(&fixture, &server), "the old identity's key, grant and sealed value are gone");
}

#[test]
fn an_interrupted_removal_is_replayed_at_the_next_launch() {
    // The crash happened after the portable config lost the server and before any credential was
    // deleted: only the journal remembers what must go.
    let server = sealed("https://old.example.test/mcp");
    let fixture = fixture(vec![], true);
    seed_old_credentials(&fixture, &server);
    fixture.journal.write(&pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap()).unwrap();

    fixture.manager.reconcile_pending_credential_cleanup(fixture.store.as_ref()).expect("reconciled");

    assert!(!old_credentials_present(&fixture, &server));
    assert!(journal_pending(&fixture).is_none(), "the replayed journal is cleared");
    assert!(fixture.journal.known_empty());
}

#[test]
fn an_interrupted_replace_that_reached_its_target_clears_the_previous_credentials() {
    let previous = sealed("https://old.example.test/mcp");
    let target = McpServer { headers: BTreeMap::new(), ..remote("https://new.example.test/mcp") };
    let fixture = fixture(vec![target.clone()], true);
    seed_old_credentials(&fixture, &previous);
    let pending = pending_mcp_credential_cleanup_for_save(Some(&previous), &target).unwrap();
    fixture.journal.write(&pending).unwrap();

    fixture.manager.reconcile_pending_credential_cleanup(fixture.store.as_ref()).expect("reconciled");

    assert!(!old_credentials_present(&fixture, &previous));
    assert!(journal_pending(&fixture).is_none());
    // The intended target's own (empty) credential state is untouched by the cleanup.
    assert_eq!(
        fixture.manager.configured_servers().into_iter().find(|server| server.id == "remote").map(|server| server.url),
        Some(Some("https://new.example.test/mcp".to_owned()))
    );
}

#[test]
fn an_identity_that_did_not_change_writes_no_journal_and_keeps_its_credentials() {
    let server = remote("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], true);
    fixture.store.set_provider_key(&preset_secret_id(&server.id), "kept", "binding");
    let journal_path = fixture.journal.path().to_path_buf();

    let renamed = McpServer { name: "Renamed".to_owned(), ..server.clone() };
    fixture.controls.save(&renamed, McpSaveRequest { approve_launch: false, from_editor: true }).expect("saved");

    assert!(!journal_path.exists(), "a rename is not a credential change");
    assert_eq!(
        fixture.store.provider_key(&preset_secret_id(&server.id), "binding").as_deref(),
        Some("kept"),
        "no cleanup ran"
    );
}

#[test]
fn removing_a_connector_journals_the_removal_and_clears_credentials_after_publication() {
    let server = sealed("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], true);
    seed_old_credentials(&fixture, &server);
    let config = Arc::clone(&fixture.config);
    let journal = Arc::clone(&fixture.journal);

    fixture
        .controls
        .remove("remote", &|| {
            let pending = journal.read().expect("journal reads").expect("the removal is pending");
            assert_eq!(pending.kind, PendingCleanupKind::Remove);
            assert!(pending.target.is_none());
            config.lock().unwrap_or_else(PoisonError::into_inner).clear();
            Ok(())
        })
        .expect("removed");

    assert!(!old_credentials_present(&fixture, &server));
    assert!(journal_pending(&fixture).is_none());
    assert!(fixture.config.lock().unwrap_or_else(PoisonError::into_inner).is_empty());
}

#[test]
fn without_a_journal_credentials_are_cleared_immediately_as_before() {
    let server = sealed("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], false);
    seed_old_credentials(&fixture, &server);

    let moved = McpServer { headers: BTreeMap::new(), ..remote("https://new.example.test/mcp") };
    fixture.controls.save(&moved, McpSaveRequest { approve_launch: false, from_editor: true }).expect("saved");

    assert!(!old_credentials_present(&fixture, &server));
    assert!(!fixture.journal.path().exists(), "no journal is written when none is installed");
}

/// The journal's JSON is TS's `JSON.stringify(record, null, 2)` plus a newline, so either app can
/// finish a cleanup the other left behind.
#[test]
fn the_journal_file_is_the_shared_ts_record() {
    let server = remote("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], true);
    let pending = pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap();
    fixture.journal.write(&pending).unwrap();

    let text = std::fs::read_to_string(fixture.journal.path()).expect("the journal file");
    assert_eq!(text, format!("{}\n", aiden_json::to_string_pretty(&pending.to_value())));
    let parsed: Value = aiden_json::parse(&text).unwrap();
    assert_eq!(parsed.get("version").and_then(Value::as_f64), Some(1.0));
    assert_eq!(parsed.get("serverId").and_then(Value::as_str), Some("remote"));
}

/// The exact bytes Electron writes (`JSON.stringify(pending, null, 2)` + `\n`), so a journal left
/// by either app is read by the other.
#[test]
fn the_journal_bytes_equal_what_electron_writes() {
    let server = remote("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], true);
    fixture.journal.write(&pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap()).unwrap();
    let electron = "{\n  \"version\": 1,\n  \"kind\": \"remove\",\n  \"serverId\": \"remote\",\n  \"previous\": {\n    \"id\": \"remote\",\n    \"transport\": \"http\",\n    \"url\": \"https://old.example.test/mcp\",\n    \"oauth\": true\n  },\n  \"target\": null\n}\n";
    assert_eq!(std::fs::read_to_string(fixture.journal.path()).unwrap(), electron);

    // And a file Electron left behind is replayed here.
    std::fs::write(fixture.journal.path(), electron).unwrap();
    let read = fixture.journal.read().unwrap().unwrap();
    assert_eq!(read.kind, PendingCleanupKind::Remove);
    assert_eq!(read.server_id, "remote");
}

/// `mutateMcpWithCredentialCleanup` reconciles first: a cleanup still pending from an earlier
/// failed or interrupted mutation is finished before a new save writes its own record, so it is
/// never overwritten and lost.
#[test]
fn a_pending_cleanup_finishes_before_a_new_save_replaces_the_journal() {
    let gone = McpServer { id: "gone".to_owned(), ..sealed("https://gone.example.test/mcp") };
    let server = remote("https://old.example.test/mcp");
    let fixture = fixture(vec![server.clone()], true);
    seed_old_credentials(&fixture, &gone);
    fixture.journal.write(&pending_mcp_credential_cleanup_for_remove(Some(&gone), &gone.id).unwrap()).unwrap();

    let moved = remote("https://new.example.test/mcp");
    fixture.controls.save(&moved, McpSaveRequest { approve_launch: false, from_editor: true }).expect("saved");

    assert!(!old_credentials_present(&fixture, &gone), "the earlier removal's credentials are gone too");
    assert!(journal_pending(&fixture).is_none());
}

/// `portableConfigSafeForCredentialReconciliation`: an unreadable config lists no servers, which
/// must not read as "removed". The journal and every credential stay until the config is safe.
#[test]
fn an_unsafe_config_leaves_the_journal_and_credentials_in_place() {
    let server = sealed("https://old.example.test/mcp");
    // The loader returns nothing, as it does for a corrupt config.json.
    let fixture = fixture(vec![], true);
    seed_old_credentials(&fixture, &server);
    let pending = pending_mcp_credential_cleanup_for_save(
        Some(&server),
        &McpServer { headers: BTreeMap::new(), ..remote("https://new.example.test/mcp") },
    )
    .unwrap();
    fixture.journal.write(&pending).unwrap();
    let safe = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let safe = Arc::clone(&safe);
        fixture.manager.install_config_safety(Arc::new(move || safe.load(std::sync::atomic::Ordering::SeqCst)));
    }

    let refused = fixture.manager.reconcile_pending_credential_cleanup(fixture.store.as_ref());
    assert_eq!(refused.unwrap_err(), "Portable config is not safe for MCP credential reconciliation.");
    assert!(old_credentials_present(&fixture, &server), "nothing is deleted against an unsafe config");
    assert!(journal_pending(&fixture).is_some(), "the cleanup stays pending for the next attempt");

    // Once the config reads safely (here: the server is really gone), the retry finishes it.
    safe.store(true, std::sync::atomic::Ordering::SeqCst);
    fixture.manager.reconcile_pending_credential_cleanup(fixture.store.as_ref()).expect("reconciled");
    assert!(!old_credentials_present(&fixture, &server));
    assert!(journal_pending(&fixture).is_none());
}

/// `withConfiguredMcp`: when a cleanup may still be pending (it failed at launch), the next
/// connector admission finishes it before anything is contacted.
#[test]
fn a_pending_cleanup_finishes_before_a_connector_is_admitted() {
    let server = sealed("https://old.example.test/mcp");
    let fixture = fixture(vec![], true);
    let secrets: Arc<dyn McpSecretStore> = fixture.store.clone();
    fixture.manager.set_secret_store(secrets);
    seed_old_credentials(&fixture, &server);
    fixture.journal.write(&pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap()).unwrap();

    let turn = fixture.manager.turn_tools(None, None, false);
    assert!(turn.tools.is_empty());
    assert!(!old_credentials_present(&fixture, &server), "admission finished the pending cleanup");
    assert!(journal_pending(&fixture).is_none());
}
