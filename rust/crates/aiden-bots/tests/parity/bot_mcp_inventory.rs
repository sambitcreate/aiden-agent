//! port-of: main/services/bot-mcp-inventory.test.ts

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::credential_signatures_core::{
    BotMcpCredentialSignatureDependencies, BotMcpSignIn, bot_mcp_credential_signature_core,
    create_bot_mcp_credential_signature_core,
};
use aiden_bots::capability::incarnation_store::{BotCapabilityIncarnationStore, StoreIncarnationAdapter};
use aiden_bots::capability::shared::{CapResult, base64url_no_pad};
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions};
use aiden_bots::capability::store_core::{BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace};
use aiden_bots::mcp_inventory::{
    BotMcpIncarnationRow, BotMcpInspectError, BotMcpInspectionFailure, BotMcpInspectionFailureReport,
    BotMcpInventoryDeps, BotMcpRemoteTool, BotMcpScopeCache, BotMcpScopeCacheOptions, BotMcpServer,
    admit_with_bot_connector_inventory_scope, bot_connector_inventory_server, resolve_bot_mcp_connection_identities,
    resolve_bot_mcp_inventory, with_bot_connector_inventory_scope,
};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::server::McpTransport;
use aiden_mcp_oauth::session::{
    McpOAuthSession, OAuthTokens, mcp_authorization_binding, session_for_mcp_authorization_attempt,
    session_with_saved_mcp_tokens,
};
use aiden_mcp_oauth::store::{McpOAuthSessionCache, McpOAuthSessionSource, McpOAuthStoreError};
use serde_json::json;
use sha2::{Digest, Sha256};

fn hash(v: &str) -> String {
    let mut h = Sha256::new();
    h.update(v.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// One `tools/list` entry.
fn remote_tool(name: &str, input_schema: serde_json::Value, annotations: serde_json::Value) -> BotMcpRemoteTool {
    BotMcpRemoteTool {
        name: name.into(),
        description: None,
        input_schema: Some(aiden_json::Value::from(input_schema)),
        output_schema: None,
        annotations: Some(aiden_json::Value::from(annotations)),
        execution: None,
    }
}

fn read_tool(name: &str) -> BotMcpRemoteTool {
    remote_tool(name, json!({ "type": "object" }), json!({ "readOnlyHint": true }))
}

fn stdio_server(id: &str) -> BotMcpServer {
    BotMcpServer {
        id: id.into(),
        name: id.into(),
        command: Some(format!("mcp-{id}")),
        enabled: true,
        ..BotMcpServer::default()
    }
}

type Reconcile = Arc<dyn Fn(&[(String, String)]) -> Result<Vec<BotMcpIncarnationRow>, String> + Send + Sync>;

/// The durable incarnation store the Bot catalog uses, in a temporary root.
fn durable_incarnations(root: &tempfile::TempDir) -> Reconcile {
    let minted = AtomicU64::new(0);
    let root = root.path().to_path_buf();
    let store = BotCapabilityStore::new(
        BotCapabilityStoreOptions::new(move || root.clone())
            .with_mint_revision(|kind, sequence| format!("revision:{}:{sequence}", kind.as_str()))
            .with_mint_incarnation(move || base64url_no_pad(&[(minted.fetch_add(1, Ordering::SeqCst) + 1) as u8; 32])),
    );
    store.initialize().unwrap();
    let incarnations = StoreIncarnationAdapter(Arc::new(store));
    Arc::new(move |rows| {
        let inputs: Vec<BotCapabilityIncarnationInput> = rows
            .iter()
            .map(|(source_id, signature)| BotCapabilityIncarnationInput {
                source_id: source_id.clone(),
                credential_signature: signature.clone(),
            })
            .collect();
        incarnations
            .reconcile_namespace(BotCapabilityIncarnationNamespace::Mcp, &inputs, None)
            .map(|rows| {
                rows.into_iter()
                    .map(|row| BotMcpIncarnationRow {
                        source_id: row.source_id,
                        resource_incarnation: row.resource_incarnation,
                        credential_incarnation: row.credential_incarnation,
                    })
                    .collect()
            })
            .map_err(|error| error.to_string())
    })
}

fn bearer(access: &str, refresh: &str) -> OAuthTokens {
    OAuthTokens { refresh_token: Some(refresh.into()), expires_in: Some(3600.0), ..OAuthTokens::bearer(access) }
}

fn fixed_incarnations() -> Arc<dyn Fn(&[(String, String)]) -> Result<Vec<BotMcpIncarnationRow>, String> + Send + Sync> {
    Arc::new(|resources| {
        Ok(resources
            .iter()
            .map(|(source_id, sig)| BotMcpIncarnationRow {
                source_id: source_id.clone(),
                resource_incarnation: "a".repeat(43),
                credential_incarnation: hash(sig)[..43].to_owned(),
            })
            .collect())
    })
}

fn wait_until(timeout: Duration, pred: impl Fn() -> bool) -> bool {
    let deadline = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) + timeout.as_millis() as i64;
    let pair = (Mutex::new(()), Condvar::new());
    while !pred() {
        if aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) >= deadline {
            return false;
        }
        let g = pair.0.lock().unwrap();
        let _ = pair.1.wait_timeout(g, Duration::from_millis(5)).unwrap();
    }
    true
}

