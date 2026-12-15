//! port-of: main/services/bot-routine-events/imcp-mail-host.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::connector_operation::{
    BotConnectorMcpClientPort, ClientAction, ClientOutput, HostResult,
};
use aiden_bot_routine_events::connector_source_admission::{
    BotConnectorSourceAdmission, ConnectorSourceAdmissionPorts, create_connector_source_admission,
    imcp_source_connection,
};
use aiden_bot_routine_events::connector_watch_imcp::{ImcpWatchPort, ReadImcpWatchOptions, read_imcp_watch};
use aiden_bot_routine_events::imcp_mail_host::{ImcpMailHost, ImcpMailHostPorts, create_imcp_mail_host};
use aiden_bot_routine_events::mcp_inventory::McpToolInventoryLimits;
use aiden_bot_routine_events::runtime_scope::{bot_connector_inventory_cache_only, bot_connector_inventory_server};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_bots::capability::bindings::create_bot_capability_opaque_id_mint;
use aiden_bots::capability::catalog_core::build_bot_capability_catalog_snapshot_from_value;
use aiden_bots::capability::shared::{BOT_FULL_ACCESS_NOTICE_VERSION, BotNoticeStatus};
use aiden_bots::capability::store::{
    BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateBotPolicyInput, StoreCreateChatPolicyInput,
};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::runtime_authority::BotRuntimeConnectionAuthority;
use aiden_json::{Value, json};
use aiden_mcp::server::{McpServer, McpTransport};
use async_trait::async_trait;
use serde_json::json as sjson;
use tempfile::TempDir;

use crate::support::synthetic_mail_metadata;

const BOT_ID: &str = "bot:one";
const SERVER_ID: &str = "preset-imcp";
const NOW: i64 = 1_793_718_000_000;

struct FixtureState {
    metadata: Vec<BotMcpRemoteTool>,
    messages: Vec<String>,
    live: bool,
    lists: usize,
    reads: usize,
    /// The connector scope each call ran in: its server, and whether it may only use cached tools.
    call_scopes: Vec<(Option<String>, bool)>,
}

struct FixtureClients {
    state: Arc<Mutex<FixtureState>>,
    server_id: String,
}

fn current(state: &Arc<Mutex<FixtureState>>) -> Result<(), String> {
    if !state.lock().unwrap().live {
        return Err("approved iMCP session ended".to_owned());
    }
    Ok(())
}

#[async_trait]
impl BotConnectorMcpClientPort for FixtureClients {
    async fn list(&self, _limits: Option<McpToolInventoryLimits>) -> Result<Vec<BotMcpRemoteTool>, String> {
        current(&self.state)?;
        if bot_connector_inventory_server().as_deref() != Some(self.server_id.as_str())
            || bot_connector_inventory_cache_only()
        {
            return Err("Mail metadata escaped its selected source renewal".to_owned());
        }
        let mut state = self.state.lock().unwrap();
        state.lists += 1;
        Ok(state.metadata.clone())
    }

    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        current(&self.state)?;
        let mut state = self.state.lock().unwrap();
        state.call_scopes.push((bot_connector_inventory_server(), bot_connector_inventory_cache_only()));
        state.reads += 1;
        if name == "mail_mailboxes_list" {
            return Ok(json!({
                "@context": "https://schema.org",
                "@type": "ItemList",
                "itemListElement": [{
                    "@id": "mailbox-one",
                    "name": "Inbox",
                    "account": { "@id": "account-one", "email": "owner@example.test" }
                }]
            }));
        }
        if name != "mail_messages_search" || args.get("mailbox").and_then(Value::as_str) != Some("mailbox-one") {
            return Err("Mail read escaped the accepted mailbox".to_owned());
        }
        let items: Vec<Value> = state
            .messages
            .iter()
            .map(|id| {
                json!({
                    "@id": id,
                    "mailbox": "mailbox-one",
                    "subject": format!("Project {id}"),
                    "sender": { "email": "sender@example.test" },
                    "dateReceived": "2026-11-03T14:00:00Z",
                    "isRead": false
                })
            })
            .collect();
        Ok(json!({
            "@context": "https://schema.org",
            "@type": "ItemList",
            "itemListElement": items,
            "nextCursor": null,
            "localIndex": {
                "indexedMessageCount": state.messages.len(),
                "syncStatus": "unknown"
            }
        }))
    }
}

