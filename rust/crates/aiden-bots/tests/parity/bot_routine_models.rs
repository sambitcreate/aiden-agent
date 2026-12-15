//! port-of: main/services/bot-routine-models.test.ts

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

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
use aiden_bots::capability::store::{
    BotCapabilityAdmitInput, BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateBotPolicyInput,
    StoreCreateChatPolicyInput,
};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_bots::managed_workspace::{BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution};
use aiden_bots::peers::authority::{
    BotPeerDeliveryAuthority, BotPeerExecutionBinding, BotPeerInputOrigin, issue_bot_peer_input_origin,
};
use aiden_bots::routine_models::{
    BOT_ROUTINE_THINKING_LEVELS, BotCostApprovalFacts, BotExecutionClaim, BotExecutionModelChoice,
    BotProviderResponseFacts, BotRoutineClaimInput, BotRoutineInputOrigin, BotRoutineModelChoice, BotRoutineModelError,
    BotRoutineModelGrant, BotRoutineModelIdentity, BotRoutineModelLifetime, BotRoutineModelPersistence,
    BotRoutineModelResult, BotRoutineModelSave, BotRoutineModelSelection, BotRoutineModelService,
    BotRoutineModelServiceOptions, SpendingDispatchInput, SpendingDispatchOwner, bot_execution_budget_owner,
    effective_bot_thinking_level, inspect_bot_routine_model_grant, parse_bot_routine_model_catalog,
    parse_bot_routine_model_result, parse_bot_routine_model_runs,
};
use aiden_bots::runtime_authority::{
    BotRuntimeAuthorityDependencies, BotRuntimeAuthorityFailure, BotRuntimeAuthorityResolver, BotRuntimeChatRecord,
};
use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLeaseRegistry;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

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

struct Barrier {
    state: Mutex<(bool, bool)>, // (entered, released)
    cv: Condvar,
}

impl Barrier {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new((false, false)), cv: Condvar::new() })
    }
    fn enter_and_wait(&self) {
        let mut g = self.state.lock().unwrap();
        g.0 = true;
        self.cv.notify_all();
        while !g.1 {
            g = self.cv.wait(g).unwrap();
        }
    }
    fn wait_entered(&self) {
        let mut g = self.state.lock().unwrap();
        while !g.0 {
            g = self.cv.wait(g).unwrap();
        }
    }
    fn release(&self) {
        let mut g = self.state.lock().unwrap();
        g.1 = true;
        self.cv.notify_all();
    }
}

struct FixtureState {
    quiet: bool,
    routine_present: bool,
    connection: String,
    default_available: bool,
    bot_incarnation: String,
    routine_incarnation: String,
    default_calls: usize,
    fail_after_publish: bool,
    metadata_fails: bool,
    default_always_reasons: bool,
    default_metadata_fails: bool,
    held_stage: Option<(String, Arc<Barrier>)>,
}

struct StorePersistence {
    store: Arc<BotCapabilityStore>,
    st: Arc<Mutex<FixtureState>>,
}

impl StorePersistence {
    fn pause_if(&self, stage: &str) {
        let barrier = {
            let mut g = self.st.lock().unwrap();
            if g.held_stage.as_ref().is_some_and(|(s, _)| s == stage) {
                g.held_stage.take().map(|(_, b)| b)
            } else {
                None
            }
        };
        if let Some(b) = barrier {
            b.enter_and_wait();
        }
    }
}

impl BotRoutineModelPersistence for StorePersistence {
    fn read(&self) -> Result<Option<String>, String> {
        self.pause_if("read");
        self.store.get_routine_models_state().map_err(|e| e.to_string())
    }
    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.pause_if("write");
        let assert_cb = || assert_current().map_err(CapabilityError::Unavailable);
        self.store.save_routine_models_state(previous, next, &assert_cb, is_current).map_err(|e| e.to_string())?;
        let lose = {
            let mut g = self.st.lock().unwrap();
            if g.fail_after_publish {
                g.fail_after_publish = false;
                true
            } else {
                false
            }
        };
        if lose {
            return Err("lost response after protected publication".into());
        }
        Ok(())
    }
}

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    anchor: Arc<Mutex<Option<String>>>,
    marker: Arc<Mutex<Option<BotCapabilityBootstrapMarkerState>>>,
    store: Arc<BotCapabilityStore>,
    service: BotRoutineModelService,
    st: Arc<Mutex<FixtureState>>,
    now: Arc<AtomicI64>,
    uuids: Arc<AtomicUsize>,
    provider_id: String,
    model_a_id: String,
    model_d_id: String,
}

impl Fixture {
    fn new(default_always_reasons: bool, default_metadata_fails: bool) -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let anchor = Arc::new(Mutex::new(None));
        let marker = Arc::new(Mutex::new(None));
        let store = Arc::new(Self::open_store(&root, &anchor, &marker).unwrap());

        let st = Arc::new(Mutex::new(FixtureState {
            quiet: false,
            routine_present: true,
            connection: "one".into(),
            default_available: true,
            bot_incarnation: "bot-one".into(),
            routine_incarnation: "routine-one".into(),
            default_calls: 0,
            fail_after_publish: false,
            metadata_fails: false,
            default_always_reasons,
            default_metadata_fails,
            held_stage: None,
        }));
        let now = Arc::new(AtomicI64::new(1_000));
        let uuids = Arc::new(AtomicUsize::new(0));

        let initial = Self::build_snapshot(&st);
        let provider = &initial.catalog.providers[0];
        let a = provider.models.iter().find(|m| m.label == "Specialist A").unwrap();
        let d = provider.models.iter().find(|m| m.label == "Default D").unwrap();
        let provider_id = provider.id.clone();
        let model_a_id = a.id.clone();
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
        let st_q = st.clone();
        let now_c = now.clone();
        let pid_def = provider_id.clone();
        let mid_d_def = model_d_id.clone();

        let service = BotRoutineModelService::new(BotRoutineModelServiceOptions {
            persistence: Arc::new(StorePersistence { store: store.clone(), st: st.clone() }),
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
                if (g.default_metadata_fails || g.metadata_fails) && model_id == "D" {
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
                {
                    let mut g = st_def.lock().unwrap();
                    g.default_calls += 1;
                    if !g.default_available {
                        return Err("default unavailable".into());
                    }
                }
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
            delivery_quiet: Some(Arc::new(move |_bot, _routine| Ok(st_q.lock().unwrap().quiet))),
            companion_choice: None,
            now: Some(Arc::new(move || now_c.load(Ordering::SeqCst))),
            changed: None,
        });

        Self { _tmp: tmp, root, anchor, marker, store, service, st, now, uuids, provider_id, model_a_id, model_d_id }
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

    fn snapshot(&self) -> BotCapabilityCatalogSnapshot {
        Self::build_snapshot(&self.st)
    }

    fn save_a(&self) -> BotRoutineModelResult {
        let rev = self.service.read("bot:one", "routine:one").unwrap().revision;
        let cat_rev = self.service.catalog("bot:one", "routine:one").unwrap().revision;
        self.service.save(
            &BotRoutineModelSave {
                bot_id: "bot:one".into(),
                routine_id: "routine:one".into(),
                mutation_id: next_uuid(&self.uuids),
                expected_revision: rev,
                catalog_revision: cat_rev,
                selection: BotRoutineModelSelection::Selected {
                    primary: BotRoutineModelChoice {
                        provider_id: self.provider_id.clone(),
                        model_id: self.model_a_id.clone(),
                        thinking_level: "high".into(),
                    },
                    fallback: None,
                },
            },
            &BotRoutineModelLifetime::default(),
        )
    }

    fn hold_next_persistence(&self, stage: &str) -> Arc<Barrier> {
        let b = Barrier::new();
        self.st.lock().unwrap().held_stage = Some((stage.to_owned(), b.clone()));
        b
    }
}

/// Minimal in-memory spending ledger matching `SpendingService` behavior for financial recovery tests.
struct SimpleSpending {
    dispatches: HashMap<String, (SpendingDispatchInput, String)>, // id -> (dispatch, state: pending|recorded|acknowledged_unknown)
    spent_bot: HashMap<String, f64>,
    spent_runs: HashMap<String, f64>,
}

impl SimpleSpending {
    fn new() -> Self {
        Self { dispatches: HashMap::new(), spent_bot: HashMap::new(), spent_runs: HashMap::new() }
    }