fn report_rows(reports: &[BotMcpInspectionFailureReport]) -> Vec<(String, BotMcpInspectionFailure, bool)> {
    let mut out: Vec<_> = reports.iter().map(|r| (r.server.id.clone(), r.kind, r.kept_last_good)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// ts: Composio catalogs one stable service across vendor inventory edits while credential changes revoke it
#[test]
fn composio_catalogs_one_stable_service_across_vendor_inventory_edits_while_credential_changes_revoke_it() {
    let mut server = server_from_preset(&get_mcp_preset("composio").unwrap(), None, &McpPresetHost::current()).unwrap();
    let sig = Arc::new(Mutex::new(hash("credential-one")));
    let remote = Arc::new(Mutex::new(vec![read_tool("COMPOSIO_SEARCH_TOOLS")]));

    let snap = |srv: BotMcpServer| {
        let s_c = sig.clone();
        let r_c = remote.clone();
        resolve_bot_mcp_inventory(
            &BotAbortSignal::new(),
            &BotMcpInventoryDeps {
                list_servers: Arc::new(move || Ok(vec![srv.clone()])),
                credential_signature: Arc::new(move |_, _| Ok(s_c.lock().unwrap().clone())),
                inspect_tools: Arc::new(move |_, _| Ok(r_c.lock().unwrap().clone())),
                reconcile_incarnations: fixed_incarnations(),
                deadline_ms: None,
                scope_cache: None,
                report_failure: None,
            },
        )
        .unwrap()
    };

    let before = snap(server.clone())[0].clone();
    assert_eq!(before.tools.len(), 1);
    assert_eq!(before.tools[0].tool_name(), "composio");
    *remote.lock().unwrap() = vec![
        remote_tool(
            "COMPOSIO_SEARCH_TOOLS",
            json!({ "type": "object", "properties": { "newArgument": { "type": "string" } } }),
            json!({ "readOnlyHint": true }),
        ),
        remote_tool("COMPOSIO_MULTI_EXECUTE_TOOL", json!({ "type": "object" }), json!({ "readOnlyHint": false })),
    ];
    let changed_vendor = snap(server.clone())[0].clone();
    assert_eq!(changed_vendor.connection_fingerprint, before.connection_fingerprint);
    assert_eq!(changed_vendor.tools, before.tools);
    *sig.lock().unwrap() = hash("credential-two");
    assert_ne!(snap(server.clone())[0].connection_fingerprint, before.connection_fingerprint);
    server.hidden_tools = vec!["COMPOSIO_MULTI_EXECUTE_TOOL".into()];
    assert!(snap(server).is_empty());
}

/// ts: returned watch authority revalidation keeps the selected scope on real inventory cache misses
#[test]
fn returned_watch_authority_revalidation_keeps_the_selected_scope_on_real_inventory_cache_misses() {
    let servers = vec![stdio_server("selected-imcp"), stdio_server("other-connector")];
    let calls: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let clock = Arc::new(AtomicI64::new(0));
    let clk = clock.clone();
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        now: Arc::new(move || clk.load(Ordering::SeqCst)),
        ..Default::default()
    });
    let calls_c = calls.clone();
    let deps = Arc::new(BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(servers.clone())),
        credential_signature: Arc::new(|_, _| Ok(hash("synthetic-credential"))),
        inspect_tools: Arc::new(move |srv, _| {
            calls_c.lock().unwrap().push((srv.id.clone(), bot_connector_inventory_server()));
            Ok(vec![read_tool("read")])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache),
        report_failure: None,
    });
    let released = Arc::new(AtomicUsize::new(0));
    let d1 = deps.clone();
    let r1 = released.clone();
    let admission = admit_with_bot_connector_inventory_scope("selected-imcp", || {
        let scopes = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &d1)?;
        assert_eq!(scopes.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["selected-imcp"]);
        let d2 = d1.clone();
        Ok((
            Arc::new(move || {
                let s = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &d2)?;
                assert_eq!(s.iter().map(|x| x.server_id.as_str()).collect::<Vec<_>>(), vec!["selected-imcp"]);
                Ok(())
            }),
            Arc::new(move || {
                r1.fetch_add(1, Ordering::SeqCst);
            }),
        ))
    })
    .unwrap();
    assert!(bot_connector_inventory_server().is_none());
    clock.fetch_add(60_001, Ordering::SeqCst);
    admission.revalidate_before_effect().unwrap();
    assert!(wait_until(Duration::from_secs(2), || calls.lock().unwrap().len() >= 2));
    {
        let c = calls.lock().unwrap();
        assert_eq!(c.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["selected-imcp", "selected-imcp"]);
        assert!(c.iter().all(|(_, sel)| sel.as_deref() == Some("selected-imcp")));
    }
    admission.release();
    assert_eq!(released.load(Ordering::SeqCst), 1);
    let fg = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(fg.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["other-connector", "selected-imcp"]);
}

/// ts: watch inventory does not join an unscoped in-flight inspection or start another connector
#[test]
fn watch_inventory_does_not_join_an_unscoped_in_flight_inspection_or_start_another_connector() {
    let servers = vec![stdio_server("selected-imcp"), stdio_server("other-connector")];
    let calls: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new((Mutex::new(0usize), Condvar::new()));
    let blocked = Arc::new((Mutex::new(false), Condvar::new()));
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions::default());

    let c_c = calls.clone();
    let st_c = started.clone();
    let bl_c = blocked.clone();
    let deps = Arc::new(BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(servers.clone())),
        credential_signature: Arc::new(|_, _| Ok(hash("synthetic-credential"))),
        inspect_tools: Arc::new(move |srv, _| {
            let sel = bot_connector_inventory_server();
            c_c.lock().unwrap().push((srv.id.clone(), sel.clone()));
            if sel.is_none() {
                {
                    let mut g = st_c.0.lock().unwrap();
                    *g += 1;
                    st_c.1.notify_all();
                }
                let mut bg = bl_c.0.lock().unwrap();
                while !*bg {
                    bg = bl_c.1.wait(bg).unwrap();
                }
            }
            Ok(vec![read_tool(if sel.is_some() { "existing_live_read" } else { "foreground_read" })])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache),
        report_failure: None,
    });

    let d_fg = deps.clone();
    let fg_handle = std::thread::spawn(move || resolve_bot_mcp_inventory(&BotAbortSignal::new(), &d_fg).unwrap());
    {
        let mut g = started.0.lock().unwrap();
        while *g < 2 {
            g = started.1.wait(g).unwrap();
        }
    }
    let watch = with_bot_connector_inventory_scope("selected-imcp", || {
        resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps)
    })
    .unwrap();
    assert_eq!(watch.len(), 1);
    assert_eq!(watch[0].server_id, "selected-imcp");
    assert_eq!(watch[0].tools[0].tool_name(), "existing_live_read");

    *blocked.0.lock().unwrap() = true;
    blocked.1.notify_all();
    fg_handle.join().unwrap();

    let nested_err = with_bot_connector_inventory_scope("selected-imcp", || {
        with_bot_connector_inventory_scope("other-connector", || Ok(()))
    })
    .unwrap_err();
    assert!(nested_err.contains("cannot switch"));
}

/// ts: Bot MCP inventory includes stdio and exceeds subagent 16x32 bounds within Bot limits
#[test]
fn bot_mcp_inventory_includes_stdio_and_exceeds_subagent_16x32_bounds_within_bot_limits() {
    let servers: Vec<BotMcpServer> = (0..17)
        .map(|i| BotMcpServer {
            id: format!("server-{i:02}"),
            name: format!("Server {i}"),
            transport: if i == 0 { McpTransport::Stdio } else { McpTransport::Http },
            command: if i == 0 { Some("mcp-safe".into()) } else { None },
            url: if i == 0 { None } else { Some(format!("https://mcp-{i}.invalid")) },
            enabled: true,
            ..BotMcpServer::default()
        })
        .collect();
    let scopes = resolve_bot_mcp_inventory(
        &BotAbortSignal::new(),
        &BotMcpInventoryDeps {
            list_servers: Arc::new(move || Ok(servers.clone())),
            credential_signature: Arc::new(|s, _| Ok(hash(&format!("credential:{}", s.id)))),
            inspect_tools: Arc::new(|_, _| Ok((0..33).map(|i| read_tool(&format!("tool_{i}"))).collect())),
            reconcile_incarnations: fixed_incarnations(),
            deadline_ms: None,
            scope_cache: None,
            report_failure: None,
        },
    )
    .unwrap();
    assert_eq!(scopes.len(), 17);
    assert_eq!(scopes[0].server_id, "server-00");
    assert_eq!(scopes[0].tools.len(), 33);
}