fn server(state: &Arc<Mutex<FixtureState>>, server_id: &str) -> Result<McpServer, String> {
    current(state)?;
    Ok(McpServer {
        id: server_id.to_owned(),
        preset_id: Some("imcp".to_owned()),
        transport: McpTransport::Stdio,
        enabled: true,
        ..Default::default()
    })
}

struct FixturePorts {
    state: Arc<Mutex<FixtureState>>,
    store: Arc<BotCapabilityStore>,
    fingerprint: String,
    server_id: String,
}

impl ImcpMailHostPorts for FixturePorts {
    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>> {
        let state = self.state.clone();
        Box::pin(async move { Ok(server(&state, &server_id)?) })
    }

    fn admit(&self, bot_id: String, server_id: String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> {
        let store = self.store.clone();
        let state = self.state.clone();
        Box::pin(async move {
            current(&state)?;
            let ports = ConnectorSourceAdmissionPorts {
                store,
                audience_id: "desktop".to_owned(),
                canonical_chat: Arc::new(|_| Box::pin(async { Ok(Some("chat:one".to_owned())) })),
                schedules_enabled: Arc::new(|| Box::pin(async { Ok(true) })),
                source_selection_ids: None,
            };
            Ok(create_connector_source_admission(&bot_id, &server_id, &ports).await?)
        })
    }

    fn assert_connection(
        &self,
        held: BotConnectorSourceAdmission,
        _server: McpServer,
        _raw: Arc<dyn BotConnectorMcpClientPort>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<()>> {
        let state = self.state.clone();
        let fingerprint = self.fingerprint.clone();
        Box::pin(async move {
            current(&state)?;
            held.revalidate_before_effect().await?;
            if let Some(selected) = &held.selected_connection
                && !selected.connection_fingerprint.is_empty()
                && selected.connection_fingerprint != fingerprint
            {
                return Err("Mail source connection changed".to_owned().into());
            }
            Ok(())
        })
    }

    fn connection(
        &self,
        held: BotConnectorSourceAdmission,
        _server: McpServer,
        _raw: Arc<dyn BotConnectorMcpClientPort>,
        metadata: Vec<BotMcpRemoteTool>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<BotRuntimeConnectionAuthority>> {
        let server_id = self.server_id.clone();
        let fingerprint = self.fingerprint.clone();
        Box::pin(async move {
            let connection = imcp_source_connection(&server_id, &fingerprint, &metadata)?;
            if let Some(selected) = &held.selected_connection
                && selected != &connection
            {
                return Err("Mail source grant changed".to_owned().into());
            }
            Ok(connection)
        })
    }

    fn with_client(
        &self,
        _server: McpServer,
        signal: AbortSignal,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>> {
        let state = self.state.clone();
        let server_id = self.server_id.clone();
        Box::pin(async move {
            current(&state)?;
            signal.check()?;
            let raw: Arc<dyn BotConnectorMcpClientPort> = Arc::new(FixtureClients { state: state.clone(), server_id });
            action(raw).await
        })
    }

    fn is_paused(&self, _bot_id: String) -> BoxFuture<'static, HostResult<bool>> {
        Box::pin(async { Ok(false) })
    }
}

struct Fixture {
    host: ImcpMailHost,
    state: Arc<Mutex<FixtureState>>,
    _root: TempDir,
}

impl Fixture {
    fn close(&self) {
        self.state.lock().unwrap().live = false;
    }
    fn mutate_schema(&self) {
        let mut state = self.state.lock().unwrap();
        for tool in &mut state.metadata {
            if tool.name == "mail_messages_search" {
                tool.annotations = Some(json!({ "readOnlyHint": false, "openWorldHint": false }));
            }
        }
    }
    fn counts(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (state.lists, state.reads)
    }
}

fn create_model_free_mail_fixture() -> Fixture {
    let root = TempDir::new().unwrap();
    let metadata = synthetic_mail_metadata();
    let fingerprint = "a".repeat(64);
    let grant = imcp_source_connection(SERVER_ID, &fingerprint, &metadata).unwrap();
    let tools: Vec<serde_json::Value> = grant
        .tools
        .iter()
        .map(|tool| {
            sjson!({
                "name": tool.name,
                "inputSchemaFingerprint": tool.input_schema_fingerprint,
                "outputSchemaFingerprint": tool.output_schema_fingerprint,
                "effect": tool.effect,
                "effectFingerprint": tool.effect_fingerprint
            })
        })
        .collect();
    let inventory = sjson!({
        "providers": [{
            "sourceId": "unavailable-default",
            "label": "Default",
            "available": false,
            "connectionFingerprint": "b".repeat(64),
            "models": [{
                "sourceId": "missing",
                "label": "Missing",
                "available": false,
                "modelFingerprint": "c".repeat(64)
            }]
        }],
        "fileScopes": [
            { "sourceId": "full", "label": "Full", "kind": "full_mac", "available": true, "scopeFingerprint": "d".repeat(64) },
            { "sourceId": "home", "label": "Home", "kind": "bot_home", "available": true, "scopeFingerprint": "e".repeat(64) }
        ],
        "shell": { "available": false, "shellFingerprint": "f".repeat(64) },
        "connections": [{
            "sourceId": SERVER_ID,
            "label": "Mail",
            "available": true,
            "connectionFingerprint": fingerprint,
            "tools": tools
        }],
        "skills": [],
        "otherCapabilities": [{
            "kind": "schedules",
            "label": "Schedules",
            "available": true,
            "capabilityFingerprint": "1".repeat(64)
        }]
    });
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let snapshot =
        build_bot_capability_catalog_snapshot_from_value(&inventory, BotNoticeStatus::Pending, &mint).unwrap();
    let path = root.path().to_path_buf();
    let store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || path.clone())));
    store.initialize().unwrap();
    store
        .acknowledge_notice(
            "desktop",
            &sjson!({
                "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                "decision": "continue_full",
                "confirmedForeground": true
            }),
            None,
            false,
        )
        .unwrap();
    let policy = store
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: BOT_ID,
            catalog: &snapshot.catalog,
            access: &sjson!({
                "accessMode": "full",
                "catalogRevision": snapshot.catalog.revision,
                "confirmedForeground": true
            }),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();
    store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:one",
            bot_id: BOT_ID,
            expected_bot_policy_revision: &policy.revision,
            catalog: &snapshot.catalog,
            custom: None,
            assert_current: None,
        })
        .unwrap();
    let state = Arc::new(Mutex::new(FixtureState {
        metadata,
        messages: vec!["initial".to_owned()],
        live: true,
        lists: 0,
        reads: 0,
        call_scopes: Vec::new(),
    }));
    let host = create_imcp_mail_host(FixturePorts {
        state: state.clone(),
        store,
        fingerprint,
        server_id: SERVER_ID.to_owned(),
    });
    Fixture { host, state, _root: root }
}