    fn before_dispatch(&mut self, d: SpendingDispatchInput) {
        self.dispatches.entry(d.dispatch_id.clone()).or_insert((d, "pending".into()));
    }

    fn pending_for(&self, owner: &SpendingDispatchOwner) -> Option<SpendingDispatchInput> {
        self.dispatches.values().find_map(|(d, st)| {
            if st == "pending"
                && (d.owner.id == owner.id
                    || d.owner.root_bot_id.as_deref() == Some(owner.id.as_str())
                    || (owner.routine_run_id.is_some() && d.owner.routine_run_id == owner.routine_run_id))
            {
                Some(d.clone())
            } else {
                None
            }
        })
    }

    fn record_known(&mut self, d: &SpendingDispatchInput, usd: f64) {
        let Some((stored, st)) = self.dispatches.get_mut(&d.dispatch_id) else {
            return;
        };
        if st == "recorded" {
            return;
        }
        *st = "recorded".into();
        if stored.counts {
            *self.spent_bot.entry(stored.owner.id.clone()).or_insert(0.0) += usd;
            if let Some(ref root_id) = stored.owner.root_bot_id
                && root_id != &stored.owner.id
            {
                *self.spent_bot.entry(root_id.clone()).or_insert(0.0) += usd;
            }
            if let Some(ref run_id) = stored.owner.routine_run_id {
                *self.spent_runs.entry(run_id.clone()).or_insert(0.0) += usd;
            }
        }
    }

    fn acknowledge_unknown(&mut self, dispatch_id: &str) -> bool {
        if let Some((_, st)) = self.dispatches.get_mut(dispatch_id)
            && st == "pending"
        {
            *st = "acknowledged_unknown".into();
            return true;
        }
        false
    }

    fn state_of(&self, dispatch_id: &str) -> Option<&str> {
        self.dispatches.get(dispatch_id).map(|(_, s)| s.as_str())
    }

    fn spent_for(&self, bot_id: &str) -> f64 {
        self.spent_bot.get(bot_id).copied().unwrap_or(0.0)
    }

    fn unknown_cost_receipt(
        &self,
        bot_id: &str,
        claim: &BotExecutionClaim,
        submission_id: &str,
        scope_id: &str,
        svc: Option<&BotRoutineModelService>,
    ) -> Result<Option<(String, String)>, String> {
        let owner = bot_execution_budget_owner(claim);
        let Some(pending) = self.pending_for(&owner) else {
            return Ok(None);
        };
        let mut proof_digest = String::new();
        if pending.owner.id != bot_id {
            let Some(s) = svc else {
                return Err("This pending cost belongs to another active Bot.".into());
            };
            let Some(retired) = s.retired_response_reservation(claim, &pending)? else {
                return Err("This pending cost belongs to another active Bot.".into());
            };
            proof_digest = retired;
        } else if pending.owner.root_bot_id != owner.root_bot_id || pending.owner.routine_run_id != owner.routine_run_id
        {
            let Some(s) = svc else {
                return Err("This pending cost belongs to another owner or root budget.".into());
            };
            let Some(owned) = s.owned_response_reservation(claim, &pending)? else {
                return Err("This pending cost belongs to another owner or root budget.".into());
            };
            proof_digest = owned;
        }
        let receipt_id = format!(
            "cost_{}",
            fp(&format!("{bot_id}:{}:{submission_id}:{scope_id}:{proof_digest}", pending.dispatch_id))
        );
        Ok(Some((pending.dispatch_id, receipt_id)))
    }

    fn ack_with_authority(
        &mut self,
        bot_id: &str,
        claim: &BotExecutionClaim,
        expected_dispatch_id: &str,
        svc: &BotRoutineModelService,
    ) -> Result<Option<String>, String> {
        let Some((pending, st)) = self.dispatches.get(expected_dispatch_id).cloned() else {
            return Ok(None);
        };
        if st != "pending" {
            return Ok(None);
        }
        if pending.owner.id != bot_id && svc.retired_response_reservation(claim, &pending)?.is_none() {
            return Err("This pending cost belongs to another active Bot.".into());
        }
        self.acknowledge_unknown(expected_dispatch_id);
        Ok(Some(expected_dispatch_id.to_owned()))
    }
}

/// ts: a prepared choice refuses model, thinking and fallback drift while credential repair and existing ownership retain their routes
#[test]
fn a_prepared_choice_refuses_model_thinking_and_fallback_drift_while_credential_repair_and_existing_ownership_retain_their_routes()
 {
    let f = Fixture::new(false, false);
    let origin = |id: &str| BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        run_id: id.into(),
        kind: "event".into(),
    };
    let inherited = f.service.prepare_routine_claim("bot:one", "routine:one").unwrap();
    f.st.lock().unwrap().connection = "two".into();
    let repaired = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "credential-repair".into(),
                routine_origin: Some(origin("credential-repair")),
                expected_choice_hash: Some(inherited),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(repaired.primary.binding.source_model_id, "D");
    assert_eq!(repaired.primary.binding.connection_fingerprint, fp("two"));