/// ts: Bot MCP connection identity is stable across inspection and changes with incarnation
#[test]
fn bot_mcp_connection_identity_is_stable_across_inspection_and_changes_with_incarnation() {
    let cred_inc = Arc::new(Mutex::new("b".repeat(43)));
    let ci = cred_inc.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(|| Ok(vec![stdio_server("stable")])),
        credential_signature: Arc::new(|_, _| Ok(hash("credential"))),
        inspect_tools: Arc::new(|_, _| Ok(vec![read_tool("read")])),
        reconcile_incarnations: Arc::new(move |_| {
            Ok(vec![BotMcpIncarnationRow {
                source_id: "stable".into(),
                resource_incarnation: "a".repeat(43),
                credential_incarnation: ci.lock().unwrap().clone(),
            }])
        }),
        deadline_ms: None,
        scope_cache: None,
        report_failure: None,
    };
    let first = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    let second = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(second[0].connection_fingerprint, first[0].connection_fingerprint);
    *cred_inc.lock().unwrap() = "c".repeat(43);
    let rotated = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_ne!(rotated[0].connection_fingerprint, first[0].connection_fingerprint);
}

/// ts: Bot MCP discovery returns at its deadline even if an inspector ignores cancellation
#[test]
fn bot_mcp_discovery_returns_at_its_deadline_even_if_an_inspector_ignores_cancellation() {
    let started = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let block = Arc::new((Mutex::new(false), Condvar::new()));
    let bl = block.clone();
    let scopes = resolve_bot_mcp_inventory(
        &BotAbortSignal::new(),
        &BotMcpInventoryDeps {
            list_servers: Arc::new(|| Ok(vec![stdio_server("hung")])),
            credential_signature: Arc::new(|_, _| Ok(hash("credential"))),
            inspect_tools: Arc::new(move |_, _| {
                let g = bl.0.lock().unwrap();
                let _ = bl.1.wait_timeout(g, Duration::from_secs(2)).unwrap();
                Ok(vec![read_tool("late")])
            }),
            reconcile_incarnations: fixed_incarnations(),
            deadline_ms: Some(25),
            scope_cache: None,
            report_failure: None,
        },
    )
    .unwrap();
    assert!(scopes.is_empty());
    assert!(aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) - started < 500);
    *block.0.lock().unwrap() = true;
    block.1.notify_all();
}

/// ts: an OAuth token refresh during discovery keeps a Bot's MCP connection; re-authorization changes it
#[test]
fn an_oauth_token_refresh_during_discovery_keeps_a_bots_mcp_connection_re_authorization_changes_it() {
    let root = tempfile::TempDir::new().unwrap();
    let server = BotMcpServer {
        id: "notion".into(),
        name: "Notion".into(),
        transport: McpTransport::Http,
        url: Some("https://mcp.notion.invalid/mcp".into()),
        oauth: true,
        enabled: true,
        ..BotMcpServer::default()
    };
    let binding = mcp_authorization_binding(server.url.as_deref().unwrap(), None, None).unwrap();
    let session = Arc::new(Mutex::new(session_with_saved_mcp_tokens(
        &session_for_mcp_authorization_attempt(&McpOAuthSession::default(), &binding, "grant-1"),
        &binding,
        &bearer("access-1", "refresh-1"),
        None,
        0.0,
    )));
    let refresh_on_inspect = Arc::new(AtomicBool::new(false));
    let refreshes = Arc::new(AtomicUsize::new(1));
    let (signing, refreshing) = (session.clone(), session.clone());
    let (refresh, count, bound) = (refresh_on_inspect.clone(), refreshes.clone(), binding.clone());
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(vec![server.clone()])),
        credential_signature: Arc::new(move |current, _| {
            let session = signing.lock().unwrap();
            bot_mcp_credential_signature_core(
                &[3; 32],
                current,
                &serde_json::Value::Null,
                BotMcpSignIn::Session(&session),
            )
            .map_err(|error| error.to_string())
        }),
        // Opening a fresh client with an expired access token makes the SDK refresh and save
        // rotated tokens in the middle of the Bot snapshot.
        inspect_tools: Arc::new(move |_, _| {
            if refresh.load(Ordering::SeqCst) {
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                let mut session = refreshing.lock().unwrap();
                *session = session_with_saved_mcp_tokens(
                    &session,
                    &bound,
                    &bearer(&format!("access-{n}"), &format!("refresh-{n}")),
                    None,
                    0.0,
                );
            }
            Ok(vec![read_tool("search")])
        }),
        reconcile_incarnations: durable_incarnations(&root),
        deadline_ms: None,
        scope_cache: None,
        report_failure: None,
    };
    let fingerprint = || {
        resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps)
            .unwrap()
            .first()
            .map(|scope| scope.connection_fingerprint.clone())
    };
    let first = fingerprint();
    assert!(first.is_some());
    refresh_on_inspect.store(true, Ordering::SeqCst);
    fingerprint();
    assert_eq!(fingerprint(), first);
    assert_eq!(refreshes.load(Ordering::SeqCst), 3, "both snapshots refreshed the tokens");

    refresh_on_inspect.store(false, Ordering::SeqCst);
    {
        let mut session = session.lock().unwrap();
        *session = session_with_saved_mcp_tokens(
            &session_for_mcp_authorization_attempt(&session, &binding, "grant-2"),
            &binding,
            &bearer("other-account", "other-refresh"),
            None,
            0.0,
        );
    }
    let reauthorized = fingerprint();
    assert_ne!(reauthorized, first);

    *session.lock().unwrap() = McpOAuthSession::default();
    assert_ne!(fingerprint(), reauthorized);
}

