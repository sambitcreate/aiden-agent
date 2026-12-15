//! The real protected model-claim service over synthetic storage, reopenable from another process
//! (`main/services/bot-routine-model-claim-test-support.ts`). No provider, credential or Keychain.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bots::capability::bindings::{
    BindBotProviderModelInput, bind_bot_provider_model, create_bot_capability_opaque_id_mint,
};
use aiden_bots::capability::catalog_core::build_bot_capability_catalog_snapshot_from_value;
use aiden_bots::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use aiden_bots::capability::errors::BotCapabilityUnavailableError;
use aiden_bots::capability::shared::{BotNoticeStatus, CapabilityError};
use aiden_bots::capability::state_checkpoint::{
    BotCapabilityInitialBootstrapDisposition, BotCapabilityStateCheckpointOptions,
    create_bot_capability_state_checkpoint,
};
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_bots::routine_models::{
    BotExecutionClaim, BotExecutionModelChoice, BotRoutineClaimInput, BotRoutineModelChoice, BotRoutineModelError,
    BotRoutineModelIdentity, BotRoutineModelLifetime, BotRoutineModelPersistence, BotRoutineModelSave,
    BotRoutineModelSelection, BotRoutineModelService, BotRoutineModelServiceOptions,
};
use aiden_bots::scheduled_routines::{BotRoutineExecutionClaimInput, ScheduledRunTrigger, bot_routine_execution_input};
use serde_json::{Value, json};

use aiden_bot_routine_events::dispatcher::DispatchedRunEvent;
use aiden_bot_routine_events::runner::event_routine_task;
use aiden_bot_routine_events::store::BotEventRoutine;
use aiden_bot_routine_events::util::sha256_hex;

/// The device's secure storage, as one file every process of a test shares.
#[derive(Clone)]
pub struct DeviceState(PathBuf);

impl DeviceState {
    pub fn at(root: &Path) -> Self {
        std::fs::create_dir_all(root).unwrap();
        Self(root.join("synthetic-device-state.json"))
    }

    fn read(&self) -> Value {
        match std::fs::read(&self.0) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(_) => json!({ "anchor": null, "marker": null }),
        }
    }

    fn write(&self, state: &Value) {
        let next = self.0.with_extension("next");
        std::fs::write(&next, state.to_string()).unwrap();
        std::fs::rename(next, &self.0).unwrap();
    }
}

impl BotCapabilityRollbackAnchor for DeviceState {
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        Ok(self.read()["anchor"].as_str().map(str::to_owned))
    }
    fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
        let mut state = self.read();
        assert_eq!(state["anchor"].as_str(), expected, "a stale synthetic anchor");
        state["anchor"] = value.into();
        self.write(&state);
        Ok(())
    }
}

fn marker_json(marker: &BotCapabilityBootstrapMarkerState) -> Value {
    let phase = if marker.phase == BootstrapMarkerPhase::Pending { "pending" } else { "consumed" };
    json!({ "phase": phase, "keyProof": marker.key_proof })
}

impl BotCapabilityBootstrapMarker for DeviceState {
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        let state = self.read();
        let marker = &state["marker"];
        Ok(marker["keyProof"].as_str().map(|key_proof| BotCapabilityBootstrapMarkerState {
            phase: if marker["phase"] == "pending" {
                BootstrapMarkerPhase::Pending
            } else {
                BootstrapMarkerPhase::Consumed
            },
            key_proof: key_proof.to_owned(),
        }))
    }
    fn store(
        &self,
        value: &BotCapabilityBootstrapMarkerState,
        expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError> {
        let mut state = self.read();
        assert_eq!(state["marker"], expected.map_or(Value::Null, marker_json), "a stale synthetic marker");
        state["marker"] = marker_json(value);
        self.write(&state);
        Ok(())
    }
}

/// The real checkpointed capability store on `root`, initialized.
pub fn open_capability_store(root: &Path) -> Result<Arc<BotCapabilityStore>, String> {
    let device = DeviceState::at(root);
    let (checkpoint_root, store_root) = (root.to_path_buf(), root.to_path_buf());
    let checkpoint = create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
        root: Arc::new(move || Ok(checkpoint_root.clone())),
        key_store: BotCapabilityOpaqueKeyStore::at(root),
        anchor: Arc::new(device.clone()),
        bootstrap_marker: Arc::new(device),
        inspect_initial_bootstrap: Arc::new(|| BotCapabilityInitialBootstrapDisposition::Clean),
        before_head_write: None,
        after_head_write: None,
    });
    let options = BotCapabilityStoreOptions::new(move || store_root.clone()).with_checkpoint(checkpoint);
    let store = BotCapabilityStore::new(options);
    store.initialize().map_err(|error| error.to_string())?;
    Ok(Arc::new(store))
}

struct Persistence(Arc<BotCapabilityStore>);

impl BotRoutineModelPersistence for Persistence {
    fn read(&self) -> Result<Option<String>, String> {
        self.0.get_routine_models_state().map_err(|error| error.to_string())
    }
    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let assert_current = || assert_current().map_err(CapabilityError::Unavailable);
        self.0
            .save_routine_models_state(previous, next, &assert_current, is_current)
            .map(drop)
            .map_err(|error| error.to_string())
    }
}