    assert!(f.save_a().is_ok());
    let selected = f.service.prepare_routine_claim("bot:one", "routine:one").unwrap();
    let frozen = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "already-owned".into(),
                routine_origin: Some(origin("already-owned")),
                expected_choice_hash: Some(selected.clone()),
                ..Default::default()
            },
        )
        .unwrap();

    let selections = vec![
        BotRoutineModelSelection::Inherit,
        BotRoutineModelSelection::Selected {
            primary: BotRoutineModelChoice {
                provider_id: f.provider_id.clone(),
                model_id: f.model_a_id.clone(),
                thinking_level: "off".into(),
            },
            fallback: None,
        },
        BotRoutineModelSelection::Selected {
            primary: BotRoutineModelChoice {
                provider_id: f.provider_id.clone(),
                model_id: f.model_a_id.clone(),
                thinking_level: "high".into(),
            },
            fallback: Some(BotRoutineModelChoice {
                provider_id: f.provider_id.clone(),
                model_id: f.model_d_id.clone(),
                thinking_level: "off".into(),
            }),
        },
    ];
    for sel in selections {
        let rev = f.service.read("bot:one", "routine:one").unwrap().revision;
        let cat_rev = f.service.catalog("bot:one", "routine:one").unwrap().revision;
        let saved = f.service.save(
            &BotRoutineModelSave {
                bot_id: "bot:one".into(),
                routine_id: "routine:one".into(),
                mutation_id: next_uuid(&f.uuids),
                expected_revision: rev,
                catalog_revision: cat_rev,
                selection: sel,
            },
            &BotRoutineModelLifetime::default(),
        );
        assert!(saved.is_ok());
        let err = f
            .service
            .claim(
                "bot:one",
                &BotRoutineClaimInput {
                    request_id: "not-owned".into(),
                    routine_origin: Some(origin("not-owned")),
                    expected_choice_hash: Some(selected.clone()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(err, BotRoutineModelError::PreparationChanged);
        assert!(f.service.claim_by_request("bot:one", "not-owned").unwrap().is_none());
        let replayed = f
            .service
            .claim(
                "bot:one",
                &BotRoutineClaimInput {
                    request_id: "already-owned".into(),
                    routine_origin: Some(origin("already-owned")),
                    expected_choice_hash: Some(selected.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(replayed, frozen);
    }
}

/// ts: an inherited Bot default on a model that cannot turn thinking off runs at its lowest supported level
#[test]
fn an_inherited_bot_default_on_a_model_that_cannot_turn_thinking_off_runs_at_its_lowest_supported_level() {
    let f = Fixture::new(true, false);
    let chat = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "plain-chat".into(), ..Default::default() })
        .unwrap();
    assert_eq!(chat.primary.binding.source_model_id, "D");
    assert_eq!(chat.primary.thinking_level, "low");

    let origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        run_id: "inherited-run".into(),
        kind: "event".into(),
    };
    let prepared = f.service.prepare_routine_claim("bot:one", "routine:one").unwrap();
    let routine = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "inherited-run".into(),
                routine_origin: Some(origin),
                expected_choice_hash: Some(prepared),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(routine.primary.thinking_level, "low");

    let plain = Fixture::new(false, false);
    assert_eq!(
        plain
            .service
            .claim("bot:one", &BotRoutineClaimInput { request_id: "plain-chat".into(), ..Default::default() })
            .unwrap()
            .primary
            .thinking_level,
        "off"
    );

    let unreadable = Fixture::new(false, true);
    assert_eq!(
        unreadable
            .service
            .claim("bot:one", &BotRoutineClaimInput { request_id: "plain-chat".into(), ..Default::default() })
            .unwrap()
            .primary
            .thinking_level,
        "off"
    );
}

/// ts: the Bot settings show the same thinking level the host runs for every supported set and request
#[test]
fn the_bot_settings_show_the_same_thinking_level_the_host_runs_for_every_supported_set_and_request() {
    let total = 1usize << BOT_ROUTINE_THINKING_LEVELS.len();
    for mask in 1..total {
        let wanted: Vec<&str> = BOT_ROUTINE_THINKING_LEVELS
            .iter()
            .enumerate()
            .filter_map(|(i, &lvl)| if (mask & (1 << i)) != 0 { Some(lvl) } else { None })
            .collect();
        for &requested in &BOT_ROUTINE_THINKING_LEVELS {
            let eff = effective_bot_thinking_level(&wanted, requested).unwrap();
            // Host clamp: exact if present, else next higher supported, else nearest lower.
            let expected = if wanted.contains(&requested) {
                requested
            } else {
                let idx = BOT_ROUTINE_THINKING_LEVELS.iter().position(|&l| l == requested).unwrap();
                BOT_ROUTINE_THINKING_LEVELS[idx + 1..]
                    .iter()
                    .copied()
                    .find(|l| wanted.contains(l))
                    .or_else(|| BOT_ROUTINE_THINKING_LEVELS[..idx].iter().rev().copied().find(|l| wanted.contains(l)))
                    .unwrap()
            };
            assert_eq!(eff, expected, "{wanted:?} asked {requested}");
        }
    }
    assert_eq!(effective_bot_thinking_level(&[], "high"), None);
}

/// ts: a message refused before submission drops its claim, so the same request binds the repaired default; routine and submitted claims stay
#[test]
fn a_message_refused_before_submission_drops_its_claim_so_the_same_request_binds_the_repaired_default_routine_and_submitted_claims_stay()
 {
    let f = Fixture::new(true, false);
    f.st.lock().unwrap().metadata_fails = true;

    // Pre-submission refusal drops the unsubmitted claim
    let first = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "phone-send".into(), ..Default::default() })
        .unwrap();
    assert_eq!(first.primary.thinking_level, "off");
    // Resolution refuses "off" on an always-reasoning model, so caller releases unsubmitted claim.
    f.service.release_unsubmitted_claim("bot:one", "phone-send").unwrap();
    assert!(f.service.claim_by_request("bot:one", "phone-send").unwrap().is_none());

    // After metadata is readable again, same request binds the clamped default ("low")
    f.st.lock().unwrap().metadata_fails = false;
    let second = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "phone-send".into(), ..Default::default() })
        .unwrap();
    assert_eq!(second.primary.thinking_level, "low");

    // Claim saved before reply was lost is also released by request_id
    let _lost = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "lost-reply".into(), ..Default::default() })
        .unwrap();
    f.service.release_unsubmitted_claim("bot:one", "lost-reply").unwrap();
    assert!(f.service.claim_by_request("bot:one", "lost-reply").unwrap().is_none());

    // Routine claim is NEVER dropped by release_unsubmitted_claim
    let origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        run_id: "event-run".into(),
        kind: "event".into(),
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

    // Submitted claim is NEVER dropped
    let submitted = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "submitted-turn".into(), ..Default::default() })
        .unwrap();
    f.service.record_submission("bot:one", &submitted.id, "7").unwrap();
    f.service.release_unsubmitted_claim("bot:one", &submitted.request_id).unwrap();
    assert_eq!(
        f.service.claim_by_request("bot:one", "submitted-turn").unwrap().and_then(|c| c.submission_id),
        Some("7".into())
    );
}