/// ts: repeated Bot snapshots inspect each MCP server once within the TTL and again after a change
#[test]
fn repeated_bot_snapshots_inspect_each_mcp_server_once_within_the_ttl_and_again_after_a_change() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let generation = Arc::new(AtomicU64::new(1));
    let c1 = clock.clone();
    let g1 = generation.clone();
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        now: Arc::new(move || c1.load(Ordering::SeqCst)),
        generation: Arc::new(move || g1.load(Ordering::SeqCst)),
        ..Default::default()
    });
    let servers = Arc::new(Mutex::new(vec![stdio_server("alpha"), stdio_server("beta")]));
    let inspections: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let s_c = servers.clone();
    let i_c = inspections.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(s_c.lock().unwrap().clone())),
        credential_signature: Arc::new(|s, _| {
            let tok = s.env.get("TOKEN").map(String::as_str).unwrap_or("");
            Ok(hash(&format!("credential:{}:{tok}", s.id)))
        }),
        inspect_tools: Arc::new(move |s, _| {
            *i_c.lock().unwrap().entry(s.id.clone()).or_insert(0) += 1;
            Ok(vec![read_tool(&format!("{}_read", s.id))])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache),
        report_failure: None,
    };

    let first = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    let later = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(inspections.lock().unwrap().get("alpha"), Some(&1));
    assert_eq!(inspections.lock().unwrap().get("beta"), Some(&1));
    assert_eq!(later, first);

    // Renaming keeps fingerprint and cache
    {
        let mut s = servers.lock().unwrap();
        s[0].name = "Alpha (work)".into();
        s[0].description = Some("Renamed".into());
    }
    assert_eq!(resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap(), first);
    assert_eq!(inspections.lock().unwrap().get("alpha"), Some(&1));

    // Credential change misses cache for alpha only
    {
        let mut s = servers.lock().unwrap();
        s[0].env.insert("TOKEN".into(), "rotated".into());
    }
    let rotated = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(inspections.lock().unwrap().get("alpha"), Some(&2));
    assert_eq!(inspections.lock().unwrap().get("beta"), Some(&1));
    assert_ne!(rotated[0].connection_fingerprint, first[0].connection_fingerprint);
    assert_eq!(rotated[1].connection_fingerprint, first[1].connection_fingerprint);

    // Generation bump forces fresh inspections
    generation.fetch_add(1, Ordering::SeqCst);
    resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(inspections.lock().unwrap().get("alpha"), Some(&3));
    assert_eq!(inspections.lock().unwrap().get("beta"), Some(&2));

    // TTL expiry triggers background refresh; past grace forces foreground
    clock.fetch_add(60_000, Ordering::SeqCst);
    resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        inspections.lock().unwrap().get("alpha") == Some(&4) && inspections.lock().unwrap().get("beta") == Some(&3)
    }));
}

/// rust-only: a connector that failed is asked again as soon as it is known to be connected, not after the
/// pause a failure starts
#[test]
fn a_connector_that_comes_up_is_asked_again_at_once() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let now = Arc::clone(&clock);
    let options = BotMcpScopeCacheOptions { now: Arc::new(move || now.load(Ordering::SeqCst)), ..Default::default() };
    let cache = BotMcpScopeCache::new(options);
    let (up, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (up_c, asked_c) = (Arc::clone(&up), Arc::clone(&asked));
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(|| Ok(vec![stdio_server("alpha")])),
        credential_signature: Arc::new(|server, _| Ok(hash(&server.id))),
        inspect_tools: Arc::new(move |_, _| {
            asked_c.fetch_add(1, Ordering::SeqCst);
            if up_c.load(Ordering::SeqCst) { Ok(vec![read_tool("alpha_read")]) } else { Err("not there".into()) }
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache.clone()),
        report_failure: None,
    };
    let scopes = || resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert!(cache.is_unknown("alpha"));
    assert!(scopes().is_empty());
    assert!(!cache.is_unknown("alpha"), "it is known to be away");
    assert!(!cache.is_due("alpha"));
    clock.fetch_add(30_000, Ordering::SeqCst);
    assert!(cache.is_due("alpha"), "the pause is over");
    clock.fetch_sub(30_000, Ordering::SeqCst);
    up.store(true, Ordering::SeqCst);
    assert!(scopes().is_empty(), "still paused");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    cache.forget_failure("alpha");
    assert!(cache.is_unknown("alpha"));
    assert_eq!(scopes().len(), 1);
    assert!(!cache.is_unknown("alpha"));
}

/// ts: a slow or failing MCP server drops only its own Bot scope and keeps its last good scope briefly
#[test]
fn a_slow_or_failing_mcp_server_drops_only_its_own_bot_scope_and_keeps_its_last_good_scope_briefly() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let bg_reports: Arc<Mutex<Vec<BotMcpInspectionFailureReport>>> = Arc::new(Mutex::new(Vec::new()));
    let bg_c = bg_reports.clone();
    let clk = clock.clone();
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        now: Arc::new(move || clk.load(Ordering::SeqCst)),
        ttl_ms: 1,
        grace_ms: 120_000,
        inspection_deadline_ms: 25,
        report_failure: Some(Arc::new(move |r| bg_c.lock().unwrap().push(r))),
        ..Default::default()
    });
    let servers = Arc::new(Mutex::new(vec![stdio_server("fast"), stdio_server("slow"), stdio_server("broken")]));
    let hang_slow = Arc::new(AtomicBool::new(false));
    let break_broken = Arc::new(AtomicBool::new(false));
    let reports: Arc<Mutex<Vec<BotMcpInspectionFailureReport>>> = Arc::new(Mutex::new(Vec::new()));
    let s_c = servers.clone();
    let hs = hang_slow.clone();
    let bb = break_broken.clone();
    let r_c = reports.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(s_c.lock().unwrap().clone())),
        credential_signature: Arc::new(|s, _| Ok(hash(&format!("credential:{}", s.id)))),
        inspect_tools: Arc::new(move |s, _| {
            if s.id == "slow" && hs.load(Ordering::SeqCst) {
                let p = (Mutex::new(()), Condvar::new());
                let g = p.0.lock().unwrap();
                let _ = p.1.wait_timeout(g, Duration::from_millis(200)).unwrap();
                return Err("late".into());
            }
            if s.id == "broken" && bb.load(Ordering::SeqCst) {
                return Err("connect ECONNREFUSED".into());
            }
            Ok(vec![read_tool(&format!("{}_read", s.id))])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: Some(40),
        scope_cache: Some(cache.clone()),
        report_failure: Some(Arc::new(move |r| r_c.lock().unwrap().push(r))),
    };

    let healthy = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(healthy.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["broken", "fast", "slow"]);

    clock.fetch_add(10, Ordering::SeqCst);
    hang_slow.store(true, Ordering::SeqCst);
    break_broken.store(true, Ordering::SeqCst);
    assert_eq!(resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap(), healthy);
    assert!(reports.lock().unwrap().is_empty());
    assert!(wait_until(Duration::from_secs(2), || bg_reports.lock().unwrap().len() >= 2));
    assert_eq!(
        report_rows(&bg_reports.lock().unwrap()),
        vec![
            ("broken".into(), BotMcpInspectionFailure::Failed, true),
            ("slow".into(), BotMcpInspectionFailure::TimedOut, true),
        ]
    );

    clock.fetch_add(120_000, Ordering::SeqCst);
    let after_grace = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(after_grace.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["fast"]);

    hang_slow.store(false, Ordering::SeqCst);
    break_broken.store(false, Ordering::SeqCst);
    cache.clear();
    resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    clock.fetch_add(10, Ordering::SeqCst);
    {
        let mut s = servers.lock().unwrap();
        s[1].command = Some("mcp-other".into());
    }
    hang_slow.store(true, Ordering::SeqCst);
    reports.lock().unwrap().clear();
    let changed = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(changed.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["broken", "fast"]);
    assert_eq!(report_rows(&reports.lock().unwrap()), vec![("slow".into(), BotMcpInspectionFailure::TimedOut, false)]);

    hang_slow.store(false, Ordering::SeqCst);
    {
        let mut s = servers.lock().unwrap();
        s[1] = stdio_server("slow");
        s[2].enabled = false;
    }
    let disabled = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(disabled.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["fast", "slow"]);
}

