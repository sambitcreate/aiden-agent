//! port-of: main/services/bot-routine-models.test.ts

use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_execution_spending::{
    acknowledge_bot_unknown_cost, after_bot_spending_dispatch, before_bot_spending_dispatch, bot_unknown_cost_receipt,
};
use aiden_bot_runtime::durable_harness::{
    DurableHarness, DurableHarnessOptions, DurableModelProvider, DurableModelRequest, DurableRegistry,
    SqliteDurableStorage, SubmitInput,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::capability::bindings::{
    BindBotCustomSelectionInput, BindBotProviderModelInput, bind_bot_custom_selection, bind_bot_provider_model,
    create_bot_capability_opaque_id_mint,
};
use aiden_bots::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, build_bot_capability_catalog_snapshot_from_value,
};
use aiden_bots::capability::contracts::{
    BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use aiden_bots::capability::errors::BotCapabilityUnavailableError;
use aiden_bots::capability::shared::{BOT_FULL_ACCESS_NOTICE_VERSION, BotNoticeStatus, CapabilityError};
use aiden_bots::capability::state_checkpoint::{
    BotCapabilityInitialBootstrapDisposition, BotCapabilityStateCheckpointOptions,
    create_bot_capability_state_checkpoint,
};
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateBotPolicyInput};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_bots::peers::authority::{
    BotPeerDeliveryAuthority, BotPeerExecutionBinding, BotPeerInputOrigin, issue_bot_peer_input_origin,
};
use aiden_bots::routine_models::{
    BotCostApprovalFacts, BotExecutionModelChoice, BotProviderResponseFacts, BotRoutineClaimInput,
    BotRoutineInputOrigin, BotRoutineModelIdentity, BotRoutineModelPersistence, BotRoutineModelService,
    BotRoutineModelServiceOptions, SpendingDispatchInput, bot_execution_budget_owner,
};
use aiden_core::Clock;
use aiden_limits::dispatch_ledger::DispatchState;
use aiden_limits::spending_core::{ScopeKind, SpendingDocument};
use aiden_limits::spending_service::{SpendingPersistence, SpendingService, SpendingServiceDependencies};
use aiden_limits::zone::UTC;
use aiden_pi_ai::types::AssistantMessage;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::support::{faux_config, faux_text};

fn fp(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn next_uuid(counter: &AtomicUsize) -> String {
    let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
    format!("00000000-0000-4000-8000-{n:012x}")
}

struct MemAnchor(Arc<Mutex<Option<String>>>);
impl BotCapabilityRollbackAnchor for MemAnchor {
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
        let mut g = self.0.lock().unwrap();
        assert_eq!(g.as_deref(), expected);
        *g = Some(value.to_owned());
        Ok(())
    }
}

struct MemMarker(Arc<Mutex<Option<BotCapabilityBootstrapMarkerState>>>);
impl BotCapabilityBootstrapMarker for MemMarker {
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn store(
        &self,
        value: &BotCapabilityBootstrapMarkerState,
        expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError> {
        let mut g = self.0.lock().unwrap();
        assert_eq!(g.as_ref(), expected);
        *g = Some(value.clone());
        Ok(())
    }
}

struct FileSpendingPersistence {
    path: PathBuf,
}

impl SpendingPersistence for FileSpendingPersistence {
    fn load(&self) -> Result<Option<aiden_json::Value>, String> {
        if !self.path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&self.path).map_err(|e| e.to_string())?;
        let val = aiden_json::parse(&raw).map_err(|e| e.to_string())?;
        Ok(Some(val))
    }

    fn save(&self, document: &SpendingDocument) -> Result<(), String> {
        let raw = aiden_json::to_string(&document.to_value());
        fs::write(&self.path, raw).map_err(|e| e.to_string())
    }
}

struct FixedClock(Arc<AtomicI64>);
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.0.load(Ordering::SeqCst).max(0) as u64)
    }
}

fn new_real_spending(root: &std::path::Path, now: Arc<AtomicI64>) -> (SpendingService, PathBuf) {
    let path = root.join("spending.json");
    let service = SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(FileSpendingPersistence { path: path.clone() }),
        settings: Arc::new(|| Ok(None)),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(FixedClock(now)),
        zone: Arc::new(UTC),
        on_error: None,
    });
    (service, path)
}

fn read_routine_run_spend(spending_path: &std::path::Path, _bot_id: &str, run_id: &str) -> f64 {
    let Ok(raw) = fs::read_to_string(spending_path) else {
        return 0.0;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return 0.0;
    };
    doc.get("runs").and_then(|v| v.get(run_id)).and_then(Value::as_f64).unwrap_or(0.0)
}

fn read_bot_spend(spending: &SpendingService, bot_id: &str) -> f64 {
    spending
        .bot_month_spends()
        .unwrap()
        .bots
        .iter()
        .find(|b| b.bot_id == bot_id)
        .map(|b| b.spent_usd)
        .unwrap_or_else(|| spending.status(ScopeKind::Bot, bot_id).unwrap().map(|v| v.spent_usd).unwrap_or(0.0))
}

struct FixtureState {
    routine_present: bool,
    connection: String,
    default_available: bool,
    bot_incarnation: String,
    routine_incarnation: String,
    metadata_fails: bool,
    default_always_reasons: bool,
}

struct StorePersistence {
    store: Arc<BotCapabilityStore>,
}

impl BotRoutineModelPersistence for StorePersistence {
    fn read(&self) -> Result<Option<String>, String> {
        self.store.get_routine_models_state().map_err(|e| e.to_string())
    }
    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let assert_cb = || assert_current().map_err(CapabilityError::Unavailable);
        self.store.save_routine_models_state(previous, next, &assert_cb, is_current).map_err(|e| e.to_string())
    }
}