/// ts: real protected source admission discovers and reads the exact Mail account without an available default provider
#[tokio::test]
async fn real_protected_source_admission_discovers_and_reads_the_exact_mail_account_without_an_available_default_provider()
 {
    let fixture = create_model_free_mail_fixture();
    let signal = AbortSignal::new();
    let bindings = fixture
        .host
        .discover(BOT_ID, SERVER_ID, signal.clone(), Arc::new(|| Box::pin(async { Ok(()) })))
        .await
        .unwrap();
    assert!(!bindings.is_empty());
    let binding = bindings[0].clone();
    assert_eq!(binding.account, "account-one");
    assert_eq!(binding.mailbox, "mailbox-one");
    let read = || {
        let host = fixture.host.clone();
        let binding = binding.clone();
        let account = binding.account.clone();
        let mailbox = binding.mailbox.clone();
        let signal = signal.clone();
        async move {
            host.with_port(BOT_ID, &binding, signal.clone(), move |port| {
                let config = json!({
                    "kind": "email",
                    "account": account,
                    "mailbox": mailbox,
                    "unreadOnly": false
                });
                Box::pin(async move {
                    let options = ReadImcpWatchOptions::default();
                    let result = read_imcp_watch(&config, port.as_ref(), NOW, &signal, &options).await?;
                    Ok::<Vec<String>, String>(result.into_iter().map(|row| row.title).collect())
                })
            })
            .await
        }
    };
    fixture.state.lock().unwrap().call_scopes.clear();
    assert_eq!(read().await.unwrap(), vec!["Project initial".to_owned()]);
    let background = (Some(SERVER_ID.to_owned()), true);
    assert_eq!(
        fixture.state.lock().unwrap().call_scopes,
        vec![background; 2],
        "a background read uses cached tools only"
    );
    let held = fixture.host.authorize(BOT_ID, &binding, signal.clone()).await.unwrap();
    held.release();
    fixture.mutate_schema();
    let error = read().await.unwrap_err();
    assert!(
        error.message.contains("verified read-only")
            || error.message.contains("tools or access")
            || error.message.contains("source grant")
            || error.message.contains("account or access changed"),
        "{error:?}"
    );
    let before = fixture.counts().1;
    fixture.close();
    assert!(read().await.is_err());
    assert_eq!(fixture.counts().1, before);
}