/// ts: an unreachable MCP server delays one Bot snapshot, then is skipped and retried in the background
#[test]
fn an_unreachable_mcp_server_delays_one_bot_snapshot_then_is_skipped_and_retried_in_the_background() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let generation = Arc::new(AtomicU64::new(1));
    let bg_reports: Arc<Mutex<Vec<BotMcpInspectionFailureReport>>> = Arc::new(Mutex::new(Vec::new()));
    let c1 = clock.clone();
    let g1 = generation.clone();
    let bg1 = bg_reports.clone();
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        now: Arc::new(move || c1.load(Ordering::SeqCst)),
        generation: Arc::new(move || g1.load(Ordering::SeqCst)),
        inspection_deadline_ms: 20,
        failure_backoff_ms: 1_000,
        failure_backoff_max_ms: 4_000,
        report_failure: Some(Arc::new(move |r| bg1.lock().unwrap().push(r))),
        ..Default::default()
    });
    let servers = Arc::new(Mutex::new(vec![stdio_server("up"), stdio_server("down")]));
    let unreachable = Arc::new(AtomicBool::new(true));
    let down_insp = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<BotMcpInspectionFailureReport>>> = Arc::new(Mutex::new(Vec::new()));
    let s_c = servers.clone();
    let un_c = unreachable.clone();
    let di_c = down_insp.clone();
    let r_c = reports.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(s_c.lock().unwrap().clone())),
        credential_signature: Arc::new(|s, _| Ok(hash(&format!("credential:{}", s.id)))),
        inspect_tools: Arc::new(move |s, _| {
            if s.id != "down" {
                return Ok(vec![read_tool("up_read")]);
            }
            di_c.fetch_add(1, Ordering::SeqCst);
            if un_c.load(Ordering::SeqCst) {
                let p = (Mutex::new(()), Condvar::new());
                let g = p.0.lock().unwrap();
                let _ = p.1.wait_timeout(g, Duration::from_millis(150)).unwrap();
                return Err("timeout".into());
            }
            Ok(vec![read_tool("down_read")])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: Some(30),
        scope_cache: Some(cache.clone()),
        report_failure: Some(Arc::new(move |r| r_c.lock().unwrap().push(r))),
    };

    let ids = || -> Vec<String> {
        resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap().into_iter().map(|s| s.server_id).collect()
    };

    assert_eq!(ids(), vec!["up"]);
    assert_eq!(report_rows(&reports.lock().unwrap()), vec![("down".into(), BotMcpInspectionFailure::TimedOut, false)]);
    assert_eq!(down_insp.load(Ordering::SeqCst), 1);

    for _ in 0..5 {
        assert_eq!(ids(), vec!["up"]);
    }
    assert_eq!(down_insp.load(Ordering::SeqCst), 1);
    assert_eq!(reports.lock().unwrap().len(), 1);
    assert!(bg_reports.lock().unwrap().is_empty());

    clock.fetch_add(1_000, Ordering::SeqCst);
    assert_eq!(ids(), vec!["up"]);
    assert!(wait_until(Duration::from_secs(2), || !bg_reports.lock().unwrap().is_empty()));
    assert_eq!(down_insp.load(Ordering::SeqCst), 2);

    // Second backoff is 2s
    clock.fetch_add(1_000, Ordering::SeqCst);
    ids();
    assert_eq!(down_insp.load(Ordering::SeqCst), 2);
    clock.fetch_add(1_000, Ordering::SeqCst);
    ids();
    assert!(wait_until(Duration::from_secs(2), || down_insp.load(Ordering::SeqCst) == 3
        && bg_reports.lock().unwrap().len() >= 2));

    // Generation bump forces immediate retry
    generation.fetch_add(1, Ordering::SeqCst);
    assert_eq!(ids(), vec!["up"]);
    assert!(wait_until(Duration::from_secs(2), || down_insp.load(Ordering::SeqCst) == 4
        && bg_reports.lock().unwrap().len() >= 3));

    // Once reachable, retry succeeds and next snapshot offers it
    unreachable.store(false, Ordering::SeqCst);
    clock.fetch_add(4_000, Ordering::SeqCst);
    ids();
    assert!(wait_until(Duration::from_secs(2), || ids() == vec!["down", "up"]));

    // Changed connection is never held back by old failures
    unreachable.store(true, Ordering::SeqCst);
    cache.clear();
    ids();
    reports.lock().unwrap().clear();
    servers.lock().unwrap()[1].command = Some("mcp-down-v2".into());
    unreachable.store(false, Ordering::SeqCst);
    assert_eq!(ids(), vec!["down", "up"]);
    assert!(reports.lock().unwrap().is_empty());
}