struct RuntimeFixture {
    _tmp: TempDir,
    root: PathBuf,
    anchor: Arc<Mutex<Option<String>>>,
    marker: Arc<Mutex<Option<BotCapabilityBootstrapMarkerState>>>,
    store: Arc<BotCapabilityStore>,
    service: BotRoutineModelService,
    st: Arc<Mutex<FixtureState>>,
    now: Arc<AtomicI64>,
    uuids: Arc<AtomicUsize>,
}

impl RuntimeFixture {
    fn new(default_always_reasons: bool) -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let anchor = Arc::new(Mutex::new(None));
        let marker = Arc::new(Mutex::new(None));
        let store = Arc::new(Self::open_store(&root, &anchor, &marker).unwrap());

        let st = Arc::new(Mutex::new(FixtureState {
            routine_present: true,
            connection: "one".into(),
            default_available: true,
            bot_incarnation: "bot-one".into(),
            routine_incarnation: "routine-one".into(),
            metadata_fails: false,
            default_always_reasons,
        }));
        let now = Arc::new(AtomicI64::new(1_767_225_600_000));
        let uuids = Arc::new(AtomicUsize::new(0));

        let initial = Self::build_snapshot(&st);
        let provider = &initial.catalog.providers[0];
        let d = provider.models.iter().find(|m| m.label == "Default D").unwrap();
        let provider_id = provider.id.clone();
        let model_d_id = d.id.clone();

        let custom = json!({
            "providerId": provider_id,
            "modelId": model_d_id,
            "fileScopeIds": [],
            "connectionIds": [],
            "skillIds": [],
            "otherCapabilityIds": [],
            "shellEnabled": false,
        });
        store
            .acknowledge_notice(
                "desktop",
                &json!({
                    "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                    "decision": "customize_first",
                    "confirmedForeground": true,
                }),
                None,
                false,
            )
            .unwrap();
        let binding = bind_bot_custom_selection(&BindBotCustomSelectionInput {
            selection: &custom,
            catalog_revision: &initial.catalog.revision,
            snapshot: &initial,
            retained_binding: None,
        })
        .unwrap();
        let access_val = json!({
            "accessMode": "custom",
            "catalogRevision": initial.catalog.revision,
            "custom": custom,
        });
        store
            .create_bot_policy(&StoreCreateBotPolicyInput {
                bot_id: "bot:one",
                catalog: &initial.catalog,
                access: &access_val,
                binding: Some(&binding),
                model_binding: None,
                vision_model_binding: None,
                assert_current: None,
            })
            .unwrap();

        let st_id = st.clone();
        let st_snap = st.clone();
        let st_meta = st.clone();
        let st_def = st.clone();
        let now_c = now.clone();
        let pid_def = provider_id.clone();
        let mid_d_def = model_d_id.clone();

        let service = BotRoutineModelService::new(BotRoutineModelServiceOptions {
            persistence: Arc::new(StorePersistence { store: store.clone() }),
            identity: Arc::new(move |bot_id, routine_id| {
                let g = st_id.lock().unwrap();
                if !matches!(bot_id, "bot:one" | "bot:two" | "bot:three")
                    || (routine_id.is_some() && (!g.routine_present || routine_id != Some("routine:one")))
                {
                    return Err("Unknown owner".into());
                }
                let b_inc = match bot_id {
                    "bot:one" => g.bot_incarnation.clone(),
                    "bot:two" => "bot-two".into(),
                    _ => "bot-three".into(),
                };
                Ok(BotRoutineModelIdentity {
                    bot_incarnation: b_inc,
                    routine_incarnation: routine_id.map(|_| g.routine_incarnation.clone()),
                })
            }),
            snapshot: Arc::new(move |_retained| Ok(Self::build_snapshot(&st_snap))),
            supported_thinking_levels: Arc::new(move |_provider, model_id| {
                let g = st_meta.lock().unwrap();
                if g.metadata_fails && model_id == "D" {
                    return Err("Saved model metadata is unavailable.".into());
                }
                if model_id == "A" {
                    Ok(vec!["off".into(), "minimal".into(), "low".into(), "medium".into(), "high".into()])
                } else if g.default_always_reasons {
                    Ok(vec!["low".into(), "medium".into(), "high".into()])
                } else {
                    Ok(vec!["off".into()])
                }
            }),
            default_choice: Arc::new(move |_bot_id| {
                let snap = Self::build_snapshot(&st_def);
                let binding = bind_bot_provider_model(&BindBotProviderModelInput {
                    provider_id: &pid_def,
                    model_id: &mid_d_def,
                    catalog_revision: &snap.catalog.revision,
                    snapshot: &snap,
                    require_images: Some(false),
                })
                .map_err(|e| e.to_string())?;
                Ok(BotExecutionModelChoice { binding, thinking_level: "off".into() })
            }),
            delivery_quiet: None,
            companion_choice: None,
            now: Some(Arc::new(move || now_c.load(Ordering::SeqCst))),
            changed: None,
        });

