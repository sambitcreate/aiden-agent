//! port-of: main/services/bot-runtime-authority.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::bindings::{
    BindBotCustomSelectionInput, BotCapabilityBindingDriftError, BotCapabilityDriftGroup, BotCapabilityDriftIssue,
    BoundBotCustomSelection, bind_bot_custom_selection, with_bot_capability_tombstones,
};
use aiden_bots::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, BotCapabilityOpaqueIdMint, OpaqueNamespace,
    build_bot_capability_catalog_snapshot_from_value,
};
use aiden_bots::capability::shared::{
    BotAccessView, BotChatAccessView, BotCustomSelection, BotFileScopeKind, BotModelSelection, BotNoticeDecision,
    BotNoticeStatus,
};
use aiden_bots::capability::store_core::{
    StoredBotCapabilityPolicy, StoredBotChatCapabilityPolicy, StoredBotModelAuthority,
};
use aiden_bots::health::{
    BotComputerCheck, BotHealthCheckDeps, BotHealthCheckId, BotHealthCheckStatus, BotHealthTrigger, BotRoutineFailure,
    BotRoutineFailureKind, ModelBindingCheck, ProviderAuthCheck, model_binding_after_admission_failure,
    run_bot_health_checks,
};
use aiden_bots::managed_workspace::{BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution};
use aiden_bots::runtime_authority::{
    BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE, BotRuntimeAuthorityDependencies, BotRuntimeAuthorityError,
    BotRuntimeAuthorityFailure, BotRuntimeAuthorityResolver, BotRuntimeCapabilityAdmissionRecord,
    BotRuntimeCapabilityStoreError, BotRuntimeCapabilityStorePort, BotRuntimeCatalogSnapshotInput,
    BotRuntimeChatRecord, BotRuntimeFileAuthorityMode, BotRuntimePolicyLeasePort, BotRuntimeProviderAuthority,
    BotRuntimeRetainedProvider, assert_bot_runtime_provider_selection, create_bot_runtime_authority_resolver,
};
use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
use aiden_bots::types::BotDefinition;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn fp(value: &str) -> String {
    let mut h = Sha256::new();
    h.update(value.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

struct TestMint;
impl BotCapabilityOpaqueIdMint for TestMint {
    fn mint(&self, ns: OpaqueNamespace, source: &str, exact: &str) -> String {
        let h = fp(&format!("{source}:{exact}"));
        format!("bc_{}_{}", ns.as_str(), &h[..32])
    }
}

fn accepted_notice() -> BotNoticeStatus {
    BotNoticeStatus::Acknowledged {
        accepted_at: "2026-08-23T00:00:00.000Z".into(),
        accepted_decision: BotNoticeDecision::ContinueFull,
    }
}

fn inventory(suffix: &str) -> Value {
    json!({
        "providers": [
            {
                "sourceId": "provider-a",
                "label": "Provider A",
                "available": true,
                "connectionFingerprint": fp(&format!("provider:{suffix}")),
                "models": [
                    {
                        "sourceId": "model-a",
                        "label": "Model A",
                        "available": true,
                        "modelFingerprint": fp(&format!("model:{suffix}"))
                    }
                ]
            },
            {
                "sourceId": "provider-off",
                "label": "Provider Off",
                "available": false,
                "connectionFingerprint": fp("provider-off"),
                "models": [
                    {
                        "sourceId": "model-off",
                        "label": "Model Off",
                        "available": false,
                        "modelFingerprint": fp("model-off")
                    }
                ]
            }
        ],
        "fileScopes": [
            {
                "sourceId": "full-mac",
                "label": "Full Mac",
                "available": true,
                "kind": "full_mac",
                "scopeFingerprint": fp(&format!("full:{suffix}"))
            },
            {
                "sourceId": "bot-home",
                "label": "Bot Home",
                "available": true,
                "kind": "bot_home",
                "scopeFingerprint": fp(&format!("home:{suffix}"))
            },
            {
                "sourceId": "approved-a",
                "label": "Approved A",
                "available": true,
                "kind": "approved_location",
                "scopeFingerprint": fp(&format!("approved:{suffix}"))
            }
        ],
        "shell": { "available": true, "shellFingerprint": fp(&format!("shell:{suffix}")) },
        "connections": [
            {
                "sourceId": "mcp-a",
                "label": "MCP A",
                "available": true,
                "connectionFingerprint": fp(&format!("mcp:{suffix}")),
                "tools": [
                    {
                        "name": "read_item",
                        "inputSchemaFingerprint": fp(&format!("input:{suffix}")),
                        "outputSchemaFingerprint": fp(&format!("output:{suffix}")),
                        "effect": "read",
                        "effectFingerprint": fp("read")
                    },
                    {
                        "name": "write_item",
                        "inputSchemaFingerprint": fp(&format!("input-write:{suffix}")),
                        "outputSchemaFingerprint": fp(&format!("output-write:{suffix}")),
                        "effect": "mutating",
                        "effectFingerprint": fp("mutating")
                    }
                ]
            },
            {
                "sourceId": "mcp-off",
                "label": "MCP Off",
                "available": false,
                "connectionFingerprint": fp("mcp-off"),
                "tools": [
                    {
                        "name": "off_tool",
                        "inputSchemaFingerprint": fp("off-input"),
                        "outputSchemaFingerprint": fp("off-output"),
                        "effect": "mutating",
                        "effectFingerprint": fp("off-effect")
                    }
                ]
            }
        ],
        "skills": [
            {
                "sourceId": "skill-a",
                "label": "Skill A",
                "available": true,
                "identityFingerprint": fp("skill-id"),
                "contentFingerprint": fp(&format!("skill-content:{suffix}"))
            },
            {
                "sourceId": "skill-off",
                "label": "Skill Off",
                "available": false,
                "identityFingerprint": fp("skill-off-id"),
                "contentFingerprint": fp("skill-off-content")
            }
        ],
        "otherCapabilities": [
            {
                "kind": "web",
                "label": "Web",
                "available": true,
                "capabilityFingerprint": fp(&format!("web:{suffix}"))
            },
            {
                "kind": "browser",
                "label": "Browser",
                "available": false,
                "capabilityFingerprint": fp("browser-off")
            }
        ]
    })
}

fn snapshot(suffix: &str) -> BotCapabilityCatalogSnapshot {
    build_bot_capability_catalog_snapshot_from_value(&inventory(suffix), accepted_notice(), &TestMint).unwrap()
}

#[derive(Default)]
struct SelOpts {
    connection: bool,
    skill: bool,
    other: bool,
    shell: bool,
    approved: bool,
    full_mac: bool,
}

fn selection(current: &BotCapabilityCatalogSnapshot, opts: SelOpts) -> BotCustomSelection {
    let provider = current.catalog.providers.iter().find(|p| p.available).unwrap();
    let home = current.catalog.file_scopes.iter().find(|f| f.kind == BotFileScopeKind::BotHome).unwrap();
    let approved = current.catalog.file_scopes.iter().find(|f| f.kind == BotFileScopeKind::ApprovedLocation).unwrap();
    let full_mac = current.catalog.file_scopes.iter().find(|f| f.kind == BotFileScopeKind::FullMac).unwrap();
    let mut file_scope_ids = if opts.full_mac {
        vec![full_mac.id.clone()]
    } else {
        let mut v = vec![home.id.clone()];
        if opts.approved {
            v.push(approved.id.clone());
        }
        v
    };
    file_scope_ids.sort();
    BotCustomSelection {
        provider_id: provider.id.clone(),
        model_id: provider.models.iter().find(|m| m.available).unwrap().id.clone(),
        file_scope_ids,
        shell_enabled: opts.shell,
        connection_ids: if opts.connection {
            vec![current.catalog.connections.iter().find(|c| c.available).unwrap().id.clone()]
        } else {
            vec![]
        },
        skill_ids: if opts.skill {
            vec![current.catalog.skills.iter().find(|s| s.available).unwrap().id.clone()]
        } else {
            vec![]
        },
        other_capability_ids: if opts.other {
            vec![current.catalog.other_capabilities.iter().find(|o| o.available).unwrap().id.clone()]
        } else {
            vec![]
        },
    }
}

fn make_bot(archived: bool) -> BotDefinition {
    let mut v = json!({
        "id": "bot-a",
        "revision": "bot-rev-1",
        "name": "Bot A",
        "instructions": "Help.",
        "avatar": { "version": 1, "shape": "wisp", "color": "lilac" },
        "createdAt": 1,
        "updatedAt": 1,
    });
    if archived {
        v.as_object_mut().unwrap().insert("archivedAt".into(), json!(2));
    }
    serde_json::from_value(v).unwrap()
}

fn make_chat(provider_id: &str, model: &str, workspace_id: &str) -> BotRuntimeChatRecord {
    BotRuntimeChatRecord {
        id: "chat-a".into(),
        bot_id: Some("bot-a".into()),
        workspace_id: Some(workspace_id.into()),
        provider_id: provider_id.into(),
        model: model.into(),
    }
}

fn make_workspace() -> BotManagedWorkspaceResolution {
    BotManagedWorkspaceResolution {
        bot_id: "bot-a".into(),
        workspace_id: "11111111-1111-4111-8111-111111111111".into(),
        created_at: 1,
        home_path: "/private/aiden/bots/home-a".into(),
        incarnation: BotManagedWorkspaceIncarnation { device: "1".into(), inode: "2".into() },
    }
}

struct MockPolicyLease {
    valid: Arc<AtomicBool>,
    signal: BotAbortSignal,
}

impl BotRuntimePolicyLeasePort for MockPolicyLease {
    fn signal(&self) -> BotAbortSignal {
        self.signal.clone()
    }
    fn assert_current(&self) -> Result<(), String> {
        if self.valid.load(Ordering::SeqCst) { Ok(()) } else { Err("invalidated".into()) }
    }
    fn release(&self) {
        self.valid.store(false, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FixtureOpts {
    custom_bot: bool,
    custom_full_mac: bool,
    chat_custom: Option<BotCustomSelection>,
    current_snapshot: Option<BotCapabilityCatalogSnapshot>,
    chat_workspace_id: Option<String>,
    omit_model_authority: bool,
    full_web_search_enabled: bool,
    skills_enabled: Option<bool>,
    notice_required_message: Option<String>,
}

struct SharedFixtureState {
    snapshot: BotCapabilityCatalogSnapshot,
    skills_enabled: bool,
    bot: BotDefinition,
    chat: BotRuntimeChatRecord,
    policy: StoredBotCapabilityPolicy,
    chat_policy: StoredBotChatCapabilityPolicy,
    bot_binding: Option<BoundBotCustomSelection>,
    model_authority: Option<StoredBotModelAuthority>,
    lease_valid: Arc<AtomicBool>,
    lease_signal: BotAbortSignal,
    revalidate_home_err: Option<String>,
    home_revalidations: AtomicUsize,
    policy_read_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    admission_err: Option<BotRuntimeCapabilityStoreError>,
    revalidation_err: Option<BotRuntimeCapabilityStoreError>,
    snapshot_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    catalog_inputs: Vec<BotRuntimeCatalogSnapshotInput>,
}

struct MockCapStore {
    st: Arc<Mutex<SharedFixtureState>>,
}

impl BotRuntimeCapabilityStorePort for MockCapStore {
    fn get_bot_binding(&self, _bot_id: &str) -> Result<Option<BoundBotCustomSelection>, String> {
        Ok(self.st.lock().unwrap().bot_binding.clone())
    }

    fn admit(
        &self,
        _audience_id: &str,
        _bot_id: &str,
        _chat_id: &str,
        _snapshot: &BotCapabilityCatalogSnapshot,
        _skills_enabled: bool,
        _grant: Option<&aiden_bots::routine_models::BotRoutineModelGrant>,
    ) -> Result<BotRuntimeCapabilityAdmissionRecord, BotRuntimeCapabilityStoreError> {
        let g = self.st.lock().unwrap();
        if let Some(ref e) = g.admission_err {
            return Err(e.clone());
        }
        let effective_custom = if g.chat_policy.mode == "custom" {
            g.chat_policy.custom.clone()
        } else if g.policy.access_mode == "custom" {
            g.policy.custom.clone()
        } else {
            None
        };
        Ok(BotRuntimeCapabilityAdmissionRecord {
            policy: g.policy.clone(),
            chat: Some(g.chat_policy.clone()),
            effective_custom,
            model_authority: g.model_authority.clone(),
            vision_model_authority: None,
            lease: Arc::new(MockPolicyLease { valid: g.lease_valid.clone(), signal: g.lease_signal.clone() }),
        })
    }

    fn get_bot_policy(&self, _bot_id: &str) -> Result<BotAccessView, String> {
        let hook = self.st.lock().unwrap().policy_read_hook.clone();
        if let Some(h) = hook {
            h();
        }
        let g = self.st.lock().unwrap();
        Ok(BotAccessView {
            bot_id: g.policy.bot_id.clone(),
            access_mode: g.policy.access_mode.clone(),
            revision: g.policy.revision.clone(),
            policy_epoch: format!("epoch:{}", g.policy.policy_epoch),
            summary: "summary".into(),
            custom: g.policy.custom.clone(),
        })
    }

    fn get_chat_policy(&self, _chat_id: &str) -> Result<BotChatAccessView, String> {
        let g = self.st.lock().unwrap();
        Ok(BotChatAccessView {
            chat_id: g.chat_policy.chat_id.clone(),
            bot_id: g.chat_policy.bot_id.clone(),
            mode: g.chat_policy.mode.clone(),
            revision: g.chat_policy.revision.clone(),
            bot_policy_revision: g.policy.revision.clone(),
            summary: "summary".into(),
            custom: g.chat_policy.custom.clone(),
        })
    }

    fn assert_authority_bindings_current(
        &self,
        _bot_id: &str,
        _chat_id: &str,
        _snapshot: &BotCapabilityCatalogSnapshot,
        _skills_enabled: bool,
        _grant: Option<&aiden_bots::routine_models::BotRoutineModelGrant>,
    ) -> Result<(), BotRuntimeCapabilityStoreError> {
        let g = self.st.lock().unwrap();
        if let Some(ref e) = g.revalidation_err {
            return Err(e.clone());
        }
        Ok(())
    }
}

struct AppFixture {
    resolver: BotRuntimeAuthorityResolver,
    st: Arc<Mutex<SharedFixtureState>>,
    inv_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
}

impl AppFixture {
    fn new(opts: FixtureOpts) -> Self {
        let inv_leases = Arc::new(BotRuntimeInventoryLeaseRegistry::new());
        let mut cur_snap = opts.current_snapshot.unwrap_or_else(|| snapshot("v1"));
        let bot_binding = if opts.custom_bot {
            let sel = selection(
                &cur_snap,
                SelOpts {
                    connection: true,
                    skill: true,
                    other: true,
                    shell: true,
                    approved: true,
                    full_mac: opts.custom_full_mac,
                },
            );
            let sel_val = serde_json::to_value(&sel).unwrap();
            Some(
                bind_bot_custom_selection(&BindBotCustomSelectionInput {
                    selection: &sel_val,
                    catalog_revision: &cur_snap.catalog.revision,
                    snapshot: &cur_snap,
                    retained_binding: None,
                })
                .unwrap(),
            )
        } else {
            None
        };
        let model_binding = bot_binding.as_ref().map(|b| b.provider.clone()).unwrap_or_else(|| {
            let sel = selection(&cur_snap, SelOpts::default());
            let sel_val = serde_json::to_value(&sel).unwrap();
            bind_bot_custom_selection(&BindBotCustomSelectionInput {
                selection: &sel_val,
                catalog_revision: &cur_snap.catalog.revision,
                snapshot: &cur_snap,
                retained_binding: None,
            })
            .unwrap()
            .provider
        });
        let model_authority = if opts.omit_model_authority {
            None
        } else {
            Some(StoredBotModelAuthority {
                selection: BotModelSelection {
                    provider_id: model_binding.provider_option.id.clone(),
                    model_id: model_binding.model_option.id.clone(),
                },
                binding: model_binding,
            })
        };
        if opts.skills_enabled == Some(false)
            && let Some(ref b) = bot_binding
        {
            let mut inv = inventory("v1");
            inv["skills"] = json!([]);
            let base = build_bot_capability_catalog_snapshot_from_value(&inv, accepted_notice(), &TestMint).unwrap();
            cur_snap = with_bot_capability_tombstones(&base, std::slice::from_ref(b)).unwrap();
        }
        let policy = StoredBotCapabilityPolicy {
            bot_id: "bot-a".into(),
            access_mode: if bot_binding.is_some() { "custom".into() } else { "full".into() },
            authority_status: "active".into(),
            catalog_revision: bot_binding
                .as_ref()
                .map(|b| b.catalog_revision.clone())
                .unwrap_or_else(|| "full-catalog".into()),
            policy_epoch: 1,
            revision: "bot-policy-1".into(),
            revision_sequence: 1,
            created_at: 1,
            updated_at: 1,
            custom: bot_binding.as_ref().map(|b| b.selection.clone()),
            binding: bot_binding.clone(),
            web_search_enabled: if bot_binding.is_none() { Some(opts.full_web_search_enabled) } else { None },
            model: model_authority.clone(),
            vision_model: None,
        };
        let chat_policy = StoredBotChatCapabilityPolicy {
            chat_id: "chat-a".into(),
            bot_id: "bot-a".into(),
            mode: if opts.chat_custom.is_some() { "custom".into() } else { "inherit".into() },
            catalog_revision: "chat-catalog".into(),
            policy_epoch: 1,
            revision: "chat-policy-1".into(),
            revision_sequence: 1,
            created_at: 1,
            updated_at: 1,
            custom: opts.chat_custom,
        };
        let ws_id = opts.chat_workspace_id.unwrap_or_else(|| "11111111-1111-4111-8111-111111111111".into());
        let st = Arc::new(Mutex::new(SharedFixtureState {
            snapshot: cur_snap,
            skills_enabled: opts.skills_enabled.unwrap_or(true),
            bot: make_bot(false),
            chat: make_chat("provider-a", "model-a", &ws_id),
            policy,
            chat_policy,
            bot_binding,
            model_authority,
            lease_valid: Arc::new(AtomicBool::new(true)),
            lease_signal: BotAbortSignal::new(),
            revalidate_home_err: None,
            home_revalidations: AtomicUsize::new(0),
            policy_read_hook: None,
            admission_err: None,
            revalidation_err: None,
            snapshot_hook: None,
            catalog_inputs: Vec::new(),
        }));
        let st1 = st.clone();
        let st2 = st.clone();
        let st3 = st.clone();
        let st4 = st.clone();
        let st5 = st.clone();
        let resolver = create_bot_runtime_authority_resolver(BotRuntimeAuthorityDependencies {
            get_bot: Arc::new(move |_| Ok(Some(st1.lock().unwrap().bot.clone()))),
            get_chat: Arc::new(move |_| Ok(Some(st2.lock().unwrap().chat.clone()))),
            capability_store: Arc::new(MockCapStore { st: st.clone() }),
            snapshot_for_runtime: Arc::new(move |input| {
                let (hook, snap) = {
                    let mut g = st3.lock().unwrap();
                    g.catalog_inputs.push(input);
                    (g.snapshot_hook.clone(), g.snapshot.clone())
                };
                if let Some(h) = hook {
                    h();
                }
                Ok(snap)
            }),
            resolve_managed_workspace: Arc::new(|_| Ok(make_workspace())),
            revalidate_managed_workspace: Arc::new(move |_| {
                let g = st4.lock().unwrap();
                g.home_revalidations.fetch_add(1, Ordering::SeqCst);
                if let Some(ref e) = g.revalidate_home_err {
                    return Err(e.clone());
                }
                Ok(make_workspace())
            }),
            inventory_leases: Some(inv_leases.clone()),
            skills_enabled: Some(Arc::new(move || Ok(st5.lock().unwrap().skills_enabled))),
            notice_required_message: opts.notice_required_message,
        });
        Self { resolver, st, inv_leases }
    }

    fn admit(&self) -> Result<aiden_bots::runtime_authority::BotRuntimeAuthorityAdmission, BotRuntimeAuthorityError> {
        self.resolver.admit("device-a", "bot-a", "chat-a")
    }
}

fn expect_failure<T>(
    res: Result<T, BotRuntimeAuthorityError>,
    classification: BotRuntimeAuthorityFailure,
    expected_msg: Option<&str>,
) {
    let err = res.err().expect("expected BotRuntimeAuthorityError");
    assert_eq!(err.classification, classification);
    assert_eq!(err.message, expected_msg.unwrap_or_else(|| classification.default_message()));
}

/// ts: provider selection must match the protected runtime pair exactly
#[test]
fn provider_selection_must_match_the_protected_runtime_pair_exactly() {
    let auth = BotRuntimeProviderAuthority {
        source_provider_id: "provider-a".into(),
        source_model_id: "model-a".into(),
        connection_fingerprint: fp("c"),
        provider_exact_fingerprint: fp("p"),
        model_fingerprint: fp("m"),
        model_exact_fingerprint: fp("me"),
    };
    assert_bot_runtime_provider_selection(&auth, "provider-a", "model-a").unwrap();
    expect_failure(
        assert_bot_runtime_provider_selection(&auth, "provider-b", "model-a"),
        BotRuntimeAuthorityFailure::ProviderMismatch,
        None,
    );
    expect_failure(
        assert_bot_runtime_provider_selection(&auth, "provider-a", "model-b"),
        BotRuntimeAuthorityFailure::ProviderMismatch,
        None,
    );
}

/// ts: Full authority excludes available Web Search without an explicit grant
#[test]
fn full_authority_excludes_available_web_search_without_an_explicit_grant() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    let a = &admitted.authority;
    assert_eq!(a.access_mode, "full");
    assert_eq!(a.files.mode, BotRuntimeFileAuthorityMode::FullMac);
    assert!(a.files.bot_home);
    assert!(a.shell.enabled);
    assert_eq!(a.connections.iter().map(|c| c.source_id.as_str()).collect::<Vec<_>>(), vec!["mcp-a"]);
    assert_eq!(a.connections[0].tools.iter().map(|t| t.effect.as_str()).collect::<Vec<_>>(), vec!["read", "mutating"]);
    assert_eq!(a.skills.iter().map(|s| s.source_id.as_str()).collect::<Vec<_>>(), vec!["skill-a"]);
    assert!(a.other_capabilities.is_empty());
    assert_eq!(
        app.st.lock().unwrap().catalog_inputs[0].retained_providers,
        vec![BotRuntimeRetainedProvider { source_provider_id: "provider-a".into(), source_model_id: "model-a".into() }]
    );
}

/// ts: Full authority includes Web Search only after its explicit durable grant
#[test]
fn full_authority_includes_web_search_only_after_its_explicit_durable_grant() {
    let app = AppFixture::new(FixtureOpts { full_web_search_enabled: true, ..Default::default() });
    let admitted = app.admit().unwrap();
    assert_eq!(admitted.authority.other_capabilities.iter().map(|o| o.kind.as_str()).collect::<Vec<_>>(), vec!["web"]);
}

/// ts: Full authority includes the Bot's own browser once agent browser access makes it available
#[test]
fn full_authority_includes_the_bots_own_browser_once_agent_browser_access_makes_it_available() {
    let closed = AppFixture::new(FixtureOpts::default());
    let before = closed.admit().unwrap();
    assert!(!before.authority.other_capabilities.iter().any(|o| o.kind == "browser"));

    let mut inv = inventory("v1");
    for entry in inv["otherCapabilities"].as_array_mut().unwrap() {
        if entry["kind"] == "browser" {
            entry["available"] = json!(true);
        }
    }
    let with_browser = build_bot_capability_catalog_snapshot_from_value(&inv, accepted_notice(), &TestMint).unwrap();
    let open = AppFixture::new(FixtureOpts { current_snapshot: Some(with_browser), ..Default::default() });
    let admitted = open.admit().unwrap();
    assert_eq!(
        admitted.authority.other_capabilities.iter().map(|o| o.kind.as_str()).collect::<Vec<_>>(),
        vec!["browser"]
    );
}

/// ts: legacy chats retain visible workspace identity but receive the managed home
#[test]
fn legacy_chats_retain_visible_workspace_identity_but_receive_the_managed_home() {
    let app = AppFixture::new(FixtureOpts {
        chat_workspace_id: Some("legacy-visible-workspace".into()),
        ..Default::default()
    });
    let admitted = app.admit().unwrap();
    assert_eq!(admitted.authority.managed_home.workspace_id, make_workspace().workspace_id);
    assert_eq!(admitted.authority.working_directory, make_workspace().home_path);
    admitted.revalidate_before_effect().unwrap();
    assert_eq!(
        app.st.lock().unwrap().catalog_inputs[1].retained_providers,
        vec![BotRuntimeRetainedProvider { source_provider_id: "provider-a".into(), source_model_id: "model-a".into() }]
    );
}

/// ts: a Custom chat reduction intersects the Bot ceiling and retains exact tool effects
#[test]
fn a_custom_chat_reduction_intersects_the_bot_ceiling_and_retains_exact_tool_effects() {
    let cur = snapshot("v1");
    let reduced = selection(&cur, SelOpts { connection: true, ..Default::default() });
    let app = AppFixture::new(FixtureOpts {
        custom_bot: true,
        chat_custom: Some(reduced),
        current_snapshot: Some(cur),
        ..Default::default()
    });
    let a = app.admit().unwrap().authority;
    assert_eq!(a.access_mode, "custom");
    assert!(!a.shell.enabled);
    assert!(a.skills.is_empty());
    assert!(a.other_capabilities.is_empty());
    assert_eq!(a.connections.len(), 1);
    assert_eq!(a.connections[0].tools.iter().map(|t| t.effect.as_str()).collect::<Vec<_>>(), vec!["read", "mutating"]);
    assert_eq!(a.files.mode, BotRuntimeFileAuthorityMode::Scoped);
    assert!(a.files.bot_home);
}

/// ts: global Skills off suppresses Custom Bot skills without mutating saved grants
#[test]
fn global_skills_off_suppresses_custom_bot_skills_without_mutating_saved_grants() {
    let enabled_snap = snapshot("v1");
    let app = AppFixture::new(FixtureOpts {
        custom_bot: true,
        current_snapshot: Some(enabled_snap.clone()),
        skills_enabled: Some(false),
        ..Default::default()
    });
    let disabled = app.admit().unwrap();
    assert!(disabled.authority.skills.is_empty());
    disabled.revalidate_before_effect().unwrap();
    disabled.release();

    {
        let mut g = app.st.lock().unwrap();
        g.snapshot = enabled_snap;
        g.skills_enabled = true;
        g.lease_valid.store(true, Ordering::SeqCst);
    }
    let enabled = app.admit().unwrap();
    assert_eq!(enabled.authority.skills.iter().map(|s| s.source_id.as_str()).collect::<Vec<_>>(), vec!["skill-a"]);
    enabled.release();
}

/// ts: enabled Skills still fail closed when a saved Custom Bot skill is missing
#[test]
fn enabled_skills_still_fail_closed_when_a_saved_custom_bot_skill_is_missing() {
    let enabled_snap = snapshot("v1");
    let app = AppFixture::new(FixtureOpts {
        custom_bot: true,
        current_snapshot: Some(enabled_snap.clone()),
        ..Default::default()
    });
    let sel = selection(&enabled_snap, SelOpts { skill: true, ..Default::default() });
    let sel_val = serde_json::to_value(&sel).unwrap();
    let binding = bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &sel_val,
        catalog_revision: &enabled_snap.catalog.revision,
        snapshot: &enabled_snap,
        retained_binding: None,
    })
    .unwrap();
    let mut inv = inventory("v1");
    inv["skills"] = json!([]);
    let base = build_bot_capability_catalog_snapshot_from_value(&inv, accepted_notice(), &TestMint).unwrap();
    app.st.lock().unwrap().snapshot = with_bot_capability_tombstones(&base, &[binding]).unwrap();
    expect_failure(app.admit(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: a Full Bot with a Custom chat reduction keeps Custom access while using Bot model authority
#[test]
fn a_full_bot_with_a_custom_chat_reduction_keeps_custom_access_while_using_bot_model_authority() {
    let cur = snapshot("v1");
    let app = AppFixture::new(FixtureOpts {
        chat_custom: Some(selection(&cur, SelOpts { connection: true, ..Default::default() })),
        current_snapshot: Some(cur),
        ..Default::default()
    });
    let a = app.admit().unwrap().authority;
    assert_eq!(a.access_mode, "custom");
    assert_eq!(a.provider.source_provider_id, "provider-a");
    assert_eq!(a.provider.source_model_id, "model-a");
    assert!(!a.shell.enabled);
    assert!(a.skills.is_empty());
    assert!(a.other_capabilities.is_empty());
    assert_eq!(a.connections.iter().map(|c| c.source_id.as_str()).collect::<Vec<_>>(), vec!["mcp-a"]);
}

/// ts: a Custom chat cannot retain Web Search after its Full Bot ceiling is closed
#[test]
fn a_custom_chat_cannot_retain_web_search_after_its_full_bot_ceiling_is_closed() {
    let cur = snapshot("v1");
    let app = AppFixture::new(FixtureOpts {
        chat_custom: Some(selection(&cur, SelOpts { other: true, ..Default::default() })),
        current_snapshot: Some(cur),
        ..Default::default()
    });
    assert!(app.admit().unwrap().authority.other_capabilities.is_empty());
}

/// ts: Custom shell remains independently enabled when Files is narrower than Full Mac
#[test]
fn custom_shell_remains_independently_enabled_when_files_is_narrower_than_full_mac() {
    let app = AppFixture::new(FixtureOpts { custom_bot: true, ..Default::default() });
    let a = app.admit().unwrap().authority;
    assert_eq!(a.files.mode, BotRuntimeFileAuthorityMode::Scoped);
    assert!(a.shell.enabled);
    assert!(a.shell.shell_fingerprint.is_some());
}

/// ts: Custom Full Mac retains the managed home as its default file authority
#[test]
fn custom_full_mac_retains_the_managed_home_as_its_default_file_authority() {
    let app = AppFixture::new(FixtureOpts { custom_bot: true, custom_full_mac: true, ..Default::default() });
    let a = app.admit().unwrap().authority;
    assert_eq!(a.files.mode, BotRuntimeFileAuthorityMode::FullMac);
    assert!(a.files.bot_home);
    assert_eq!(a.working_directory, make_workspace().home_path);
}

/// ts: provider/model binding never falls back
#[test]
fn provider_model_binding_never_falls_back() {
    let app = AppFixture::new(FixtureOpts::default());
    app.st.lock().unwrap().chat = make_chat("provider-other", "model-other", "11111111-1111-4111-8111-111111111111");
    expect_failure(app.admit(), BotRuntimeAuthorityFailure::ProviderMismatch, None);
}

/// ts: missing admitted Bot model authority fails closed for Full and Custom access
#[test]
fn missing_admitted_bot_model_authority_fails_closed_for_full_and_custom_access() {
    for custom_bot in [false, true] {
        let app = AppFixture::new(FixtureOpts { custom_bot, omit_model_authority: true, ..Default::default() });
        expect_failure(app.admit(), BotRuntimeAuthorityFailure::AccessUnavailable, None);
    }
}

/// ts: the sole store admission gate prevents Full authority before audience notice acceptance
#[test]
fn the_sole_store_admission_gate_prevents_full_authority_before_audience_notice_acceptance() {
    let app = AppFixture::new(FixtureOpts::default());
    app.st.lock().unwrap().admission_err = Some(BotRuntimeCapabilityStoreError::NoticeRequired);
    expect_failure(
        app.admit(),
        BotRuntimeAuthorityFailure::AccessUnavailable,
        Some(BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE),
    );
    assert!(
        !BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE.contains("aiden bots")
            && !BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE.contains('`')
    );

    let cli = AppFixture::new(FixtureOpts {
        notice_required_message: Some("Run `aiden bots acknowledge` on this server.".into()),
        ..Default::default()
    });
    cli.st.lock().unwrap().admission_err = Some(BotRuntimeCapabilityStoreError::NoticeRequired);
    expect_failure(
        cli.admit(),
        BotRuntimeAuthorityFailure::AccessUnavailable,
        Some("Run `aiden bots acknowledge` on this server."),
    );
}

/// ts: Bot health skips the Model check for a Bot waiting on its notice and asks only about real drift
#[test]
fn bot_health_skips_the_model_check_for_a_bot_waiting_on_its_notice_and_asks_only_about_real_drift() {
    struct HealthDeps<'a>(&'a AppFixture);
    impl BotHealthCheckDeps for HealthDeps<'_> {
        fn session_state(&self, _: &str) -> Result<String, String> {
            Ok("idle".into())
        }
        fn refresh_model_binding(&self, _: &str) -> Result<ModelBindingCheck, String> {
            match self.0.admit() {
                Ok(_) => Ok(ModelBindingCheck::Current),
                Err(e) => match model_binding_after_admission_failure("BotRuntimeAuthorityError", e.notice_required) {
                    "drifted" => Ok(ModelBindingCheck::Drifted),
                    _ => Ok(ModelBindingCheck::Unknown),
                },
            }
        }
        fn provider_auth(&self, _: &str) -> Result<ProviderAuthCheck, String> {
            Ok(ProviderAuthCheck::Ok)
        }
        fn connections(&self, _: &str) -> Result<Vec<aiden_bots::health::DegradedConnection>, String> {
            Ok(vec![])
        }
        fn computer(&self, _: &str) -> Result<BotComputerCheck, String> {
            Ok(BotComputerCheck::None)
        }
    }
    let health_of =
        |app: &AppFixture| run_bot_health_checks("bot-a", &HealthDeps(app), BotHealthTrigger::Manual, None, 1);

    let waiting = AppFixture::new(FixtureOpts::default());
    waiting.st.lock().unwrap().admission_err = Some(BotRuntimeCapabilityStoreError::NoticeRequired);
    let pending = health_of(&waiting);
    assert_eq!(
        pending.results.iter().find(|r| r.id == BotHealthCheckId::Model).unwrap().status,
        BotHealthCheckStatus::Skipped
    );
    assert!(!pending.results.iter().any(|r| r.status == BotHealthCheckStatus::NeedsYou));

    let drifted = AppFixture::new(FixtureOpts::default());
    drifted.st.lock().unwrap().admission_err =
        Some(BotRuntimeCapabilityStoreError::Drift(BotCapabilityBindingDriftError {
            issues: vec![BotCapabilityDriftIssue {
                group: BotCapabilityDriftGroup::Model,
                selection_id: None,
                reason: "changed_or_removed".into(),
            }],
        }));
    let model = health_of(&drifted).results.into_iter().find(|r| r.id == BotHealthCheckId::Model).unwrap();
    assert_eq!(model.status, BotHealthCheckStatus::NeedsYou);
    assert_eq!(
        model.failure,
        Some(BotRoutineFailure {
            kind: BotRoutineFailureKind::AccessChanged,
            code: "model_changed".into(),
            detail: None,
            tool_name: None,
        })
    );
}

/// ts: fresh inventory changes invalidate an admitted effect lease
#[test]
fn fresh_inventory_changes_invalidate_an_admitted_effect_lease() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    app.st.lock().unwrap().snapshot = snapshot("v2");
    expect_failure(admitted.revalidate_before_effect(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: a global capability mutation aborts an active admission and cleans up its inventory lease
#[test]
fn a_global_capability_mutation_aborts_an_active_admission_and_cleans_up_its_inventory_lease() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    assert_eq!(app.inv_leases.active_count(), 1);
    app.inv_leases.invalidate(BotRuntimeInventoryMutation::Settings);
    assert!(admitted.signal.aborted());
    assert_eq!(app.inv_leases.active_count(), 0);
    expect_failure(admitted.revalidate_before_effect(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
    admitted.release();
    assert_eq!(app.inv_leases.active_count(), 0);
}

/// ts: a credential write that fences inventory during the admission snapshot is retried
#[test]
fn a_credential_write_that_fences_inventory_during_the_admission_snapshot_is_retried() {
    let app = AppFixture::new(FixtureOpts::default());
    let fences = Arc::new(AtomicUsize::new(0));
    let f_c = fences.clone();
    let il = app.inv_leases.clone();
    app.st.lock().unwrap().snapshot_hook = Some(Arc::new(move || {
        if f_c.fetch_add(1, Ordering::SeqCst) < 2 {
            il.invalidate(BotRuntimeInventoryMutation::Settings);
        }
    }));
    let admitted = app.admit().unwrap();
    assert!(!admitted.signal.aborted());
    assert_eq!(app.inv_leases.active_count(), 1);
    admitted.revalidate_before_effect().unwrap();
    admitted.release();
    assert_eq!(app.inv_leases.active_count(), 0);
}

/// ts: inventory that keeps changing through every admission attempt fails closed without leaking leases
#[test]
fn inventory_that_keeps_changing_through_every_admission_attempt_fails_closed_without_leaking_leases() {
    let app = AppFixture::new(FixtureOpts::default());
    let il = app.inv_leases.clone();
    app.st.lock().unwrap().snapshot_hook = Some(Arc::new(move || {
        il.invalidate(BotRuntimeInventoryMutation::Settings);
    }));
    expect_failure(app.admit(), BotRuntimeAuthorityFailure::AccessUnavailable, None);
    assert_eq!(app.st.lock().unwrap().catalog_inputs.len(), 3);
    assert_eq!(app.inv_leases.active_count(), 0);
}

/// ts: failed runtime admission releases its inventory lease
#[test]
fn failed_runtime_admission_releases_its_inventory_lease() {
    let app = AppFixture::new(FixtureOpts::default());
    app.st.lock().unwrap().admission_err = Some(BotRuntimeCapabilityStoreError::NoticeRequired);
    expect_failure(
        app.admit(),
        BotRuntimeAuthorityFailure::AccessUnavailable,
        Some(BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE),
    );
    assert_eq!(app.inv_leases.active_count(), 0);
}

/// ts: Custom binding drift fails closed before an authority can be assembled
#[test]
fn custom_binding_drift_fails_closed_before_an_authority_can_be_assembled() {
    let app = AppFixture::new(FixtureOpts { custom_bot: true, ..Default::default() });
    app.st.lock().unwrap().snapshot = snapshot("v2");
    expect_failure(app.admit(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: a changed Bot model or AI connection asks for the model to be chosen again
#[test]
fn a_changed_bot_model_or_ai_connection_asks_for_the_model_to_be_chosen_again() {
    for group in [BotCapabilityDriftGroup::Model, BotCapabilityDriftGroup::Provider] {
        let app = AppFixture::new(FixtureOpts::default());
        app.st.lock().unwrap().admission_err =
            Some(BotRuntimeCapabilityStoreError::Drift(BotCapabilityBindingDriftError {
                issues: vec![BotCapabilityDriftIssue {
                    group,
                    selection_id: None,
                    reason: "changed_or_removed".into(),
                }],
            }));
        expect_failure(app.admit(), BotRuntimeAuthorityFailure::ModelChanged, None);
    }
    let app = AppFixture::new(FixtureOpts::default());
    app.st.lock().unwrap().admission_err =
        Some(BotRuntimeCapabilityStoreError::Drift(BotCapabilityBindingDriftError {
            issues: vec![BotCapabilityDriftIssue {
                group: BotCapabilityDriftGroup::Skill,
                selection_id: None,
                reason: "changed_or_removed".into(),
            }],
        }));
    expect_failure(app.admit(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: model drift found before an effect keeps its specific classification
#[test]
fn model_drift_found_before_an_effect_keeps_its_specific_classification() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    app.st.lock().unwrap().revalidation_err =
        Some(BotRuntimeCapabilityStoreError::Drift(BotCapabilityBindingDriftError {
            issues: vec![BotCapabilityDriftIssue {
                group: BotCapabilityDriftGroup::Model,
                selection_id: None,
                reason: "changed_or_removed".into(),
            }],
        }));
    expect_failure(admitted.revalidate_before_effect(), BotRuntimeAuthorityFailure::ModelChanged, None);
}

/// ts: active narrowing and archive fail closed before the next effect
#[test]
fn active_narrowing_and_archive_fail_closed_before_the_next_effect() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    {
        let mut g = app.st.lock().unwrap();
        g.policy.revision = "bot-policy-2".into();
        g.policy.policy_epoch = 2;
        g.lease_valid.store(false, Ordering::SeqCst);
    }
    expect_failure(admitted.revalidate_before_effect(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: a concurrent narrowing that races policy reads is caught by the final lease fence
#[test]
fn a_concurrent_narrowing_that_races_policy_reads_is_caught_by_the_final_lease_fence() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = Arc::new(app.admit().unwrap());
    let reached = Arc::new((Mutex::new(false), Condvar::new()));
    let release_read = Arc::new((Mutex::new(false), Condvar::new()));
    let r_c = reached.clone();
    let rr_c = release_read.clone();
    app.st.lock().unwrap().policy_read_hook = Some(Arc::new(move || {
        *r_c.0.lock().unwrap() = true;
        r_c.1.notify_all();
        let mut g = rr_c.0.lock().unwrap();
        while !*g {
            g = rr_c.1.wait(g).unwrap();
        }
    }));

    let adm_c = admitted.clone();
    let handle = std::thread::spawn(move || adm_c.revalidate_before_effect());
    {
        let mut g = reached.0.lock().unwrap();
        while !*g {
            g = reached.1.wait(g).unwrap();
        }
    }
    app.st.lock().unwrap().lease_valid.store(false, Ordering::SeqCst);
    *release_read.0.lock().unwrap() = true;
    release_read.1.notify_all();
    expect_failure(handle.join().unwrap(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: managed-home replacement uses the immediate revalidation seam
#[test]
fn managed_home_replacement_uses_the_immediate_revalidation_seam() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    app.st.lock().unwrap().revalidate_home_err = Some("home replaced".into());
    expect_failure(admitted.revalidate_before_effect(), BotRuntimeAuthorityFailure::ManagedHomeChanged, None);
    assert_eq!(app.st.lock().unwrap().home_revalidations.load(Ordering::SeqCst), 1);
}

/// ts: release is idempotent and permanently closes effect admission
#[test]
fn release_is_idempotent_and_permanently_closes_effect_admission() {
    let app = AppFixture::new(FixtureOpts::default());
    let admitted = app.admit().unwrap();
    admitted.release();
    admitted.release();
    expect_failure(admitted.revalidate_before_effect(), BotRuntimeAuthorityFailure::CapabilityChanged, None);
}

/// ts: the exact authority has no catalog, stored binding, notice, or display-label projection
#[test]
fn the_exact_authority_has_no_catalog_stored_binding_notice_or_display_label_projection() {
    let app = AppFixture::new(FixtureOpts { custom_bot: true, ..Default::default() });
    let admitted = app.admit().unwrap();
    let serialized = serde_json::to_string(&admitted.authority).unwrap();
    for forbidden in ["resources", "binding", "notice", "Provider A", "MCP A", "Skill A", "Full Mac"] {
        assert!(!serialized.contains(forbidden), "{forbidden} leaked in {serialized}");
    }
}