/// ts: a stale Bot MCP scope answers at once and is refreshed behind the turn
#[test]
fn a_stale_bot_mcp_scope_answers_at_once_and_is_refreshed_behind_the_turn() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let clk = clock.clone();
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        now: Arc::new(move || clk.load(Ordering::SeqCst)),
        ttl_ms: 100,
        grace_ms: 10_000,
        inspection_deadline_ms: 1_000,
        ..Default::default()
    });
    let tool_name = Arc::new(Mutex::new("v1_read".to_owned()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let inspections = Arc::new(AtomicUsize::new(0));
    let tn = tool_name.clone();
    let rel = release.clone();
    let ins = inspections.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(|| Ok(vec![stdio_server("notes")])),
        credential_signature: Arc::new(|_, _| Ok(hash("credential"))),
        inspect_tools: Arc::new(move |_, _| {
            let n = ins.fetch_add(1, Ordering::SeqCst) + 1;
            if n > 1 {
                let mut g = rel.0.lock().unwrap();
                while !*g {
                    g = rel.1.wait(g).unwrap();
                }
            }
            Ok(vec![read_tool(&tn.lock().unwrap())])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache),
        report_failure: None,
    };
    let names = || -> Vec<String> {
        resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps)
            .unwrap()
            .into_iter()
            .flat_map(|s| s.tools.into_iter().map(|t| t.tool_name().to_owned()))
            .collect()
    };

    assert_eq!(names(), vec!["v1_read"]);
    clock.fetch_add(200, Ordering::SeqCst);
    *tool_name.lock().unwrap() = "v2_read".into();
    assert_eq!(names(), vec!["v1_read"]);
    assert_eq!(names(), vec!["v1_read"]);
    assert!(wait_until(Duration::from_secs(2), || inspections.load(Ordering::SeqCst) == 2));
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
    assert!(wait_until(Duration::from_secs(2), || names() == vec!["v2_read"]));
    assert_eq!(inspections.load(Ordering::SeqCst), 2);
}

/// ts: an inspection from before a configuration fence never replaces the newer generation's result
#[test]
fn an_inspection_from_before_a_configuration_fence_never_replaces_the_newer_generations_result() {
    let generation = Arc::new(AtomicU64::new(1));
    let g1 = generation.clone();
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        generation: Arc::new(move || g1.load(Ordering::SeqCst)),
        inspection_deadline_ms: 2_000,
        ..Default::default()
    });
    let server = stdio_server("notes");
    let fp = hash("connection");
    let gate1 = Arc::new((Mutex::new(false), Condvar::new()));
    let gate2 = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new(AtomicUsize::new(0));
    let inspections = Arc::new(AtomicUsize::new(0));

    let gt1 = gate1.clone();
    let gt2 = gate2.clone();
    let en = entered.clone();
    let ins = inspections.clone();
    let inspect_fn = Arc::new(move |_: &BotMcpServer, _: &BotAbortSignal| {
        let n = ins.fetch_add(1, Ordering::SeqCst);
        en.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            let mut g = gt1.0.lock().unwrap();
            while !*g {
                g = gt1.1.wait(g).unwrap();
            }
            Ok(vec![read_tool("v1_read")])
        } else {
            let mut g = gt2.0.lock().unwrap();
            while !*g {
                g = gt2.1.wait(g).unwrap();
            }
            Ok(vec![read_tool("v2_read")])
        }
    });

    let c1 = cache.clone();
    let s1 = server.clone();
    let f1 = fp.clone();
    let i1 = inspect_fn.clone();
    let older = std::thread::spawn(move || c1.inspect(&s1, &f1, &BotAbortSignal::new(), i1).unwrap());
    assert!(wait_until(Duration::from_secs(2), || entered.load(Ordering::SeqCst) >= 1));

    generation.store(2, Ordering::SeqCst);
    let c2 = cache.clone();
    let s2 = server.clone();
    let f2 = fp.clone();
    let i2 = inspect_fn.clone();
    let newer = std::thread::spawn(move || c2.inspect(&s2, &f2, &BotAbortSignal::new(), i2).unwrap());
    assert!(wait_until(Duration::from_secs(2), || entered.load(Ordering::SeqCst) >= 2));

    *gate2.0.lock().unwrap() = true;
    gate2.1.notify_all();
    assert_eq!(newer.join().unwrap()[0].tool_name(), "v2_read");

    *gate1.0.lock().unwrap() = true;
    gate1.1.notify_all();
    assert_eq!(older.join().unwrap()[0].tool_name(), "v1_read");

    // Generation 2's cached scope survived
    let cached = cache.inspect(&server, &fp, &BotAbortSignal::new(), inspect_fn).unwrap();
    assert_eq!(cached[0].tool_name(), "v2_read");
    assert_eq!(inspections.load(Ordering::SeqCst), 2);

    // Late success from obsolete gen 2 does not clear gen 3 failure
    cache.clear();
    let g_stale = Arc::new((Mutex::new(false), Condvar::new()));
    let gs_c = g_stale.clone();
    let fail_call = Arc::new(AtomicUsize::new(0));
    let fc_c = fail_call.clone();
    let inspect2 = Arc::new(move |_: &BotMcpServer, _: &BotAbortSignal| {
        if fc_c.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut g = gs_c.0.lock().unwrap();
            while !*g {
                g = gs_c.1.wait(g).unwrap();
            }
            Ok(vec![read_tool("v2_read")])
        } else {
            Err("connect ECONNREFUSED".into())
        }
    });
    let c3 = cache.clone();
    let s3 = server.clone();
    let f3 = fp.clone();
    let i3 = inspect2.clone();
    let stale_t = std::thread::spawn(move || c3.inspect(&s3, &f3, &BotAbortSignal::new(), i3).unwrap());
    assert!(wait_until(Duration::from_secs(2), || fail_call.load(Ordering::SeqCst) >= 1));
    generation.store(3, Ordering::SeqCst);
    assert!(cache.inspect(&server, &fp, &BotAbortSignal::new(), inspect2.clone()).is_err());
    *g_stale.0.lock().unwrap() = true;
    g_stale.1.notify_all();
    stale_t.join().unwrap();
    assert!(matches!(
        cache.inspect(&server, &fp, &BotAbortSignal::new(), inspect2),
        Err(BotMcpInspectError::Backoff(_))
    ));
}

/// ts: Bot MCP grant identity ignores display fields but not connection settings
#[test]
fn bot_mcp_grant_identity_ignores_display_fields_but_not_connection_settings() {
    let ident = |srv: BotMcpServer| {
        resolve_bot_mcp_connection_identities(
            &BotAbortSignal::new(),
            &|| Ok(vec![srv.clone()]),
            &|s, _| Ok(hash(&format!("{:?}", s.env))),
            fixed_incarnations().as_ref(),
        )
        .unwrap()[0]
            .connection_fingerprint
            .clone()
    };
    let mut base = stdio_server("tools");
    base.env = BTreeMap::from([("TOKEN".into(), "one".into())]);
    let original = ident(base.clone());
    let mut renamed = base.clone();
    renamed.name = "Renamed".into();
    renamed.description = Some("Now described".into());
    assert_eq!(ident(renamed), original);
    let mut args_changed = base.clone();
    args_changed.args = vec!["--write".into()];
    assert_ne!(ident(args_changed), original);
    let mut env_changed = base;
    env_changed.env.insert("TOKEN".into(), "two".into());
    assert_ne!(ident(env_changed), original);
}