        Self { _tmp: tmp, root, anchor, marker, store, service, st, now, uuids }
    }

    fn open_store(
        root: &std::path::Path,
        anchor: &Arc<Mutex<Option<String>>>,
        marker: &Arc<Mutex<Option<BotCapabilityBootstrapMarkerState>>>,
    ) -> Result<BotCapabilityStore, String> {
        let r1 = root.to_path_buf();
        let r2 = root.to_path_buf();
        let r3 = root.to_path_buf();
        let key_store = BotCapabilityOpaqueKeyStore::at(r1);
        let checkpoint = create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
            root: Arc::new(move || Ok(r2.clone())),
            key_store,
            anchor: Arc::new(MemAnchor(anchor.clone())),
            bootstrap_marker: Arc::new(MemMarker(marker.clone())),
            inspect_initial_bootstrap: Arc::new(|| BotCapabilityInitialBootstrapDisposition::Clean),
            before_head_write: None,
            after_head_write: None,
        });
        let store =
            BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || r3.clone()).with_checkpoint(checkpoint));
        store.initialize().map_err(|e| e.to_string())?;
        Ok(store)
    }

    fn reopen(&self) -> Result<BotCapabilityStore, String> {
        Self::open_store(&self.root, &self.anchor, &self.marker)
    }

    fn build_snapshot(st: &Arc<Mutex<FixtureState>>) -> BotCapabilityCatalogSnapshot {
        let (conn, def_avail) = {
            let g = st.lock().unwrap();
            (g.connection.clone(), g.default_available)
        };
        let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
        let inv = json!({
            "providers": [{
                "sourceId": "proof",
                "label": "Proof",
                "available": true,
                "connectionFingerprint": fp(&conn),
                "models": [
                    { "sourceId": "A", "label": "Specialist A", "available": true, "modelFingerprint": fp("A") },
                    { "sourceId": "D", "label": "Default D", "available": def_avail, "modelFingerprint": fp("D") }
                ]
            }],
            "fileScopes": [
                { "sourceId": "full", "label": "Full Mac", "available": false, "kind": "full_mac", "scopeFingerprint": fp("full") },
                { "sourceId": "home", "label": "Bot folder", "available": false, "kind": "bot_home", "scopeFingerprint": fp("home") }
            ],
            "shell": { "available": false, "shellFingerprint": fp("shell") },
            "connections": [],
            "skills": [],
            "otherCapabilities": []
        });
        build_bot_capability_catalog_snapshot_from_value(&inv, BotNoticeStatus::Pending, &mint).unwrap()
    }
}

struct CountingModel {
    streams: Arc<AtomicUsize>,
}

impl DurableModelProvider for CountingModel {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.streams.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(faux_text("streamed answer")) })
    }
}

/// ts: a message refused before submission drops its claim, so the same request binds the repaired default; routine and submitted claims stay
#[tokio::test]
async fn a_message_refused_before_submission_drops_its_claim_so_the_same_request_binds_the_repaired_default_routine_and_submitted_claims_stay()
 {
    let f = RuntimeFixture::new(true);
    f.st.lock().unwrap().metadata_fails = true;

    let streams = Arc::new(AtomicUsize::new(0));
    let harness = DurableHarness::open(
        SqliteDurableStorage::open_memory().unwrap(),
        DurableHarnessOptions::new(Arc::new(CountingModel { streams: Arc::clone(&streams) }), DurableRegistry::new()),
    );
    let conv = harness.root(faux_config()).unwrap();

    // Pre-submission refusal drops the unsubmitted claim without running the provider.
    let first = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "phone-send".into(), ..Default::default() })
        .unwrap();
    assert_eq!(first.primary.thinking_level, "off");
    f.service.release_unsubmitted_claim("bot:one", "phone-send").unwrap();
    assert!(f.service.claim_by_request("bot:one", "phone-send").unwrap().is_none());
    assert_eq!(streams.load(Ordering::SeqCst), 0);

    // After metadata is readable again, same request binds the clamped default ("low") and runs.
    f.st.lock().unwrap().metadata_fails = false;
    let second = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "phone-send".into(), ..Default::default() })
        .unwrap();
    assert_eq!(second.primary.thinking_level, "low");
    let sub = conv.submit(SubmitInput::input("hello").with_request_id("phone-send")).await.unwrap();
    f.service.record_submission("bot:one", &second.id, &sub.record.id.to_string()).unwrap();
    assert_eq!(sub.wait().await.unwrap().status, "done");
    assert_eq!(streams.load(Ordering::SeqCst), 1);

    // Unsubmitted claim whose reply was lost is released by request_id.
    let _lost = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "lost-reply".into(), ..Default::default() })
        .unwrap();
    f.service.release_unsubmitted_claim("bot:one", "lost-reply").unwrap();
    assert!(f.service.claim_by_request("bot:one", "lost-reply").unwrap().is_none());

    // Routine claim is NEVER dropped by release_unsubmitted_claim.
    let origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        run_id: "event-run".into(),
        kind: "event".into(),
        model_authored_prompt: false,
    };
    let routine = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "event-run".into(),
                routine_origin: Some(origin),
                ..Default::default()
            },
        )
        .unwrap();
    f.service.release_unsubmitted_claim("bot:one", &routine.request_id).unwrap();
    assert_eq!(f.service.claim_by_request("bot:one", "event-run").unwrap(), Some(routine));

    // Submitted claim is NEVER dropped.
    let submitted = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "submitted-turn".into(), ..Default::default() })
        .unwrap();
    let sub2 = conv.submit(SubmitInput::input("submitted").with_request_id("submitted-turn")).await.unwrap();
    let sub2_id = sub2.record.id.to_string();
    f.service.record_submission("bot:one", &submitted.id, &sub2_id).unwrap();
    assert_eq!(sub2.wait().await.unwrap().status, "done");
    f.service.release_unsubmitted_claim("bot:one", &submitted.request_id).unwrap();
    assert_eq!(
        f.service.claim_by_request("bot:one", "submitted-turn").unwrap().and_then(|c| c.submission_id),
        Some(sub2_id)
    );
    harness.close().await.unwrap();
}