/// `openProtectedRoutineClaims`: one routine of one Bot, choosing between models "A" and "B".
#[derive(Clone)]
pub struct ProtectedRoutineClaims {
    service: Arc<BotRoutineModelService>,
    bot_id: String,
    routine_id: String,
    provider_id: String,
    models: [(&'static str, String); 2],
}

pub fn open_protected_routine_claims(root: &Path, bot_id: &str, routine_id: &str) -> ProtectedRoutineClaims {
    let store = open_capability_store(root).unwrap();
    let fp = sha256_hex;
    let model = |id: &str| json!({ "sourceId": id, "label": format!("Model {id}"), "available": true, "modelFingerprint": fp(id) });
    let inventory = json!({
        "providers": [{
            "sourceId": "fixture",
            "label": "Synthetic provider",
            "available": true,
            "connectionFingerprint": fp("connection"),
            "models": [model("A"), model("B")]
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
    let snapshot = move || {
        let mint = create_bot_capability_opaque_id_mint(&[9; 32]).unwrap();
        build_bot_capability_catalog_snapshot_from_value(&inventory, BotNoticeStatus::Pending, &mint)
            .map_err(|error| error.to_string())
    };
    let provider = snapshot().unwrap().catalog.providers[0].clone();
    let model_id =
        |id: &str| provider.models.iter().find(|model| model.label == format!("Model {id}")).unwrap().id.clone();
    let models = [("A", model_id("A")), ("B", model_id("B"))];
    let (owner, owned) = (bot_id.to_owned(), routine_id.to_owned());
    let (default_snapshot, default_provider, default_model) =
        (snapshot.clone(), provider.id.clone(), provider.models[0].id.clone());
    let service = BotRoutineModelService::new(BotRoutineModelServiceOptions {
        persistence: Arc::new(Persistence(store)),
        identity: Arc::new(move |bot_id, routine_id| {
            if bot_id != owner || routine_id.is_some_and(|id| id != owned) {
                return Err("Unknown synthetic owner".to_owned());
            }
            Ok(BotRoutineModelIdentity {
                bot_incarnation: "test-bot".to_owned(),
                routine_incarnation: routine_id.map(|_| "test-routine".to_owned()),
            })
        }),
        snapshot: Arc::new(move |_| snapshot()),
        supported_thinking_levels: Arc::new(|_, _| Ok(vec!["off".to_owned()])),
        default_choice: Arc::new(move |_| {
            let snapshot = default_snapshot()?;
            let binding = bind_bot_provider_model(&BindBotProviderModelInput {
                provider_id: &default_provider,
                model_id: &default_model,
                catalog_revision: &snapshot.catalog.revision,
                snapshot: &snapshot,
                require_images: Some(false),
            })
            .map_err(|error| error.to_string())?;
            Ok(BotExecutionModelChoice { binding, thinking_level: "off".to_owned() })
        }),
        delivery_quiet: None,
        companion_choice: None,
        now: None,
        changed: None,
    });
    ProtectedRoutineClaims {
        service: Arc::new(service),
        bot_id: bot_id.to_owned(),
        routine_id: routine_id.to_owned(),
        provider_id: provider.id,
        models,
    }
}

impl ProtectedRoutineClaims {
    /// The owner picks another model for the routine.
    pub fn select(&self, model: &str) {
        let (_, model_id) = self.models.iter().find(|(id, _)| *id == model).unwrap();
        let saved = self.service.save(
            &BotRoutineModelSave {
                bot_id: self.bot_id.clone(),
                routine_id: self.routine_id.clone(),
                mutation_id: uuid::Uuid::new_v4().to_string(),
                expected_revision: self.service.read(&self.bot_id, &self.routine_id).unwrap().revision,
                catalog_revision: self.service.catalog(&self.bot_id, &self.routine_id).unwrap().revision,
                selection: BotRoutineModelSelection::Selected {
                    primary: BotRoutineModelChoice {
                        provider_id: self.provider_id.clone(),
                        model_id: model_id.clone(),
                        thinking_level: "off".to_owned(),
                    },
                    fallback: None,
                },
            },
            &BotRoutineModelLifetime::default(),
        );
        assert!(saved.is_ok(), "{:?}", saved.code());
    }

    /// `prepareRoutineClaim`.
    pub fn prepare(&self) -> Result<String, String> {
        self.service.prepare_routine_claim(&self.bot_id, &self.routine_id)
    }

    /// `claim` for what the routine executor is about to run.
    pub fn claim_input(
        &self,
        input: BotRoutineExecutionClaimInput,
        expected_choice_hash: Option<String>,
    ) -> Result<BotExecutionClaim, BotRoutineModelError> {
        let claim = BotRoutineClaimInput {
            request_id: input.request_id,
            routine_origin: Some(input.routine_origin),
            scheduled_for: input.routine_timing.scheduled_for,
            timezone: input.routine_timing.timezone,
            expected_choice_hash,
            ..Default::default()
        };
        self.service.claim(&self.bot_id, &claim)
    }

    /// `claim` for one accepted event.
    pub fn claim(
        &self,
        routine: &BotEventRoutine,
        event: &DispatchedRunEvent,
        expected_choice_hash: Option<String>,
    ) -> Result<BotExecutionClaim, BotRoutineModelError> {
        let trigger = ScheduledRunTrigger::Event {
            event_id: event.event_id.clone(),
            source: event.source.to_owned(),
            payload: event.payload.clone(),
        };
        let input = bot_routine_execution_input(&event_routine_task(routine), &trigger)?;
        self.claim_input(input, expected_choice_hash)
    }
}