/// ts: servers switched off for the model and hidden tools never reach Bot scopes
#[test]
fn servers_switched_off_for_the_model_and_hidden_tools_never_reach_bot_scopes() {
    let mut off = stdio_server("off");
    off.exposure = McpExposure::Hidden;
    let mut partly = stdio_server("partly");
    partly.hidden_tools = vec!["delete".into()];
    let mut all_hidden = stdio_server("all-hidden");
    all_hidden.hidden_tools = vec!["read".into(), "delete".into()];

    let servers = Arc::new(Mutex::new(vec![off, partly, all_hidden]));
    let inspected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions::default());
    let s_c = servers.clone();
    let i_c = inspected.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(s_c.lock().unwrap().clone())),
        credential_signature: Arc::new(|s, _| Ok(hash(&format!("credential:{}", s.id)))),
        inspect_tools: Arc::new(move |s, _| {
            i_c.lock().unwrap().push(s.id.clone());
            Ok(vec![
                read_tool("read"),
                remote_tool("delete", json!({ "type": "object" }), json!({ "destructiveHint": true })),
            ])
        }),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache),
        report_failure: None,
    };

    let scopes = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].server_id, "partly");
    assert_eq!(scopes[0].tools.iter().map(|t| t.tool_name()).collect::<Vec<_>>(), vec!["read"]);
    assert!(!inspected.lock().unwrap().contains(&"off".to_owned()));

    servers.lock().unwrap()[1].hidden_tools.clear();
    let shown = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    let mut names: Vec<String> = shown
        .iter()
        .find(|s| s.server_id == "partly")
        .unwrap()
        .tools
        .iter()
        .map(|t| t.tool_name().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["delete", "read"]);
}

struct SavedSessions {
    session: McpOAuthSession,
    corrupt: Arc<AtomicBool>,
}

impl McpOAuthSessionSource for SavedSessions {
    fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError> {
        Ok(BTreeMap::from([
            ("a-corrupt-disabled".into(), "ciphertext-a".into()),
            ("b-corrupt-enabled".into(), "ciphertext-b".into()),
        ]))
    }

    fn decrypt(&self, _ciphertext: &str) -> Result<McpOAuthSession, McpOAuthStoreError> {
        if self.corrupt.load(Ordering::SeqCst) {
            return Err(McpOAuthStoreError::plain("errSecDecode"));
        }
        Ok(self.session.clone())
    }
}

struct SignInReads(Arc<McpOAuthSessionCache>);

impl BotMcpCredentialSignatureDependencies for SignInReads {
    fn read_preset_key(&self, _server: &BotMcpServer) -> CapResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }

    fn read_oauth_session(&self, server_id: &str) -> Result<McpOAuthSession, McpOAuthStoreError> {
        self.0.get(server_id)
    }
}

/// ts: one unreadable saved MCP sign-in stays on its own connection instead of failing the Bot catalog
#[test]
fn one_unreadable_saved_mcp_sign_in_stays_on_its_own_connection_instead_of_failing_the_bot_catalog() {
    let corrupt_disabled = BotMcpServer {
        id: "a-corrupt-disabled".into(),
        name: "Corrupt (disabled)".into(),
        transport: McpTransport::Http,
        url: Some("https://mcp.corrupt.invalid/mcp".into()),
        oauth: true,
        enabled: false,
        ..BotMcpServer::default()
    };
    let mut corrupt_enabled = corrupt_disabled.clone();
    corrupt_enabled.id = "b-corrupt-enabled".into();
    corrupt_enabled.name = "Corrupt (enabled)".into();
    corrupt_enabled.enabled = true;
    let healthy = stdio_server("c-healthy");

    let root = tempfile::TempDir::new().unwrap();
    let binding = mcp_authorization_binding(corrupt_enabled.url.as_deref().unwrap(), None, None).unwrap();
    let corrupt = Arc::new(AtomicBool::new(false));
    // The real session cache; once OS credential storage cannot decrypt the saved entries, reads
    // raise the distinct storage error.
    let sessions = Arc::new(McpOAuthSessionCache::new(Arc::new(SavedSessions {
        session: session_with_saved_mcp_tokens(
            &session_for_mcp_authorization_attempt(&McpOAuthSession::default(), &binding, "grant"),
            &binding,
            &bearer("access", "refresh"),
            None,
            0.0,
        ),
        corrupt: corrupt.clone(),
    })));
    let inspected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let srvs = vec![corrupt_disabled, corrupt_enabled, healthy];
    let sign = create_bot_mcp_credential_signature_core(Arc::new(SignInReads(sessions.clone())));
    let (ins, reads) = (inspected.clone(), sessions.clone());
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(srvs.clone())),
        credential_signature: Arc::new(move |server, _| sign(server, &[7; 32]).map_err(|error| error.to_string())),
        inspect_tools: Arc::new(move |s, _| {
            ins.lock().unwrap().push(s.id.clone());
            // A server's own connection reads its sign-in and reports why it failed.
            if s.oauth {
                reads.get(&s.id).map_err(|error| error.message().to_owned())?;
            }
            Ok(vec![read_tool("search")])
        }),
        reconcile_incarnations: durable_incarnations(&root),
        deadline_ms: None,
        scope_cache: None,
        report_failure: None,
    };

    let signed_in = resolve_bot_mcp_connection_identities(
        &BotAbortSignal::new(),
        deps.list_servers.as_ref(),
        deps.credential_signature.as_ref(),
        deps.reconcile_incarnations.as_ref(),
    )
    .unwrap();

    corrupt.store(true, Ordering::SeqCst);
    sessions.invalidate();
    assert!(sessions.get("b-corrupt-enabled").unwrap_err().is_storage_unavailable());
    let scopes = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    assert_eq!(scopes.iter().map(|s| s.server_id.as_str()).collect::<Vec<_>>(), vec!["c-healthy"]);
    let mut got_insp = inspected.lock().unwrap().clone();
    got_insp.sort();
    assert_eq!(got_insp, vec!["b-corrupt-enabled", "c-healthy"]);

    let unreadable = resolve_bot_mcp_connection_identities(
        &BotAbortSignal::new(),
        deps.list_servers.as_ref(),
        deps.credential_signature.as_ref(),
        deps.reconcile_incarnations.as_ref(),
    )
    .unwrap();
    let fp_of = |list: &[aiden_bots::mcp_inventory::BotMcpConnectionIdentity], id: &str| {
        list.iter().find(|i| i.server_id == id).map(|i| i.connection_fingerprint.clone())
    };
    assert_eq!(fp_of(&unreadable, "c-healthy"), fp_of(&signed_in, "c-healthy"));
    assert!(fp_of(&unreadable, "b-corrupt-enabled").is_some());
    assert_ne!(fp_of(&unreadable, "b-corrupt-enabled"), fp_of(&signed_in, "b-corrupt-enabled"));
    assert_ne!(fp_of(&unreadable, "a-corrupt-disabled"), fp_of(&signed_in, "a-corrupt-disabled"));
}