/// ts: full protected response capacity refuses fresh streams and deferred polls before provider effects
#[tokio::test]
async fn full_protected_response_capacity_refuses_fresh_streams_and_deferred_polls_before_provider_effects() {
    for deferred in [false, true] {
        let f = RuntimeFixture::new(false);
        let owner = f
            .service
            .claim("bot:one", &BotRoutineClaimInput { request_id: "seeded-existing-work".into(), ..Default::default() })
            .unwrap();
        let seed_facts = BotProviderResponseFacts {
            version: 1,
            bot_id: "bot:one".into(),
            claim_id: owner.id.clone(),
            request_id: owner.request_id.clone(),
            task_id: "12".into(),
            scope_id: next_uuid(&f.uuids),
            memo_key: format!("aiden.execution.response.{}", fp("seed")),
            dispatch_id: format!("aiden_bot_{}", fp("seed")),
            envelope_digest: fp("existing evidence"),
            response_digest: fp("existing response"),
        };
        let seed_dispatch = SpendingDispatchInput {
            dispatch_id: seed_facts.dispatch_id.clone(),
            owner: bot_execution_budget_owner(&owner),
            provider_id: "proof".into(),
            model_id: "D".into(),
            counts: false,
        };
        let fill = || {
            let prev = f.store.get_routine_models_state().unwrap().unwrap();
            let mut state: Value = serde_json::from_str(&prev).unwrap();
            let template = state["responseEvidence"][0].clone();
            let arr = state["responseEvidence"].as_array_mut().unwrap();
            for idx in arr.len()..4096 {
                let mut item = template.clone();
                item["observed"] = Value::Bool(false);
                item["facts"]["memoKey"] =
                    Value::String(format!("aiden.execution.response.{}", fp(&format!("reserved poll {idx}"))));
                item["facts"]["envelopeDigest"] = Value::String("0".repeat(64));
                item["facts"]["responseDigest"] = Value::String("0".repeat(64));
                arr.push(item);
            }
            let next = serde_json::to_string(&state).unwrap();
            f.store.save_routine_models_state(Some(&prev), &next, &|| Ok(()), &|| true).unwrap();
        };

        let streams = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let svc = f.service.clone();
        let next_facts = Arc::new(Mutex::new(seed_facts.clone()));
        let next_dispatch = Arc::new(Mutex::new(seed_dispatch.clone()));
        let registry = DurableRegistry::new();
        {
            let svc_c = svc.clone();
            let nf = Arc::clone(&next_facts);
            let nd = Arc::clone(&next_dispatch);
            registry.on_before_request(Arc::new(move |_conv, req, _entries| {
                let facts = nf.lock().unwrap().clone();
                let dispatch = nd.lock().unwrap().clone();
                let svc_inner = svc_c.clone();
                Box::pin(async move {
                    svc_inner.reserve_response_evidence(&facts.slot(), &dispatch)?;
                    Ok(req)
                })
            }));
        }
        let harness = DurableHarness::open(
            SqliteDurableStorage::open_memory().unwrap(),
            DurableHarnessOptions::new(Arc::new(CountingModel { streams: Arc::clone(&streams) }), registry),
        );
        let conv = harness.root(faux_config()).unwrap();

        if !deferred {
            f.service.reserve_response_evidence(&seed_facts.slot(), &seed_dispatch).unwrap();
            f.service.record_response_evidence(&seed_facts, &seed_dispatch, None).unwrap();
            fill();
            assert_eq!(f.service.response_evidence(&seed_facts).unwrap(), Some(seed_dispatch.clone()));
            let fresh_facts = BotProviderResponseFacts {
                memo_key: format!("aiden.execution.response.{}", fp("fresh-stream")),
                dispatch_id: format!("aiden_bot_{}", fp("fresh-stream")),
                ..seed_facts.clone()
            };
            *next_facts.lock().unwrap() = fresh_facts.clone();
            *next_dispatch.lock().unwrap() =
                SpendingDispatchInput { dispatch_id: fresh_facts.dispatch_id.clone(), ..seed_dispatch.clone() };
            let sub = conv.submit(SubmitInput::input("fresh").with_request_id("fresh-req")).await.unwrap();
            assert_eq!(sub.wait().await.unwrap().status, "unanswered");
        } else {
            let sub = conv.submit(SubmitInput::input("initial").with_request_id("init-req")).await.unwrap();
            assert_eq!(sub.wait().await.unwrap().status, "done");
            f.service.record_response_evidence(&seed_facts, &seed_dispatch, None).unwrap();
            fill();
            let poll_facts = BotProviderResponseFacts {
                memo_key: format!("aiden.execution.response.{}", fp("deferred-poll")),
                dispatch_id: format!("aiden_bot_{}", fp("deferred-poll")),
                ..seed_facts.clone()
            };
            let poll_dispatch =
                SpendingDispatchInput { dispatch_id: poll_facts.dispatch_id.clone(), ..seed_dispatch.clone() };
            if f.service.reserve_response_evidence(&poll_facts.slot(), &poll_dispatch).is_ok() {
                polls.fetch_add(1, Ordering::SeqCst);
            }
        }
        assert_eq!(streams.load(Ordering::SeqCst), if deferred { 1 } else { 0 });
        assert_eq!(polls.load(Ordering::SeqCst), 0);
        let stored: Value = serde_json::from_str(&f.store.get_routine_models_state().unwrap().unwrap()).unwrap();
        assert_eq!(stored["responseEvidence"].as_array().unwrap().len(), 4096);
        harness.close().await.unwrap();
    }
}