/// ts: explicit routine grant admits its model while Custom default stays unavailable and unchanged; forged/cross-owner/recreated grants fail
#[test]
fn explicit_routine_grant_admits_its_model_while_custom_default_stays_unavailable_and_unchanged_forged_cross_owner_recreated_grants_fail()
 {
    let f = Fixture::new(false, false);
    assert!(f.save_a().is_ok());
    f.st.lock().unwrap().default_available = false;

    let claim = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:fire".into(),
                routine_origin: Some(BotRoutineInputOrigin {
                    version: 1,
                    bot_id: "bot:one".into(),
                    routine_id: "routine:one".into(),
                    run_id: "routine:one:fire".into(),
                    kind: "manual".into(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(f.st.lock().unwrap().default_calls, 0);

    let token = f.service.grant("bot:one", &claim.id, &claim.request_id).unwrap();
    let proof = inspect_bot_routine_model_grant(&token).unwrap();
    assert_eq!(proof.binding.source_model_id, "A");

    let admit = |bot_id: &str, grant: Option<&BotRoutineModelGrant>| {
        f.store.admit(&BotCapabilityAdmitInput {
            audience_id: "desktop",
            bot_id,
            chat_id: None,
            snapshot: Some(&f.snapshot()),
            skills_enabled: None,
            routine_model_grant: grant,
        })
    };
    // The grant admits A while the Custom default (D) stays saved and unavailable.
    let admitted = admit("bot:one", Some(&token)).unwrap();
    assert_eq!(admitted.model_authority.unwrap().binding.source_model_id, "A");
    assert_eq!(f.store.get_bot_binding("bot:one").unwrap().unwrap().provider.source_model_id, "D");
    admitted.lease.release();
    assert!(admit("bot:one", None).is_err());

    let forged = BotRoutineModelGrant::forged_for_test(&claim.id);
    assert!(inspect_bot_routine_model_grant(&forged).err().unwrap().contains("not issued"));
    assert!(admit("bot:one", Some(&forged)).is_err());
    assert!(admit("bot:other", Some(&token)).is_err());

    // Recreated routine invalidates grant
    f.st.lock().unwrap().routine_incarnation = "routine-two".into();
    let err = f.service.grant("bot:one", &claim.id, &claim.request_id).unwrap_err();
    assert!(err.to_string().contains("owner changed"), "{err}");
}

/// Rust-only: a routine runs on its granted model through the real store, and a changed chat or routine ends it.
#[test]
fn runtime_authority_admits_a_granted_routine_model_through_the_real_store() {
    let f = Fixture::new(false, false);
    assert!(f.save_a().is_ok());
    f.store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat:one",
            bot_id: "bot:one",
            expected_bot_policy_revision: &f.store.get_bot_policy("bot:one").unwrap().revision,
            catalog: &f.snapshot().catalog,
            custom: None,
            assert_current: None,
        })
        .unwrap();
    f.st.lock().unwrap().default_available = false;
    let run = |request: &str| {
        let claim = f
            .service
            .claim(
                "bot:one",
                &BotRoutineClaimInput {
                    request_id: request.into(),
                    routine_origin: Some(BotRoutineInputOrigin {
                        version: 1,
                        bot_id: "bot:one".into(),
                        routine_id: "routine:one".into(),
                        run_id: request.into(),
                        kind: "manual".into(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        f.service.grant("bot:one", &claim.id, &claim.request_id).unwrap()
    };
    let grant = run("routine:one:runtime");

    let chat_model = Arc::new(Mutex::new("D".to_owned()));
    let retained = Arc::new(Mutex::new(Vec::new()));
    let (chat_c, retained_c, st_c) = (chat_model.clone(), retained.clone(), f.st.clone());
    let home = BotManagedWorkspaceResolution {
        bot_id: "bot:one".into(),
        workspace_id: "11111111-1111-4111-8111-111111111111".into(),
        created_at: 1,
        home_path: "/private/aiden/bots/home-one".into(),
        incarnation: BotManagedWorkspaceIncarnation { device: "1".into(), inode: "2".into() },
    };
    let home_c = home.clone();
    let resolver = BotRuntimeAuthorityResolver::new(BotRuntimeAuthorityDependencies {
        get_bot: Arc::new(|id| {
            Ok(Some(
                serde_json::from_value(json!({
                    "id": id, "revision": "r", "name": "Bot", "instructions": "Help.",
                    "avatar": { "version": 1, "shape": "wisp", "color": "lilac" }, "createdAt": 1, "updatedAt": 1,
                }))
                .unwrap(),
            ))
        }),
        get_chat: Arc::new(move |id| {
            Ok(Some(BotRuntimeChatRecord {
                id: id.into(),
                bot_id: Some("bot:one".into()),
                workspace_id: None,
                provider_id: "proof".into(),
                model: chat_c.lock().unwrap().clone(),
            }))
        }),
        capability_store: f.store.clone(),
        snapshot_for_runtime: Arc::new(move |input| {
            *retained_c.lock().unwrap() = input.retained_providers;
            Ok(Fixture::build_snapshot(&st_c))
        }),
        resolve_managed_workspace: Arc::new(move |_| Ok(home.clone())),
        revalidate_managed_workspace: Arc::new(move |_| Ok(home_c.clone())),
        inventory_leases: Some(Arc::new(BotRuntimeInventoryLeaseRegistry::new())),
        skills_enabled: None,
        notice_required_message: None,
    });
    let admit =
        |grant: Option<&BotRoutineModelGrant>| resolver.admit_with_grant("desktop", "bot:one", "chat:one", grant);
    let failure = |grant: Option<&BotRoutineModelGrant>| admit(grant).err().unwrap().classification;

    // The Bot's own model is gone, which the saved store reports as a model change.
    assert_eq!(failure(None), BotRuntimeAuthorityFailure::ModelChanged);
    let forged = BotRoutineModelGrant::forged_for_test("claim");
    assert_eq!(failure(Some(&forged)), BotRuntimeAuthorityFailure::AccessUnavailable);

    let admitted = admit(Some(&grant)).unwrap();
    assert_eq!(admitted.authority.provider.source_model_id, "A");
    assert!(retained.lock().unwrap().iter().any(|provider| provider.source_model_id == "A"));
    admitted.revalidate_before_effect().unwrap();

    // The chat's own model moved: the grant no longer covers this turn.
    *chat_model.lock().unwrap() = "A".into();
    let error = admitted.revalidate_before_effect().unwrap_err();
    assert_eq!(error.classification, BotRuntimeAuthorityFailure::CapabilityChanged);

    // Narrowed access aborts the signal at once.
    let admitted = admit(Some(&grant)).unwrap();
    assert!(!admitted.signal.aborted());
    f.store.invalidate_bot_authority("bot:one").unwrap();
    assert!(admitted.signal.aborted());

    // A recreated routine ends a grant that was already admitted.
    let admitted = admit(Some(&grant)).unwrap();
    f.st.lock().unwrap().routine_incarnation = "routine-two".into();
    let error = admitted.revalidate_before_effect().unwrap_err();
    assert_eq!(error.classification, BotRuntimeAuthorityFailure::CapabilityChanged);
    assert_eq!(failure(Some(&grant)), BotRuntimeAuthorityFailure::AccessUnavailable);
}

/// ts: claimed choices survive future settings edits, receipt replay returns current settings, and unknown publication is positively identifiable
#[test]
fn claimed_choices_survive_future_settings_edits_receipt_replay_returns_current_settings_and_unknown_publication_is_positively_identifiable()
 {
    let f = Fixture::new(false, false);
    assert!(f.save_a().is_ok());

    let origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        run_id: "routine:one:original".into(),
        kind: "scheduled".into(),
    };
    let original = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: origin.run_id.clone(),
                routine_origin: Some(origin.clone()),
                scheduled_for: Some(500),
                timezone: Some("America/New_York".into()),
                ..Default::default()
            },
        )
        .unwrap();

    let first = f.service.read("bot:one", "routine:one").unwrap();
    let cmd = BotRoutineModelSave {
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        mutation_id: next_uuid(&f.uuids),
        expected_revision: first.revision,
        catalog_revision: f.service.catalog("bot:one", "routine:one").unwrap().revision,
        selection: BotRoutineModelSelection::Inherit,
    };
    f.st.lock().unwrap().fail_after_publish = true;
    let unknown = f.service.save(&cmd, &BotRoutineModelLifetime::default());
    assert!(!unknown.is_ok());
    assert_eq!(unknown.code(), Some("unavailable"));
    assert_eq!(
        f.service.read("bot:one", "routine:one").unwrap().last_mutation_id.as_deref(),
        Some(cmd.mutation_id.as_str())
    );

    // Catch-up of same run_id keeps A
    let catch_up = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: origin.run_id.clone(),
                routine_origin: Some(BotRoutineInputOrigin { kind: "catch_up".into(), ..origin.clone() }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(catch_up.primary.binding.source_model_id, "A");

    // Retry keeps A and root
    let retry = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:retry".into(),
                retry_of: Some(origin.run_id.clone()),
                routine_origin: Some(BotRoutineInputOrigin {
                    run_id: "routine:one:retry".into(),
                    kind: "retry".into(),
                    ..origin.clone()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(retry.primary.binding.source_model_id, "A");
    assert_eq!(retry.root, original.root);

    // Add a fallback to settings; a retry of original cannot acquire the newly configured fallback
    let rev = f.service.read("bot:one", "routine:one").unwrap().revision;
    let cat_rev = f.service.catalog("bot:one", "routine:one").unwrap().revision;
    assert!(
        f.service
            .save(
                &BotRoutineModelSave {
                    bot_id: "bot:one".into(),
                    routine_id: "routine:one".into(),
                    mutation_id: next_uuid(&f.uuids),
                    expected_revision: rev,
                    catalog_revision: cat_rev,
                    selection: BotRoutineModelSelection::Selected {
                        primary: BotRoutineModelChoice {
                            provider_id: f.provider_id.clone(),
                            model_id: f.model_a_id.clone(),
                            thinking_level: "high".into(),
                        },
                        fallback: Some(BotRoutineModelChoice {
                            provider_id: f.provider_id.clone(),
                            model_id: f.model_d_id.clone(),
                            thinking_level: "off".into(),
                        }),
                    },
                },
                &BotRoutineModelLifetime::default(),
            )
            .is_ok()
    );
    let later_retry = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:retry-later".into(),
                retry_of: Some(origin.run_id.clone()),
                routine_origin: Some(BotRoutineInputOrigin {
                    run_id: "routine:one:retry-later".into(),
                    kind: "retry".into(),
                    ..origin.clone()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(later_retry.fallback.is_none());

    f.now.fetch_add(1, Ordering::SeqCst);
    assert!(f.save_a().is_ok());

    // Replaying `cmd` returns current settings ("selected") with replayed=true
    let replay = parse_bot_routine_model_result(&f.service.save(&cmd, &BotRoutineModelLifetime::default())).unwrap();
    match replay {
        BotRoutineModelResult::Ok { replayed, settings, .. } => {
            assert!(replayed);
            assert!(matches!(settings.selection, BotRoutineModelSelection::Selected { .. }));
        }
        other => panic!("expected ok replay, got {other:?}"),
    }

    let runs = parse_bot_routine_model_runs(&f.service.read_runs("bot:one", "routine:one").unwrap()).unwrap();
    assert_eq!(runs.len(), 3);
    assert_eq!(
        runs.iter().find(|r| r.run_id == origin.run_id).and_then(|r| r.timezone.as_deref()),
        Some("America/New_York")
    );
    assert_eq!(runs[0].model.chosen_model_label, "Specialist A");
}

/// ts: protected grant edits, rollback and lost storage cannot mint access or silently inherit the default
#[test]
fn protected_grant_edits_rollback_and_lost_storage_cannot_mint_access_or_silently_inherit_the_default() {
    let f = Fixture::new(false, false);
    let file = f.root.join("bot-capabilities.json");
    let before = fs::read_to_string(&file).unwrap();
    assert!(f.save_a().is_ok());
    let accepted = fs::read_to_string(&file).unwrap();

    // Tampered routineModels fails checkpoint verification on reopen
    let mut altered: Value = serde_json::from_str(&accepted).unwrap();
    let rm_str = altered["routineModels"].as_str().unwrap().replace("Specialist A", "Forged grant");
    altered["routineModels"] = Value::String(rm_str);
    fs::write(&file, serde_json::to_string(&altered).unwrap()).unwrap();
    assert!(f.reopen().is_err());

    // Rollback to `before` fails rollback anchor check
    fs::write(&file, &before).unwrap();
    assert!(f.reopen().is_err());

    // Restoring `accepted` succeeds
    fs::write(&file, &accepted).unwrap();
    let restored = f.reopen().unwrap();
    assert!(restored.get_routine_models_state().unwrap().is_some());

    // Deleting storage fails closed
    fs::remove_file(&file).unwrap();
    assert!(f.reopen().is_err());
}

/// ts: model-only catalog and credential drift preserve exact host-issued authority
#[test]
fn model_only_catalog_and_credential_drift_preserve_exact_host_issued_authority() {
    let f = Fixture::new(false, false);
    let cat = parse_bot_routine_model_catalog(&f.service.catalog("bot:one", "routine:one").unwrap()).unwrap();
    let model_a = cat.providers[0].models.iter().find(|m| m.id == f.model_a_id).unwrap();
    assert_eq!(model_a.thinking_levels, vec!["off", "minimal", "low", "medium", "high"]);

    assert!(f.save_a().is_ok());
    let claim = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:manual".into(),
                routine_origin: Some(BotRoutineInputOrigin {
                    version: 1,
                    bot_id: "bot:one".into(),
                    routine_id: "routine:one".into(),
                    run_id: "routine:one:manual".into(),
                    kind: "manual".into(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let grant = f.service.grant("bot:one", &claim.id, &claim.request_id).unwrap();
    f.st.lock().unwrap().connection = "two".into();
    assert!(inspect_bot_routine_model_grant(&grant).unwrap().assert_current().is_err());
    assert!(f.service.grant("bot:one", &claim.id, &claim.request_id).is_err());
}

/// ts: cost approval authority is sealed against task/receipt retargeting, profile edits and Bot recreation
#[test]
fn cost_approval_authority_is_sealed_against_task_receipt_retargeting_profile_edits_and_bot_recreation() {
    let f = Fixture::new(false, false);
    assert!(f.save_a().is_ok());
    let source = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "person-source".into(), ..Default::default() })
        .unwrap();
    let owner = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:fire".into(),
                routine_origin: Some(BotRoutineInputOrigin {
                    version: 1,
                    bot_id: "bot:one".into(),
                    routine_id: "routine:one".into(),
                    run_id: "routine:one:fire".into(),
                    kind: "manual".into(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let facts = BotCostApprovalFacts {
        version: 1,
        bot_id: "bot:one".into(),
        source_claim_id: source.id.clone(),
        source_request_id: source.request_id.clone(),
        owner_claim_id: owner.id.clone(),
        task_id: "12".into(),
        scope_id: next_uuid(&f.uuids),
        request_id: next_uuid(&f.uuids),
        submission_id: "7".into(),
        dispatch_id: format!("aiden_bot_{}", fp("dispatch")),
        cost_receipt_id: format!("cost_{}", fp("cost")),
        from_generation: 0,
        to_generation: 1,
    };
    let id = f.service.approve_cost(&facts).unwrap();
    assert_eq!(f.service.approve_cost(&facts).unwrap(), id);
    assert!(f.service.verify_cost_approval(&id, &facts).unwrap());

    assert!(
        !f.service.verify_cost_approval(&id, &BotCostApprovalFacts { task_id: "13".into(), ..facts.clone() }).unwrap()
    );
    assert!(
        !f.service
            .verify_cost_approval(
                &id,
                &BotCostApprovalFacts {
                    dispatch_id: format!("aiden_bot_{}", fp("new dispatch")),
                    cost_receipt_id: format!("cost_{}", fp("new cost")),
                    ..facts.clone()
                }
            )
            .unwrap()
    );
    assert!(
        !f.service
            .verify_cost_approval(&id, &BotCostApprovalFacts { submission_id: "8".into(), ..facts.clone() })
            .unwrap()
    );
    assert!(
        !f.service
            .verify_cost_approval(&id, &BotCostApprovalFacts { bot_id: "bot:other".into(), ..facts.clone() })
            .unwrap()
    );

    // Tampering with stored costApprovals fails reopen
    let file = f.root.join("bot-capabilities.json");
    let saved = fs::read_to_string(&file).unwrap();
    let mut forged: Value = serde_json::from_str(&saved).unwrap();
    let mut state: Value = serde_json::from_str(forged["routineModels"].as_str().unwrap()).unwrap();
    assert_eq!(state["costApprovals"].as_array().unwrap().len(), 1);
    state["costApprovals"][0]["facts"]["costReceiptId"] = Value::String(format!("cost_{}", fp("attacker cost")));
    forged["routineModels"] = Value::String(serde_json::to_string(&state).unwrap());
    fs::write(&file, serde_json::to_string(&forged).unwrap()).unwrap();
    assert!(f.reopen().is_err());

    fs::write(&file, &saved).unwrap();
    f.reopen().unwrap();
    assert!(f.service.verify_cost_approval(&id, &facts).unwrap());
    f.st.lock().unwrap().bot_incarnation = "bot-two".into();
    assert!(f.service.verify_cost_approval(&id, &facts).unwrap_err().contains("owner changed"));
}

/// ts: protected response evidence binds the observed envelope, memo, task, dispatch and Bot without requiring fresh model authority
#[test]
fn protected_response_evidence_binds_the_observed_envelope_memo_task_dispatch_and_bot_without_requiring_fresh_model_authority()
 {
    let f = Fixture::new(false, false);
    let owner = f
        .service
        .claim("bot:one", &BotRoutineClaimInput { request_id: "accepted-source".into(), ..Default::default() })
        .unwrap();
    let facts = BotProviderResponseFacts {
        version: 1,
        bot_id: "bot:one".into(),
        claim_id: owner.id.clone(),
        request_id: owner.request_id.clone(),
        task_id: "12".into(),
        scope_id: next_uuid(&f.uuids),
        memo_key: format!("aiden.execution.response.{}", fp("memo")),
        dispatch_id: format!("aiden_bot_{}", fp("dispatch")),
        envelope_digest: fp("actual provider result envelope"),
        response_digest: fp("actual provider result"),
    };
    let dispatch = SpendingDispatchInput {
        dispatch_id: facts.dispatch_id.clone(),
        owner: SpendingDispatchOwner {
            kind: "bot".into(),
            id: "bot:one".into(),
            root_bot_id: None,
            routine_run_id: None,
        },
        provider_id: "proof".into(),
        model_id: "D".into(),
        counts: true,
    };
    f.service.reserve_response_evidence(&facts.slot(), &dispatch).unwrap();
    assert!(f.service.response_evidence(&facts).unwrap().is_none());
    f.service.record_response_evidence(&facts, &dispatch, None).unwrap();
    f.service.record_response_evidence(&facts, &dispatch, None).unwrap();
    assert_eq!(f.service.response_evidence(&facts).unwrap(), Some(dispatch.clone()));

    for changed in [
        BotProviderResponseFacts { task_id: "13".into(), ..facts.clone() },
        BotProviderResponseFacts {
            memo_key: format!("aiden.execution.response.{}", fp("other memo")),
            ..facts.clone()
        },
        BotProviderResponseFacts { envelope_digest: fp("edited result"), ..facts.clone() },
        BotProviderResponseFacts { response_digest: fp("edited message"), ..facts.clone() },
        BotProviderResponseFacts { claim_id: "forged-claim".into(), ..facts.clone() },
        BotProviderResponseFacts { bot_id: "bot:other".into(), ..facts.clone() },
    ] {
        assert!(f.service.response_evidence(&changed).unwrap().is_none());
    }

    assert!(
        f.service
            .record_response_evidence(&facts, &SpendingDispatchInput { model_id: "A".into(), ..dispatch.clone() }, None)
            .unwrap_err()
            .contains("model")
    );
    assert!(
        f.service
            .record_response_evidence(
                &facts,
                &SpendingDispatchInput {
                    owner: SpendingDispatchOwner {
                        kind: "bot".into(),
                        id: "bot:other".into(),
                        root_bot_id: None,
                        routine_run_id: None
                    },
                    ..dispatch.clone()
                },
                None
            )
            .unwrap_err()
            .contains("owner")
    );

    let file = f.root.join("bot-capabilities.json");
    let saved = fs::read_to_string(&file).unwrap();
    let mut forged: Value = serde_json::from_str(&saved).unwrap();
    assert!(!forged["routineModels"].as_str().unwrap().contains("actual provider result"));
    let mut state: Value = serde_json::from_str(forged["routineModels"].as_str().unwrap()).unwrap();
    state["responseEvidence"][0]["facts"]["responseDigest"] = Value::String(fp("forged zero cost result"));
    forged["routineModels"] = Value::String(serde_json::to_string(&state).unwrap());
    fs::write(&file, serde_json::to_string(&forged).unwrap()).unwrap();
    assert!(f.reopen().is_err());

    fs::write(&file, &saved).unwrap();
    f.reopen().unwrap();
    f.st.lock().unwrap().connection = "two".into();
    f.st.lock().unwrap().default_available = false;
    assert_eq!(f.service.response_evidence(&facts).unwrap(), Some(dispatch));

    f.st.lock().unwrap().bot_incarnation = "bot-two".into();
    assert!(f.service.response_evidence(&facts).unwrap_err().contains("owner"));
}

/// ts: full protected response capacity refuses fresh streams and deferred polls before provider effects
#[test]
fn full_protected_response_capacity_refuses_fresh_streams_and_deferred_polls_before_provider_effects() {
    for deferred in [false, true] {
        let f = Fixture::new(false, false);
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

        let mut streams = 0usize;
        let mut polls = 0usize;
        if !deferred {
            f.service.reserve_response_evidence(&seed_facts.slot(), &seed_dispatch).unwrap();
            f.service.record_response_evidence(&seed_facts, &seed_dispatch, None).unwrap();
            fill();
            assert_eq!(f.service.response_evidence(&seed_facts).unwrap(), Some(seed_dispatch.clone()));
            // Fresh stream attempts to reserve BEFORE calling provider -> refused!
            let new_facts = BotProviderResponseFacts {
                memo_key: format!("aiden.execution.response.{}", fp("fresh-stream")),
                dispatch_id: format!("aiden_bot_{}", fp("fresh-stream")),
                ..seed_facts.clone()
            };
            let new_dispatch =
                SpendingDispatchInput { dispatch_id: new_facts.dispatch_id.clone(), ..seed_dispatch.clone() };
            assert!(f.service.reserve_response_evidence(&new_facts.slot(), &new_dispatch).is_err());
        } else {
            // Initial stream reserves & seals (1 stream), then capacity fills, then deferred poll tries to reserve -> refused!
            f.service.reserve_response_evidence(&seed_facts.slot(), &seed_dispatch).unwrap();
            streams += 1;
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
                polls += 1;
            }
        }
        assert_eq!(streams, if deferred { 1 } else { 0 });
        assert_eq!(polls, 0);
        let stored: Value = serde_json::from_str(&f.store.get_routine_models_state().unwrap().unwrap()).unwrap();
        assert_eq!(stored["responseEvidence"].as_array().unwrap().len(), 4096);
    }
}

/// ts: retired delegated financial obligations remain exact, recoverable and incapable of restoring deleted execution authority
#[test]
fn retired_delegated_financial_obligations_remain_exact_recoverable_and_incapable_of_restoring_deleted_execution_authority()
 {
    for routine in [false, true] {
        let f = Fixture::new(false, false);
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
            dispatch_id: "retired-dispatch".into(),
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
        let mut spending = SimpleSpending::new();
        f.service.reserve_response_evidence(&facts.slot(), &dispatch).unwrap();
        spending.before_dispatch(dispatch.clone());

        let child_person = f
            .service
            .claim(
                &child.bot_id,
                &BotRoutineClaimInput { request_id: "new-child-person-task".into(), ..Default::default() },
            )
            .unwrap();
        assert!(
            spending
                .unknown_cost_receipt(&child.bot_id, &child_person, "9", "scope", None)
                .unwrap_err()
                .contains("another owner or root budget")
        );
        let actual_owner_receipt = spending
            .unknown_cost_receipt(&child.bot_id, &child_person, "9", "scope", Some(&f.service))
            .unwrap()
            .unwrap();
        assert_eq!(actual_owner_receipt.0, dispatch.dispatch_id);
        assert!(f.service.response_cost_for_dispatch(&root, &dispatch).unwrap().is_none());
        assert!(
            spending
                .unknown_cost_receipt(&root.bot_id, &root, "7", "scope", Some(&f.service))
                .unwrap_err()
                .contains("another active Bot")
        );
        assert!(
            spending
                .ack_with_authority(&root.bot_id, &root, &dispatch.dispatch_id, &f.service)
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
            spending
                .unknown_cost_receipt(&root.bot_id, &later_root, "8", "scope", Some(&f.service))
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
            spending
                .ack_with_authority(&unrelated.bot_id, &unrelated, &dispatch.dispatch_id, &f.service)
                .unwrap_err()
                .contains("another active Bot")
        );

        // Forged bot_incarnation fails
        let mut forged_root = root.clone();
        forged_root.bot_incarnation = "forged-lifetime".into();
        assert!(
            spending
                .unknown_cost_receipt(&root.bot_id, &forged_root, "7", "scope", Some(&f.service))
                .unwrap_err()
                .contains("owner changed")
        );

        // Receipt is deterministic for same scope and differs for other scope
        let receipt =
            spending.unknown_cost_receipt(&root.bot_id, &root, "7", "scope", Some(&f.service)).unwrap().unwrap();
        assert_eq!(receipt.0, dispatch.dispatch_id);
        assert_eq!(
            spending.unknown_cost_receipt(&root.bot_id, &root, "7", "scope", Some(&f.service)).unwrap().unwrap(),
            receipt
        );
        assert_ne!(
            spending
                .unknown_cost_receipt(&root.bot_id, &root, "7", "other-scope", Some(&f.service))
                .unwrap()
                .unwrap()
                .1,
            receipt.1
        );

        spending.ack_with_authority(&root.bot_id, &root, &dispatch.dispatch_id, &f.service).unwrap();
        assert_eq!(spending.state_of(&dispatch.dispatch_id), Some("acknowledged_unknown"));

        // Old exact recovery cannot acknowledge another active request
        let next_d = SpendingDispatchInput {
            dispatch_id: "new-live-root-dispatch".into(),
            owner: bot_execution_budget_owner(&root),
            ..dispatch.clone()
        };
        spending.before_dispatch(next_d.clone());
        spending.ack_with_authority(&root.bot_id, &root, &dispatch.dispatch_id, &f.service).unwrap();
        assert_eq!(spending.state_of(&next_d.dispatch_id), Some("pending"));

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
            spending.record_known(&orphan_cost.dispatch, orphan_cost.reported_cost_usd);
        }
        assert_eq!(spending.state_of(&dispatch.dispatch_id), Some("recorded"));
        assert!((spending.spent_for(&root.bot_id) - 0.6).abs() < 1e-9);
        assert!((spending.spent_for(&child.bot_id) - 0.6).abs() < 1e-9);
        if routine {
            assert!((spending.spent_runs.get(request_id).copied().unwrap_or(0.0) - 0.6).abs() < 1e-9);
        } else {
            assert!(spending.spent_runs.is_empty());
        }
        assert_eq!(spending.state_of(&next_d.dispatch_id), Some("pending"));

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
    let f = Fixture::new(false, false);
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
        dispatch_id: "known-dispatch".into(),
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
    let mut spending = SimpleSpending::new();
    spending.before_dispatch(dispatch.clone());
    assert_eq!(f.service.response_evidence(&facts).unwrap(), Some(dispatch.clone()));
    spending.record_known(&dispatch, 0.25);
    assert!((spending.spent_for(&owner.bot_id) - 0.25).abs() < 1e-9);
}

/// ts: an authentic observed cost survives deletion before sealing and during protected publication without retaining execution authority
#[test]
fn an_authentic_observed_cost_survives_deletion_before_sealing_and_during_protected_publication_without_retaining_execution_authority()
 {
    for boundary in ["retired", "read", "write"] {
        let f = Fixture::new(false, false);
        let claim = f
            .service
            .claim(
                "bot:one",
                &BotRoutineClaimInput { request_id: "observed-before-delete".into(), ..Default::default() },
            )
            .unwrap();
        let facts = BotProviderResponseFacts {
            version: 1,
            bot_id: claim.bot_id.clone(),
            claim_id: claim.id.clone(),
            request_id: claim.request_id.clone(),
            task_id: "12".into(),
            scope_id: "scope".into(),
            memo_key: format!("aiden.execution.response.{}", fp("delete-race")),
            dispatch_id: "observed-before-delete".into(),
            envelope_digest: fp("observed envelope"),
            response_digest: fp("observed response"),
        };
        let dispatch = SpendingDispatchInput {
            dispatch_id: facts.dispatch_id.clone(),
            owner: bot_execution_budget_owner(&claim),
            provider_id: "proof".into(),
            model_id: "D".into(),
            counts: true,
        };
        f.service.reserve_response_evidence(&facts.slot(), &dispatch).unwrap();

        if boundary == "retired" {
            f.service.forget_bot(&claim.bot_id).unwrap();
            f.service.record_response_evidence(&facts, &dispatch, Some(0.25)).unwrap();
        } else {
            let barrier = f.hold_next_persistence(boundary);
            let svc1 = f.service.clone();
            let facts1 = facts.clone();
            let dispatch1 = dispatch.clone();
            let pub_handle = std::thread::spawn(move || svc1.record_response_evidence(&facts1, &dispatch1, Some(0.25)));
            barrier.wait_entered();

            let svc2 = f.service.clone();
            let bid = claim.bot_id.clone();
            let del_handle = std::thread::spawn(move || svc2.forget_bot(&bid));

            // Wait until forget_bot marks bot as revoked before checking grant refusal
            for _ in 0..200 {
                if let Err(e) = f.service.grant(&claim.bot_id, &claim.id, &claim.request_id)
                    && e.to_string().contains("being deleted")
                {
                    break;
                }
                std::thread::yield_now();
            }
            let grant_err = f.service.grant(&claim.bot_id, &claim.id, &claim.request_id).unwrap_err();
            assert!(grant_err.to_string().contains("being deleted"), "{grant_err}");

            barrier.release();
            pub_handle.join().unwrap().unwrap();
            del_handle.join().unwrap().unwrap();
        }

        let costs = f.service.response_costs(&claim.bot_id, &facts.task_id, &facts.scope_id).unwrap();
        assert_eq!(costs.len(), 1);
        assert!((costs[0].reported_cost_usd - 0.25).abs() < 1e-9);
        f.service.record_response_evidence(&facts, &dispatch, Some(0.25)).unwrap();
        assert!(
            f.service
                .record_response_evidence(&facts, &dispatch, Some(0.5))
                .unwrap_err()
                .contains("cannot be replaced")
        );
        assert!(
            f.service
                .record_response_evidence(
                    &BotProviderResponseFacts { request_id: "another-request".into(), ..facts.clone() },
                    &dispatch,
                    Some(0.25)
                )
                .unwrap_err()
                .contains("reservation")
        );
        assert!(f.service.grant(&claim.bot_id, &claim.id, &claim.request_id).is_err());
        assert!(
            f.service
                .claim(
                    &claim.bot_id,
                    &BotRoutineClaimInput { request_id: claim.request_id.clone(), ..Default::default() }
                )
                .is_err()
        );
        assert!(
            !f.service.observed_response(&claim.bot_id, &claim.id, &facts.task_id, &facts.response_digest).unwrap()
        );

        let state: Value = serde_json::from_str(&f.store.get_routine_models_state().unwrap().unwrap()).unwrap();
        assert!(state["claims"].as_array().unwrap().is_empty());
        assert_eq!(state["responseEvidence"].as_array().unwrap().len(), 1);
        assert_eq!(state["responseEvidence"][0]["retired"], Value::Bool(true));
        assert_eq!(state["responseEvidence"][0]["reportedCostUsd"], json!(0.25));
    }
}

/// ts: an accepted quiet routine keeps that preference through retry after future settings become loud
#[test]
fn an_accepted_quiet_routine_keeps_that_preference_through_retry_after_future_settings_become_loud() {
    let f = Fixture::new(false, false);
    f.st.lock().unwrap().quiet = true;
    let origin = BotRoutineInputOrigin {
        version: 1,
        bot_id: "bot:one".into(),
        routine_id: "routine:one".into(),
        run_id: "routine:one:quiet".into(),
        kind: "scheduled".into(),
    };
    let first = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: origin.run_id.clone(),
                routine_origin: Some(origin.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(first.delivery_quiet, Some(true));

    f.st.lock().unwrap().quiet = false;
    let replay = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: origin.run_id.clone(),
                routine_origin: Some(origin.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let retry = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:quiet:retry".into(),
                retry_of: Some(origin.run_id.clone()),
                routine_origin: Some(BotRoutineInputOrigin {
                    run_id: "routine:one:quiet:retry".into(),
                    kind: "retry".into(),
                    ..origin.clone()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let later = f
        .service
        .claim(
            "bot:one",
            &BotRoutineClaimInput {
                request_id: "routine:one:later".into(),
                routine_origin: Some(BotRoutineInputOrigin { run_id: "routine:one:later".into(), ..origin.clone() }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(replay.delivery_quiet, Some(true));
    assert_eq!(retry.delivery_quiet, Some(true));
    assert_eq!(later.delivery_quiet, None);
}

/// ts: a live root Bot can review its retired delegate's exact cost after Dismiss and removal of the original routine
#[test]
fn a_live_root_bot_can_review_its_retired_delegates_exact_cost_after_dismiss_and_removal_of_the_original_routine() {
    for remove_routine in [false, true] {
        let f = Fixture::new(false, false);
        let original_request = "original-root-task";
        let root_origin = remove_routine.then(|| BotRoutineInputOrigin {
            version: 1,
            bot_id: "bot:one".into(),
            routine_id: "routine:one".into(),
            run_id: original_request.into(),
            kind: "manual".into(),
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
            dispatch_id: "lifecycle-child-dispatch".into(),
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
        let mut spending = SimpleSpending::new();
        f.service.reserve_response_evidence(&facts.slot(), &original_dispatch).unwrap();
        spending.before_dispatch(original_dispatch.clone());

        // Retire delegate child
        f.service.forget_bot(&child.bot_id).unwrap();
        let old_receipt =
            spending.unknown_cost_receipt(&root.bot_id, &root, "1", "old-scope", Some(&f.service)).unwrap().unwrap();

        // Dismiss original root task and optionally remove the routine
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
            spending.unknown_cost_receipt(&root.bot_id, &fresh, "2", "fresh-scope", Some(&f.service)).unwrap().unwrap();
        assert_eq!(fresh_receipt.0, original_dispatch.dispatch_id);
        assert_ne!(fresh_receipt.1, old_receipt.1);

        // Stale receipt cannot approve; fresh receipt approves and acknowledges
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
        spending.ack_with_authority(&root.bot_id, &fresh, &original_dispatch.dispatch_id, &f.service).unwrap();
        assert_eq!(spending.state_of(&original_dispatch.dispatch_id), Some("acknowledged_unknown"));

        // New person dispatch runs and costs 0.10
        let new_dispatch = SpendingDispatchInput {
            dispatch_id: "new-person-dispatch".into(),
            owner: bot_execution_budget_owner(&fresh),
            provider_id: "proof".into(),
            model_id: "D".into(),
            counts: true,
        };
        spending.before_dispatch(new_dispatch.clone());
        spending.record_known(&new_dispatch, 0.1);

        // Late authentic delegated response arrives (0.25) and reconciles via fresh claim
        f.service.record_response_evidence(&facts, &original_dispatch, Some(0.25)).unwrap();
        let fresh_claim = f.service.claim_by_request(&root.bot_id, "new-person-root-task").unwrap().unwrap();
        let proof = f.service.response_cost_for_dispatch(&fresh_claim, &original_dispatch).unwrap().unwrap();
        spending.record_known(&proof.dispatch, proof.reported_cost_usd);
        spending.record_known(&proof.dispatch, proof.reported_cost_usd);
        assert!((spending.spent_for(&root.bot_id) - 0.35).abs() < 1e-9);
        assert!((spending.spent_for(&child.bot_id) - 0.25).abs() < 1e-9);
        if remove_routine {
            assert!((spending.spent_runs.get(original_request).copied().unwrap_or(0.0) - 0.25).abs() < 1e-9);
        } else {
            assert!(spending.spent_runs.is_empty());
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
    }
}