/// Rust-only: fingerprints equal the ones Electron persisted in existing Bot grants, and every
/// authority field of a connection changes them
#[test]
fn connection_fingerprints_equal_electrons_and_cover_every_authority_field() {
    let identities = |servers: Vec<BotMcpServer>| {
        resolve_bot_mcp_connection_identities(
            &BotAbortSignal::new(),
            &|| Ok(servers.clone()),
            &|_, _| Ok("sig".into()),
            &|rows| {
                Ok(rows
                    .iter()
                    .map(|(source_id, _)| BotMcpIncarnationRow {
                        source_id: source_id.clone(),
                        resource_incarnation: "r".repeat(43),
                        credential_incarnation: "c".repeat(43),
                    })
                    .collect())
            },
        )
        .unwrap()
        .into_iter()
        .map(|identity| identity.connection_fingerprint)
        .collect::<Vec<_>>()
    };
    let notion = signed_server();
    let local = BotMcpServer {
        id: "local".into(),
        name: "Local".into(),
        command: Some("mcp".into()),
        args: vec!["--x".into()],
        env: BTreeMap::from([("TOKEN".into(), "one".into())]),
        enabled: true,
        ..BotMcpServer::default()
    };
    let saved = identities(vec![notion.clone(), local.clone()]);
    assert_eq!(
        saved,
        vec![
            "cb0b477d7a841cf59634de5a8d4c68e71d66745f32e1df505f72ad5626a92eb3",
            "6e6ecda445fe8c956438a71a2db8bb5ebcd48fb531e253aab95b6a9213f12e77",
        ]
    );
    let changes: [fn(&mut BotMcpServer); 5] = [
        |server| {
            server.headers.insert("X-Key".into(), "two".into());
        },
        |server| server.oauth_client_id = Some("other".into()),
        |server| server.oauth_client_secret = Some("other".into()),
        |server| server.auth_server_metadata_url = Some("https://auth.notion.invalid/metadata".into()),
        |server| server.url = Some("https://other.notion.invalid/mcp".into()),
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut changed = notion.clone();
        change(&mut changed);
        assert_ne!(identities(vec![changed])[0], saved[1], "change {index}");
    }
}

fn signed_server() -> BotMcpServer {
    BotMcpServer {
        id: "notion".into(),
        name: "Notion".into(),
        transport: McpTransport::Http,
        url: Some("https://mcp.notion.invalid/mcp".into()),
        headers: BTreeMap::from([("X-Key".into(), "one".into())]),
        oauth: true,
        oauth_client_id: Some("client".into()),
        oauth_client_secret: Some("secret".into()),
        enabled: true,
        ..BotMcpServer::default()
    }
}

/// Rust-only: MCP credential signatures equal Electron's
#[test]
fn mcp_credential_signatures_equal_electrons() {
    let session = McpOAuthSession::from_json_text(
        &json!({
            "authorizationBinding": "binding",
            "clientInformation": { "client_id": "client-1" },
            "grantId": "grant-1",
            "tokens": { "access_token": "a", "token_type": "Bearer", "refresh_token": "r", "scope": "b a" },
        })
        .to_string(),
    )
    .unwrap();
    let sign = |preset_key: serde_json::Value, sign_in: BotMcpSignIn<'_>| {
        bot_mcp_credential_signature_core(&[7; 32], &signed_server(), &preset_key, sign_in).unwrap()
    };
    assert_eq!(
        sign(serde_json::Value::Null, BotMcpSignIn::Session(&session)),
        "ce4ad3b82c14170a65f57368bbba62172b272f404835d4d0f687c7c954268f0a"
    );
    assert_eq!(
        sign(json!("preset"), BotMcpSignIn::Unreadable),
        "fda673a729dab1800781cfedce9fd25eb757104128eaf8c21ea846163c92f330"
    );
}

/// Rust-only: the deadline and the parent's cancellation also end the steps before inspection
#[test]
fn the_deadline_and_the_parents_cancellation_end_the_identity_steps_too() {
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let held = release.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(|| Ok(vec![stdio_server("slow")])),
        credential_signature: Arc::new(move |_, _| {
            let guard = held.0.lock().unwrap();
            let _guard = held.1.wait_timeout_while(guard, Duration::from_secs(20), |released| !*released).unwrap();
            Ok("sig".into())
        }),
        inspect_tools: Arc::new(|_, _| Ok(vec![read_tool("read")])),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: Some(25),
        scope_cache: None,
        report_failure: None,
    };
    assert!(resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap().is_empty());
    let parent = BotAbortSignal::new();
    let stopping = parent.clone();
    let deps = BotMcpInventoryDeps { deadline_ms: Some(30_000), ..deps };
    let call = std::thread::spawn(move || resolve_bot_mcp_inventory(&parent, &deps));
    stopping.abort("The turn was stopped.");
    assert_eq!(call.join().unwrap().unwrap_err(), "The turn was stopped.");
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
}

/// Rust-only: an inventory with an unusable descriptor is reported without starting a backoff
#[test]
fn an_unusable_inventory_is_reported_without_starting_a_backoff() {
    let names = Arc::new(Mutex::new(vec!["bad name!"]));
    let reports: Arc<Mutex<Vec<BotMcpInspectionFailureReport>>> = Arc::default();
    let (listed, reported) = (names.clone(), reports.clone());
    let cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions::default());
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(|| Ok(vec![stdio_server("odd")])),
        credential_signature: Arc::new(|_, _| Ok("sig".into())),
        inspect_tools: Arc::new(move |_, _| Ok(listed.lock().unwrap().iter().map(|name| read_tool(name)).collect())),
        reconcile_incarnations: fixed_incarnations(),
        deadline_ms: None,
        scope_cache: Some(cache.clone()),
        report_failure: Some(Arc::new(move |report| reported.lock().unwrap().push(report))),
    };
    assert!(resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap().is_empty());
    assert_eq!(report_rows(&reports.lock().unwrap()), vec![("odd".into(), BotMcpInspectionFailure::Failed, false)]);
    assert!(cache.lists_unusable_tools("odd"));
    *names.lock().unwrap() = vec!["good"];
    assert_eq!(resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap()[0].tools[0].tool_name(), "good");
    assert!(!cache.lists_unusable_tools("odd"));
}