/// ts: retired delegated financial obligations remain exact, recoverable and incapable of restoring deleted execution authority
#[test]
fn retired_delegated_financial_obligations_remain_exact_recoverable_and_incapable_of_restoring_deleted_execution_authority()
 {
    for routine in [false, true] {
        let f = RuntimeFixture::new(false);
        let (spending, spending_path) = new_real_spending(&f.root, Arc::clone(&f.now));
        let request_id = if routine { "routine:one:root" } else { "person:root" };
        let root = f
            .service
            .claim(
                "bot:one",
                &BotRoutineClaimInput {
                    request_id: request_id.into(),
                    routine_origin: routine.then(|| BotRoutineInputOrigin {
                        version: 1,
                        bot_id: "bot:one".into(),
                        routine_id: "routine:one".into(),
                        run_id: request_id.into(),
                        kind: "manual".into(),
                        model_authored_prompt: false,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let peer_origin = issue_bot_peer_input_origin(BotPeerDeliveryAuthority {
            origin: BotPeerInputOrigin::new("exchange", "delivery", "request"),
            bot_id: "bot:two".into(),
            request_id: "child".into(),
            peer_name: "Root Bot".into(),
            assert_current: Arc::new(|| Ok(())),
            model_from: None,
            binding: BotPeerExecutionBinding {
                version: 1,
                exchange_id: "exchange".into(),
                delivery_id: "delivery".into(),
                root_id: "root".into(),
                pair_id: "pair".into(),
                pair_generation: 1,
                kind: "request".into(),
                sender_bot_id: "bot:one".into(),
                recipient_bot_id: "bot:two".into(),
                depth: 1,
                expires_at: 86_400_000,
                source_claim_id: root.id.clone(),
                source_request_id: root.request_id.clone(),
                branch_id: None,
                root: root.root.clone(),
                watch: None,
            },
        })
        .unwrap();
        let child = f
            .service
            .claim(
                "bot:two",
                &BotRoutineClaimInput {
                    request_id: "child".into(),
                    peer_origin: Some(peer_origin),
                    ..Default::default()
                },
            )
            .unwrap();
        let facts = BotProviderResponseFacts {
            version: 1,
            bot_id: child.bot_id.clone(),
            claim_id: child.id.clone(),
            request_id: child.request_id.clone(),
            task_id: "12".into(),
            scope_id: "scope".into(),
            memo_key: format!("aiden.execution.response.{}", fp("retired memo")),
            dispatch_id: format!("aiden_bot_{}", fp("retired-dispatch")),
            envelope_digest: fp("late envelope"),
            response_digest: fp("late response"),
        };
        let dispatch = SpendingDispatchInput {
            dispatch_id: facts.dispatch_id.clone(),
            owner: bot_execution_budget_owner(&child),
            provider_id: "proof".into(),
            model_id: "D".into(),
            counts: true,
        };
        f.service.reserve_response_evidence(&facts.slot(), &dispatch).unwrap();
        before_bot_spending_dispatch(&spending, &dispatch).unwrap();

        let child_person = f
            .service
            .claim(
                &child.bot_id,
                &BotRoutineClaimInput { request_id: "new-child-person-task".into(), ..Default::default() },
            )
            .unwrap();
        assert!(
            bot_unknown_cost_receipt(&spending, &child.bot_id, &child_person, "9", "scope", None)
                .unwrap_err()
                .contains("another owner or root budget")
        );
        let actual_owner_receipt =
            bot_unknown_cost_receipt(&spending, &child.bot_id, &child_person, "9", "scope", Some(&f.service))
                .unwrap()
                .unwrap();
        assert_eq!(actual_owner_receipt.0, dispatch.dispatch_id);
        assert!(f.service.response_cost_for_dispatch(&root, &dispatch).unwrap().is_none());
        assert!(
            bot_unknown_cost_receipt(&spending, &root.bot_id, &root, "7", "scope", Some(&f.service))
                .unwrap_err()
                .contains("another active Bot")
        );
        assert!(
            acknowledge_bot_unknown_cost(&spending, &root.bot_id, &root, &dispatch.dispatch_id, &f.service)
                .unwrap_err()
                .contains("another active Bot")
        );

        // Forget child Bot -> claims removed, responseEvidence retired
        f.service.forget_bot(&child.bot_id).unwrap();
        let stored: Value = serde_json::from_str(&f.store.get_routine_models_state().unwrap().unwrap()).unwrap();
        assert!(!stored["claims"].as_array().unwrap().iter().any(|r| r["botId"] == child.bot_id));
        assert_eq!(stored["responseEvidence"][0]["retired"], Value::Bool(true));
        assert!(stored["responseEvidence"][0].get("primary").is_none());
        assert!(stored["responseEvidence"][0].get("message").is_none());
        assert!(f.service.get_claim(&child.bot_id, &child.id, &child.request_id).is_err());
        assert!(f.service.grant(&child.bot_id, &child.id, &child.request_id).is_err());
        assert!(
            f.service
                .claim(
                    &child.bot_id,
                    &BotRoutineClaimInput { request_id: child.request_id.clone(), ..Default::default() }
                )
                .is_err()
        );

        // Root Bot can review retired obligation from a later task
        let later_root = f
            .service
            .claim(&root.bot_id, &BotRoutineClaimInput { request_id: "another-root".into(), ..Default::default() })
            .unwrap();
        assert_eq!(
            bot_unknown_cost_receipt(&spending, &root.bot_id, &later_root, "8", "scope", Some(&f.service))
                .unwrap()
                .unwrap()
                .0,
            dispatch.dispatch_id
        );

        // Unrelated Bot cannot review or acknowledge it
        let unrelated = f
            .service
            .claim("bot:three", &BotRoutineClaimInput { request_id: "different-root-bot".into(), ..Default::default() })
            .unwrap();
        assert!(f.service.retired_response_reservation(&unrelated, &dispatch).unwrap().is_none());
        assert!(
            acknowledge_bot_unknown_cost(&spending, &unrelated.bot_id, &unrelated, &dispatch.dispatch_id, &f.service)
                .unwrap_err()
                .contains("another active Bot")
        );

        // Forged bot_incarnation fails
        let mut forged_root = root.clone();
        forged_root.bot_incarnation = "forged-lifetime".into();
        assert!(
            bot_unknown_cost_receipt(&spending, &root.bot_id, &forged_root, "7", "scope", Some(&f.service))
                .unwrap_err()
                .contains("owner changed")
        );

        // Receipt is deterministic for same scope and differs for other scope
        let receipt =
            bot_unknown_cost_receipt(&spending, &root.bot_id, &root, "7", "scope", Some(&f.service)).unwrap().unwrap();
        assert_eq!(receipt.0, dispatch.dispatch_id);
        assert_eq!(
            bot_unknown_cost_receipt(&spending, &root.bot_id, &root, "7", "scope", Some(&f.service)).unwrap().unwrap(),
            receipt
        );
        assert_ne!(
            bot_unknown_cost_receipt(&spending, &root.bot_id, &root, "7", "other-scope", Some(&f.service))
                .unwrap()
                .unwrap()
                .1,
            receipt.1
        );

        acknowledge_bot_unknown_cost(&spending, &root.bot_id, &root, &dispatch.dispatch_id, &f.service).unwrap();
        assert_eq!(
            spending.dispatch_receipt(&dispatch.dispatch_id).unwrap().unwrap().state,
            DispatchState::AcknowledgedUnknown
        );

        // Old exact recovery cannot acknowledge another active request
        let next_d = SpendingDispatchInput {
            dispatch_id: format!("aiden_bot_{}", fp("new-live-root-dispatch")),
            owner: bot_execution_budget_owner(&root),
            ..dispatch.clone()
        };
        before_bot_spending_dispatch(&spending, &next_d).unwrap();
        acknowledge_bot_unknown_cost(&spending, &root.bot_id, &root, &dispatch.dispatch_id, &f.service).unwrap();
        assert_eq!(spending.dispatch_receipt(&next_d.dispatch_id).unwrap().unwrap().state, DispatchState::Pending);

        // Late observed cost can be recorded & reconciled idempotently without becoming peer terminal admission
        f.service.record_response_evidence(&facts, &dispatch, Some(0.6)).unwrap();
        assert!(
            !f.service.observed_response(&child.bot_id, &child.id, &facts.task_id, &facts.response_digest).unwrap()
        );
        let costs = f.service.response_costs(&child.bot_id, &facts.task_id, &facts.scope_id).unwrap();
        assert_eq!(costs.len(), 1);
        let orphan_cost = f.service.response_cost_for_dispatch(&root, &dispatch).unwrap().unwrap();
        assert_eq!(orphan_cost, costs[0]);
        assert!(f.service.response_cost_for_dispatch(&unrelated, &dispatch).unwrap().is_none());
        for _ in 0..2 {
            after_bot_spending_dispatch(&spending, &orphan_cost.dispatch, Some(orphan_cost.reported_cost_usd)).unwrap();
        }
        assert_eq!(spending.dispatch_receipt(&dispatch.dispatch_id).unwrap().unwrap().state, DispatchState::Recorded);
        assert!((read_bot_spend(&spending, &root.bot_id) - 0.6).abs() < 1e-9);
        assert!((read_bot_spend(&spending, &child.bot_id) - 0.6).abs() < 1e-9);
        if routine {
            assert!((read_routine_run_spend(&spending_path, &root.bot_id, request_id) - 0.6).abs() < 1e-9);
        } else {
            assert!((read_routine_run_spend(&spending_path, &root.bot_id, request_id)).abs() < 1e-9);
        }
        assert_eq!(spending.dispatch_receipt(&next_d.dispatch_id).unwrap().unwrap().state, DispatchState::Pending);

        // Cannot replace observed response or cost
        assert!(
            f.service
                .record_response_evidence(&facts, &dispatch, Some(0.2))
                .unwrap_err()
                .contains("cannot be replaced")
        );
        assert!(
            f.service
                .record_response_evidence(
                    &BotProviderResponseFacts { response_digest: fp("forged late result"), ..facts.clone() },
                    &dispatch,
                    Some(0.6),
                )
                .unwrap_err()
                .contains("cannot be replaced")
        );

        f.st.lock().unwrap().bot_incarnation = "bot-two".into();
        assert!(f.service.retired_response_reservation(&root, &dispatch).unwrap_err().contains("owner changed"));
    }
}

/// ts: known protected cost is bounded and authenticated independently of a missing SQL body, and old dispatch slots cannot be sent again
#[test]
fn known_protected_cost_is_bounded_and_authenticated_independently_of_a_missing_sql_body_and_old_dispatch_slots_cannot_be_sent_again()
 {
    let f = RuntimeFixture::new(false);
    let (spending, _spending_path) = new_real_spending(&f.root, Arc::clone(&f.now));
    let owner = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "known-source".into(), ..Default::default() })
        .unwrap();
    let facts = BotProviderResponseFacts {
        version: 1,
        bot_id: owner.bot_id.clone(),
        claim_id: owner.id.clone(),
        request_id: owner.request_id.clone(),
        task_id: "12".into(),
        scope_id: "scope".into(),
        memo_key: format!("aiden.execution.response.{}", fp("known memo")),
        dispatch_id: format!("aiden_bot_{}", fp("known-dispatch")),
        envelope_digest: fp("known envelope"),
        response_digest: fp("private result body"),
    };
    let dispatch = SpendingDispatchInput {
        dispatch_id: facts.dispatch_id.clone(),
        owner: bot_execution_budget_owner(&owner),
        provider_id: "proof".into(),
        model_id: "D".into(),
        counts: true,
    };
    f.service.reserve_response_evidence(&facts.slot(), &dispatch).unwrap();
    for invalid in [-1.0, f64::NAN, f64::INFINITY, 1e9 + 1.0] {
        assert!(
            f.service.record_response_evidence(&facts, &dispatch, Some(invalid)).unwrap_err().contains("reported cost")
        );
    }
    f.service.record_response_evidence(&facts, &dispatch, Some(0.25)).unwrap();
    assert!(f.service.reserve_response_evidence(&facts.slot(), &dispatch).unwrap_err().contains("already observed"));
    assert!(f.service.response_costs(&owner.bot_id, &facts.task_id, "other-scope").unwrap().is_empty());
    assert!(f.service.response_costs(&owner.bot_id, "13", &facts.scope_id).unwrap().is_empty());

    f.st.lock().unwrap().connection = "two".into();
    f.st.lock().unwrap().default_available = false;
    let costs = f.service.response_costs(&owner.bot_id, &facts.task_id, &facts.scope_id).unwrap();
    assert_eq!(costs.len(), 1);
    assert_eq!(costs[0].dispatch, dispatch);
    assert!((costs[0].reported_cost_usd - 0.25).abs() < 1e-9);

    // Tampered reportedCostUsd fails reopen
    let file = f.root.join("bot-capabilities.json");
    let saved = fs::read_to_string(&file).unwrap();
    let mut forged: Value = serde_json::from_str(&saved).unwrap();
    let mut state: Value = serde_json::from_str(forged["routineModels"].as_str().unwrap()).unwrap();
    state["responseEvidence"][0]["reportedCostUsd"] = json!(0);
    forged["routineModels"] = Value::String(serde_json::to_string(&state).unwrap());
    fs::write(&file, serde_json::to_string(&forged).unwrap()).unwrap();
    assert!(f.reopen().is_err());

    fs::write(&file, &saved).unwrap();
    f.reopen().unwrap();
    f.service.forget_bot(&owner.bot_id).unwrap();
    before_bot_spending_dispatch(&spending, &dispatch).unwrap();
    assert_eq!(f.service.response_evidence(&facts).unwrap(), Some(dispatch.clone()));
    after_bot_spending_dispatch(&spending, &dispatch, Some(0.25)).unwrap();
    assert!((read_bot_spend(&spending, &owner.bot_id) - 0.25).abs() < 1e-9);
}

/// ts: a live root Bot can review its retired delegate's exact cost after Dismiss and removal of the original routine
#[tokio::test]
async fn a_live_root_bot_can_review_its_retired_delegates_exact_cost_after_dismiss_and_removal_of_the_original_routine()
{
    for remove_routine in [false, true] {
        let f = RuntimeFixture::new(false);
        let (spending, spending_path) = new_real_spending(&f.root, Arc::clone(&f.now));
        let original_request = "original-root-task";
        let root_origin = remove_routine.then(|| BotRoutineInputOrigin {
            version: 1,
            bot_id: "bot:one".into(),
            routine_id: "routine:one".into(),
            run_id: original_request.into(),
            kind: "manual".into(),
            model_authored_prompt: false,
        });
        let root = f
            .service
            .claim(
                "bot:one",
                &BotRoutineClaimInput {
                    request_id: original_request.into(),
                    routine_origin: root_origin,
                    ..Default::default()
                },
            )
            .unwrap();
        let peer_origin = issue_bot_peer_input_origin(BotPeerDeliveryAuthority {
            origin: BotPeerInputOrigin::new("lifecycle-exchange", "lifecycle-delivery", "request"),
            bot_id: "bot:two".into(),
            request_id: "delegated-provider-task".into(),
            peer_name: "Root Bot".into(),
            assert_current: Arc::new(|| Ok(())),
            model_from: None,
            binding: BotPeerExecutionBinding {
                version: 1,
                exchange_id: "lifecycle-exchange".into(),
                delivery_id: "lifecycle-delivery".into(),
                root_id: "lifecycle-root".into(),
                pair_id: "lifecycle-pair".into(),
                pair_generation: 1,
                kind: "request".into(),
                sender_bot_id: root.bot_id.clone(),
                recipient_bot_id: "bot:two".into(),
                depth: 1,
                expires_at: 86_400_000,
                source_claim_id: root.id.clone(),
                source_request_id: root.request_id.clone(),
                branch_id: None,
                root: root.root.clone(),
                watch: None,
            },
        })
        .unwrap();
        let child = f
            .service
            .claim(
                "bot:two",
                &BotRoutineClaimInput {
                    request_id: "delegated-provider-task".into(),
                    peer_origin: Some(peer_origin),
                    ..Default::default()
                },
            )
            .unwrap();
        let facts = BotProviderResponseFacts {
            version: 1,
            bot_id: child.bot_id.clone(),
            claim_id: child.id.clone(),
            request_id: child.request_id.clone(),
            task_id: "123".into(),
            scope_id: "deleted-child-scope".into(),
            memo_key: format!("aiden.execution.response.{}", fp("lifecycle-child-memo")),
            dispatch_id: format!("aiden_bot_{}", fp("lifecycle-child-dispatch")),
            envelope_digest: fp("lifecycle-child-envelope"),
            response_digest: fp("late authentic delegated result"),
        };
        let original_dispatch = SpendingDispatchInput {
            dispatch_id: facts.dispatch_id.clone(),
            owner: bot_execution_budget_owner(&child),
            provider_id: "proof".into(),
            model_id: "D".into(),
            counts: true,
        };
        f.service.reserve_response_evidence(&facts.slot(), &original_dispatch).unwrap();
        before_bot_spending_dispatch(&spending, &original_dispatch).unwrap();

        // Retire delegate child
        f.service.forget_bot(&child.bot_id).unwrap();
        let old_receipt = bot_unknown_cost_receipt(&spending, &root.bot_id, &root, "1", "old-scope", Some(&f.service))
            .unwrap()
            .unwrap();

        // Real durable dismiss of original root task and optional removal of the routine
        let streams = Arc::new(AtomicUsize::new(0));
        let harness = DurableHarness::open(
            SqliteDurableStorage::open_memory().unwrap(),
            DurableHarnessOptions::new(
                Arc::new(CountingModel { streams: Arc::clone(&streams) }),
                DurableRegistry::new(),
            ),
        );
        let conv = harness.root(faux_config()).unwrap();
        let orig_sub = conv.submit(SubmitInput::input("orig").with_request_id(original_request)).await.unwrap();
        let orig_sub_id = orig_sub.record.id;
        let _ = orig_sub.wait().await.unwrap();
        conv.dismiss(orig_sub_id).unwrap();

        if remove_routine {
            f.st.lock().unwrap().routine_present = false;
            assert!(
                f.service
                    .grant(&root.bot_id, &root.id, &root.request_id)
                    .unwrap_err()
                    .to_string()
                    .contains("Unknown owner")
            );
        }

        // Fresh person task on root Bot can review the retired delegate's cost with a distinct receipt
        let fresh = f
            .service
            .claim(
                &root.bot_id,
                &BotRoutineClaimInput { request_id: "new-person-root-task".into(), ..Default::default() },
            )
            .unwrap();
        let fresh_receipt =
            bot_unknown_cost_receipt(&spending, &root.bot_id, &fresh, "2", "fresh-scope", Some(&f.service))
                .unwrap()
                .unwrap();
        assert_eq!(fresh_receipt.0, original_dispatch.dispatch_id);
        assert_ne!(fresh_receipt.1, old_receipt.1);

        // Fresh receipt approves and acknowledges through real SpendingService
        let fresh_approval = BotCostApprovalFacts {
            version: 1,
            bot_id: root.bot_id.clone(),
            source_claim_id: fresh.id.clone(),
            source_request_id: fresh.request_id.clone(),
            owner_claim_id: fresh.id.clone(),
            task_id: "2".into(),
            scope_id: "fresh-scope".into(),
            request_id: next_uuid(&f.uuids),
            submission_id: "2".into(),
            dispatch_id: fresh_receipt.0.clone(),
            cost_receipt_id: fresh_receipt.1.clone(),
            from_generation: 0,
            to_generation: 1,
        };
        let approval_id = f.service.approve_cost(&fresh_approval).unwrap();
        assert!(f.service.verify_cost_approval(&approval_id, &fresh_approval).unwrap());
        acknowledge_bot_unknown_cost(&spending, &root.bot_id, &fresh, &original_dispatch.dispatch_id, &f.service)
            .unwrap();
        assert_eq!(
            spending.dispatch_receipt(&original_dispatch.dispatch_id).unwrap().unwrap().state,
            DispatchState::AcknowledgedUnknown
        );

        // New person dispatch runs and costs 0.10
        let new_dispatch = SpendingDispatchInput {
            dispatch_id: format!("aiden_bot_{}", fp("new-person-dispatch")),
            owner: bot_execution_budget_owner(&fresh),
            provider_id: "proof".into(),
            model_id: "D".into(),
            counts: true,
        };
        before_bot_spending_dispatch(&spending, &new_dispatch).unwrap();
        after_bot_spending_dispatch(&spending, &new_dispatch, Some(0.1)).unwrap();

        // Late authentic delegated response arrives (0.25) and reconciles via fresh claim
        f.service.record_response_evidence(&facts, &original_dispatch, Some(0.25)).unwrap();
        let fresh_claim = f.service.claim_by_request(&root.bot_id, "new-person-root-task").unwrap().unwrap();
        let proof = f.service.response_cost_for_dispatch(&fresh_claim, &original_dispatch).unwrap().unwrap();
        after_bot_spending_dispatch(&spending, &proof.dispatch, Some(proof.reported_cost_usd)).unwrap();
        after_bot_spending_dispatch(&spending, &proof.dispatch, Some(proof.reported_cost_usd)).unwrap();
        assert!((read_bot_spend(&spending, &root.bot_id) - 0.35).abs() < 1e-9);
        assert!((read_bot_spend(&spending, &child.bot_id) - 0.25).abs() < 1e-9);
        if remove_routine {
            assert!((read_routine_run_spend(&spending_path, &root.bot_id, original_request) - 0.25).abs() < 1e-9);
        } else {
            assert!((read_routine_run_spend(&spending_path, &root.bot_id, original_request)).abs() < 1e-9);
        }
        assert!(f.service.grant(&child.bot_id, &child.id, &child.request_id).is_err());

        // Recreated root Bot cannot access previous incarnation's retired delegate reservation
        f.st.lock().unwrap().bot_incarnation = "bot-two".into();
        let recreated = f
            .service
            .claim(
                &root.bot_id,
                &BotRoutineClaimInput { request_id: "recreated-root-bot".into(), ..Default::default() },
            )
            .unwrap();
        assert!(f.service.retired_response_reservation(&recreated, &original_dispatch).unwrap().is_none());
        assert!(
            f.service
                .retired_response_reservation(&fresh_claim, &original_dispatch)
                .unwrap_err()
                .contains("owner changed")
        );
        harness.close().await.unwrap();
    }
}
