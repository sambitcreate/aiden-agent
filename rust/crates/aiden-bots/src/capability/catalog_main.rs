//! Main-only Bot capability catalog service: `main/services/bot-capability-catalog-main.ts`.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::capability::abort::BotAbortSignal;
use crate::capability::bindings::{
    BoundBotCustomSelection, ReconciledBotCustomSelection, assert_bound_bot_custom_selection_current,
    assert_bound_bot_custom_selection_opaque_ids, bind_bot_custom_selection, bind_bot_provider_model,
    create_bot_capability_opaque_id_mint, parse_bound_bot_custom_selection, reconcile_bound_bot_custom_selection,
    with_bot_capability_tombstones,
};
use crate::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, FinalizeBotCapabilityCatalogInput, build_bot_capability_catalog_snapshot_from_value,
    finalize_bot_capability_catalog,
};
use crate::capability::shared::{
    BotCustomSelection, BotNoticeStatus, CapResult, CapabilityError, bot_full_computer_label, is_path_safe_id, limits,
};

/// `BotRetainedProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRetainedProvider {
    /// Source provider id.
    pub source_provider_id: String,
    /// Source model id.
    pub source_model_id: String,
}

/// `BotCapabilityInventoryPorts` (sync Rust shape returning JSON-compatible inventory fragments).
pub trait CapabilityInventoryPorts: Send + Sync {
    /// Load the persisted opaque selection key.
    fn load_opaque_selection_key(&self) -> CapResult<Vec<u8>>;
    /// Load notice status for one paired audience.
    fn load_notice_status(&self, audience_id: &str) -> CapResult<BotNoticeStatus>;
    /// List provider inventory (JSON array).
    fn list_providers(&self, signal: &BotAbortSignal, retained: &[BotRetainedProvider]) -> CapResult<Value>;
    /// Inspect Mac file scopes.
    fn inspect_mac_files(&self, signal: &BotAbortSignal) -> CapResult<Value>;
    /// Inspect shell.
    fn inspect_shell(&self, signal: &BotAbortSignal) -> CapResult<Value>;
    /// Inspect connections (JSON array).
    fn inspect_connections(&self, signal: &BotAbortSignal) -> CapResult<Value>;
    /// Whether skills are enabled globally.
    fn skills_enabled(&self) -> CapResult<bool> {
        Ok(true)
    }
    /// Inspect skills (JSON array).
    fn inspect_skills(&self, signal: &BotAbortSignal, target_bot_id: Option<&str>) -> CapResult<Value>;
    /// Inspect ordinary capabilities (JSON array).
    fn inspect_other_capabilities(&self, signal: &BotAbortSignal) -> CapResult<Value>;
}

/// `BotRuntimeSnapshotReuse`.
#[derive(Clone)]
pub struct BotRuntimeSnapshotReuse {
    /// Inventory revision.
    pub revision: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// TTL in milliseconds.
    pub ttl_ms: i64,
    /// Monotonic now seam.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

/// Runtime snapshot callback.
pub type RuntimeSnapshotHook = Arc<dyn Fn(Option<&str>, &BotCapabilityCatalogSnapshot) + Send + Sync>;

/// Hooks for `BotCapabilityCatalogMainService`.
#[derive(Clone, Default)]
pub struct BotCatalogMainHooks {
    /// Called for every runtime snapshot.
    pub on_runtime_snapshot: Option<RuntimeSnapshotHook>,
    /// Runtime snapshot reuse.
    pub runtime_reuse: Option<BotRuntimeSnapshotReuse>,
}

impl BotCatalogMainHooks {
    /// Empty hooks.
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone)]
struct RuntimeSnapshotEntry {
    revision: i64,
    expires_at: i64,
    snapshot: BotCapabilityCatalogSnapshot,
}

const RUNTIME_SNAPSHOT_ENTRY_LIMIT: usize = 32;

fn abort_reason(signal: Option<&BotAbortSignal>) -> CapabilityError {
    CapabilityError::Message(
        signal
            .map(BotAbortSignal::reason)
            .unwrap_or_else(|| "Bot capability catalog request was cancelled.".to_owned()),
    )
}

/// `snapshot` input.
pub struct CatalogSnapshotInput<'a> {
    /// Paired-device audience id.
    pub audience_id: &'a str,
    /// Retained private bindings.
    pub retained_bindings: Option<&'a [BoundBotCustomSelection]>,
    /// Retained provider/model pairs.
    pub retained_providers: Option<&'a [BotRetainedProvider]>,
    /// Cancellation.
    pub signal: Option<&'a BotAbortSignal>,
    /// Optional Bot id for targeted skill partition.
    pub bot_id: Option<&'a str>,
}

impl<'a> CatalogSnapshotInput<'a> {
    /// Snapshot for one audience with no retained state.
    pub fn new(audience_id: &'a str) -> Self {
        Self { audience_id, retained_bindings: None, retained_providers: None, signal: None, bot_id: None }
    }
}

/// `snapshotForRuntime` input.
#[derive(Default)]
pub struct RuntimeSnapshotInput<'a> {
    /// Retained private bindings.
    pub retained_bindings: Option<&'a [BoundBotCustomSelection]>,
    /// Retained provider/model pairs.
    pub retained_providers: Option<&'a [BotRetainedProvider]>,
    /// Cancellation.
    pub signal: Option<&'a BotAbortSignal>,
    /// Optional Bot id.
    pub bot_id: Option<&'a str>,
}

/// `bindCustom` input.
pub struct BindCustomInput<'a> {
    /// Paired-device audience id.
    pub audience_id: &'a str,
    /// Renderer selection.
    pub selection: &'a BotCustomSelection,
    /// Catalog revision.
    pub catalog_revision: &'a str,
    /// Retained bindings.
    pub retained_bindings: Option<&'a [BoundBotCustomSelection]>,
    /// Cancellation.
    pub signal: Option<&'a BotAbortSignal>,
    /// Optional Bot id.
    pub bot_id: Option<&'a str>,
    /// Pre-leased snapshot.
    pub snapshot: Option<&'a BotCapabilityCatalogSnapshot>,
}

/// `bindProviderModel` input.
pub struct BindProviderModelCatalogInput<'a> {
    /// Audience id.
    pub audience_id: &'a str,
    /// Provider id.
    pub provider_id: &'a str,
    /// Model id.
    pub model_id: &'a str,
    /// Catalog revision.
    pub catalog_revision: &'a str,
    /// Require images.
    pub require_images: Option<bool>,
    /// Retained bindings.
    pub retained_bindings: Option<&'a [BoundBotCustomSelection]>,
    /// Cancellation.
    pub signal: Option<&'a BotAbortSignal>,
    /// Optional Bot id.
    pub bot_id: Option<&'a str>,
    /// Pre-leased snapshot.
    pub snapshot: Option<&'a BotCapabilityCatalogSnapshot>,
}

/// `assertCurrent` mode.
pub enum AssertCurrentMode<'a> {
    /// Runtime mode (pending notice).
    Runtime {
        /// Bot id.
        bot_id: &'a str,
    },
    /// Audience mode.
    Audience {
        /// Audience id.
        audience_id: &'a str,
        /// Bot id.
        bot_id: &'a str,
    },
}

/// `assertCurrent` input.
pub struct AssertCurrentInput<'a> {
    /// Mode.
    pub mode: AssertCurrentMode<'a>,
    /// Cancellation.
    pub signal: Option<&'a BotAbortSignal>,
}

/// `reconcile` input.
pub struct ReconcileCatalogInput<'a> {
    /// Audience id.
    pub audience_id: &'a str,
    /// Bot id.
    pub bot_id: &'a str,
    /// Cancellation.
    pub signal: Option<&'a BotAbortSignal>,
    /// Pre-leased snapshot.
    pub snapshot: Option<&'a BotCapabilityCatalogSnapshot>,
}

/// `BotCapabilityCatalogMainService`.
pub struct BotCapabilityCatalogMainService {
    ports: Arc<dyn CapabilityInventoryPorts>,
    hooks: BotCatalogMainHooks,
    key: Mutex<Option<Vec<u8>>>,
    runtime_snapshots: Mutex<Vec<(String, RuntimeSnapshotEntry)>>,
}

impl BotCapabilityCatalogMainService {
    /// Construct the service.
    pub fn new(ports: Arc<dyn CapabilityInventoryPorts>, hooks: BotCatalogMainHooks) -> Self {
        Self { ports, hooks, key: Mutex::new(None), runtime_snapshots: Mutex::new(Vec::new()) }
    }

    fn selection_key(&self) -> CapResult<Vec<u8>> {
        let mut guard = self.key.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(key) = guard.as_ref() {
            return Ok(key.clone());
        }
        let value = self.ports.load_opaque_selection_key()?;
        let copy = value.clone();
        create_bot_capability_opaque_id_mint(&copy).map_err(|e| CapabilityError::Message(e.to_string()))?;
        *guard = Some(value);
        guard.clone().ok_or_else(|| CapabilityError::Message("missing selection key".to_owned()))
    }

    fn audience_id(value: &str) -> CapResult<String> {
        if !is_path_safe_id(value, limits::OPAQUE_ID_CHARS) {
            return Err(CapabilityError::Message(
                "Bot capability catalog requires a valid paired-device audience.".to_owned(),
            ));
        }
        Ok(value.to_owned())
    }

    fn bot_id(value: &str) -> CapResult<String> {
        if !is_path_safe_id(value, limits::BOT_ID_CHARS) {
            return Err(CapabilityError::Message("Bot capability catalog requires a valid Bot identity.".to_owned()));
        }
        Ok(value.to_owned())
    }

    fn build_snapshot(
        &self,
        notice: Option<BotNoticeStatus>,
        retained_bindings: Option<&[BoundBotCustomSelection]>,
        retained_providers: Option<&[BotRetainedProvider]>,
        signal: Option<&BotAbortSignal>,
        bot_id: Option<&str>,
    ) -> CapResult<BotCapabilityCatalogSnapshot> {
        let owned_signal = BotAbortSignal::new();
        let signal = signal.unwrap_or(&owned_signal);
        if signal.aborted() {
            return Err(abort_reason(Some(signal)));
        }
        let key = self.selection_key()?;
        let notice_value = match notice {
            Some(status) => status,
            None => self.ports.load_notice_status("runtime")?,
        };
        let mut retained_pairs: Vec<BotRetainedProvider> = Vec::new();
        if let Some(bindings) = retained_bindings {
            for binding in bindings {
                retained_pairs.push(BotRetainedProvider {
                    source_provider_id: binding.provider.source_provider_id.clone(),
                    source_model_id: binding.provider.source_model_id.clone(),
                });
            }
        }
        if let Some(extra) = retained_providers {
            retained_pairs.extend(extra.iter().cloned());
        }
        let target_bot_id = match bot_id {
            Some(id) => Some(Self::bot_id(id)?),
            None => None,
        };
        let providers = self.ports.list_providers(signal, &retained_pairs)?;
        let mac_files = self.ports.inspect_mac_files(signal)?;
        let shell = self.ports.inspect_shell(signal)?;
        let connections = self.ports.inspect_connections(signal)?;
        let skills = self.ports.inspect_skills(signal, target_bot_id.as_deref())?;
        let other_capabilities = self.ports.inspect_other_capabilities(signal)?;
        let skills_enabled = self.ports.skills_enabled()?;
        if signal.aborted() {
            return Err(abort_reason(Some(signal)));
        }
        let platform = if cfg!(target_os = "macos") {
            Some("darwin")
        } else if cfg!(target_os = "linux") {
            Some("linux")
        } else {
            None
        };
        let noun = crate::rules::types::local_computer_noun(platform);
        let full_mac = mac_files.get("fullMac").cloned().unwrap_or(Value::Null);
        let bot_home = mac_files.get("botHome").cloned().unwrap_or(Value::Null);
        let approved = mac_files.get("approvedLocations").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut file_scopes = vec![
            json!({
                "sourceId": "builtin.full_mac.v1",
                "label": bot_full_computer_label(platform),
                "description": format!("Files in locations your {noun} lets Aiden access."),
                "available": full_mac.get("available").and_then(Value::as_bool).unwrap_or(false),
                "kind": "full_mac",
                "scopeFingerprint": full_mac.get("scopeFingerprint").cloned().unwrap_or(Value::Null),
            }),
            json!({
                "sourceId": "builtin.bot_home.v1",
                "label": "Bot folder",
                "description": "Files in this bot's private Aiden folder.",
                "available": bot_home.get("available").and_then(Value::as_bool).unwrap_or(false),
                "kind": "bot_home",
                "scopeFingerprint": bot_home.get("scopeFingerprint").cloned().unwrap_or(Value::Null),
            }),
        ];
        for location in approved {
            let mut entry = location.as_object().cloned().unwrap_or_default();
            entry.insert("kind".to_owned(), Value::String("approved_location".to_owned()));
            file_scopes.push(Value::Object(entry));
        }
        let inventory = json!({
            "providers": providers,
            "fileScopes": Value::Array(file_scopes),
            "shell": shell,
            "connections": connections,
            "skills": skills,
            "otherCapabilities": other_capabilities,
        });
        let mint = create_bot_capability_opaque_id_mint(&key).map_err(|e| CapabilityError::Message(e.to_string()))?;
        let mut current = build_bot_capability_catalog_snapshot_from_value(&inventory, notice_value, &mint)?;
        if !skills_enabled {
            current.resources.skills = Vec::new();
            current.catalog = finalize_bot_capability_catalog(&FinalizeBotCapabilityCatalogInput {
                providers: current.catalog.providers.clone(),
                file_scopes: current.catalog.file_scopes.clone(),
                shell_available: current.catalog.shell_available,
                connections: current.catalog.connections.clone(),
                skills: Vec::new(),
                skills_enabled: Some(false),
                other_capabilities: current.catalog.other_capabilities.clone(),
                notice: BotNoticeStatus::from_value(&current.catalog.notice)?,
            })?;
        }
        if let Some(bindings) = retained_bindings {
            for binding in bindings {
                assert_bound_bot_custom_selection_opaque_ids(binding, &mint)?;
            }
            if !bindings.is_empty() {
                current = with_bot_capability_tombstones(&current, bindings)?;
            }
        }
        Ok(current)
    }

    /// `snapshot`.
    pub fn snapshot(&self, input: &CatalogSnapshotInput<'_>) -> CapResult<BotCapabilityCatalogSnapshot> {
        let audience_id = Self::audience_id(input.audience_id)?;
        if input.signal.is_some_and(BotAbortSignal::aborted) {
            return Err(abort_reason(input.signal));
        }
        let notice = self.ports.load_notice_status(&audience_id)?;
        self.build_snapshot(Some(notice), input.retained_bindings, input.retained_providers, input.signal, input.bot_id)
    }

    fn build_runtime(&self, input: &RuntimeSnapshotInput<'_>) -> CapResult<BotCapabilityCatalogSnapshot> {
        let snapshot = self.build_snapshot(
            Some(BotNoticeStatus::Pending),
            input.retained_bindings,
            input.retained_providers,
            input.signal,
            input.bot_id,
        )?;
        if let Some(hook) = &self.hooks.on_runtime_snapshot {
            hook(input.bot_id, &snapshot);
        }
        Ok(snapshot)
    }

    /// `snapshotForRuntime`.
    pub fn snapshot_for_runtime(&self, input: &RuntimeSnapshotInput<'_>) -> CapResult<BotCapabilityCatalogSnapshot> {
        let Some(reuse) = &self.hooks.runtime_reuse else {
            return self.build_runtime(input);
        };
        if input.signal.is_some_and(BotAbortSignal::aborted) {
            return Err(abort_reason(input.signal));
        }
        let retained_providers: Vec<BotRetainedProvider> = input
            .retained_providers
            .map(|items| {
                items
                    .iter()
                    .map(|item| BotRetainedProvider {
                        source_provider_id: item.source_provider_id.clone(),
                        source_model_id: item.source_model_id.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let retained_bindings: Vec<BoundBotCustomSelection> =
            input.retained_bindings.map(|items| items.to_vec()).unwrap_or_default();
        let key =
            serde_json::to_string(&json!([input.bot_id, retained_bindings, retained_providers,])).unwrap_or_default();
        let revision = (reuse.revision)();
        let now = reuse.now.as_ref().map(|clock| clock()).unwrap_or(0);
        let cached: Option<BotCapabilityCatalogSnapshot> = {
            let cache = self.runtime_snapshots.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            cache
                .iter()
                .find(|(entry_key, entry)| entry_key == &key && entry.revision == revision && entry.expires_at > now)
                .map(|(_, entry)| entry.snapshot.clone())
        };
        if let Some(snapshot) = cached {
            if input.signal.is_some_and(BotAbortSignal::aborted) {
                return Err(abort_reason(input.signal));
            }
            return Ok(snapshot);
        }
        let fresh_input = RuntimeSnapshotInput {
            retained_bindings: input.retained_bindings,
            retained_providers: Some(&retained_providers),
            signal: None,
            bot_id: input.bot_id,
        };
        let snapshot = self.build_runtime(&fresh_input)?;
        {
            let mut cache = self.runtime_snapshots.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.retain(|(entry_key, _)| entry_key != &key);
            cache.push((
                key,
                RuntimeSnapshotEntry { revision, expires_at: now + reuse.ttl_ms, snapshot: snapshot.clone() },
            ));
            while cache.len() > RUNTIME_SNAPSHOT_ENTRY_LIMIT {
                cache.remove(0);
            }
        }
        if input.signal.is_some_and(BotAbortSignal::aborted) {
            return Err(abort_reason(input.signal));
        }
        Ok(snapshot)
    }

    /// `bindCustom`.
    pub fn bind_custom(&self, input: &BindCustomInput<'_>) -> CapResult<BoundBotCustomSelection> {
        let snapshot = match input.snapshot {
            Some(snapshot) => snapshot.clone(),
            None => self.snapshot(&CatalogSnapshotInput {
                audience_id: input.audience_id,
                retained_bindings: input.retained_bindings,
                retained_providers: None,
                signal: input.signal,
                bot_id: input.bot_id,
            })?,
        };
        let selection_value =
            serde_json::to_value(input.selection).map_err(|e| CapabilityError::Message(e.to_string()))?;
        let retained_binding = input.retained_bindings.and_then(|bindings| bindings.first());
        bind_bot_custom_selection(&crate::capability::bindings::BindBotCustomSelectionInput {
            selection: &selection_value,
            catalog_revision: input.catalog_revision,
            snapshot: &snapshot,
            retained_binding,
        })
    }

    /// `bindProviderModel`.
    pub fn bind_provider_model(
        &self,
        input: &BindProviderModelCatalogInput<'_>,
    ) -> CapResult<crate::capability::bindings::BoundBotProviderModel> {
        let snapshot = match input.snapshot {
            Some(snapshot) => snapshot.clone(),
            None => self.snapshot(&CatalogSnapshotInput {
                audience_id: input.audience_id,
                retained_bindings: input.retained_bindings,
                retained_providers: None,
                signal: input.signal,
                bot_id: input.bot_id,
            })?,
        };
        bind_bot_provider_model(&crate::capability::bindings::BindBotProviderModelInput {
            provider_id: input.provider_id,
            model_id: input.model_id,
            catalog_revision: input.catalog_revision,
            snapshot: &snapshot,
            require_images: input.require_images,
        })
    }

    /// `assertCurrent`.
    pub fn assert_current(&self, binding: &BoundBotCustomSelection, input: &AssertCurrentInput<'_>) -> CapResult<()> {
        let key = self.selection_key()?;
        let mint = create_bot_capability_opaque_id_mint(&key).map_err(|e| CapabilityError::Message(e.to_string()))?;
        let parsed = parse_bound_bot_custom_selection(
            &serde_json::to_value(binding).map_err(|e| CapabilityError::Message(e.to_string()))?,
        )?;
        assert_bound_bot_custom_selection_opaque_ids(&parsed, &mint)?;
        let snapshot = match &input.mode {
            AssertCurrentMode::Runtime { bot_id } => self.snapshot_for_runtime(&RuntimeSnapshotInput {
                retained_bindings: None,
                retained_providers: None,
                signal: input.signal,
                bot_id: Some(bot_id),
            })?,
            AssertCurrentMode::Audience { audience_id, bot_id } => self.snapshot(&CatalogSnapshotInput {
                audience_id,
                retained_bindings: None,
                retained_providers: None,
                signal: input.signal,
                bot_id: Some(bot_id),
            })?,
        };
        assert_bound_bot_custom_selection_current(&parsed, &snapshot, None)
    }

    /// `reconcile`.
    pub fn reconcile(
        &self,
        binding: &BoundBotCustomSelection,
        input: &ReconcileCatalogInput<'_>,
    ) -> CapResult<ReconciledBotCustomSelection> {
        let key = self.selection_key()?;
        let mint = create_bot_capability_opaque_id_mint(&key).map_err(|e| CapabilityError::Message(e.to_string()))?;
        let parsed = parse_bound_bot_custom_selection(
            &serde_json::to_value(binding).map_err(|e| CapabilityError::Message(e.to_string()))?,
        )?;
        assert_bound_bot_custom_selection_opaque_ids(&parsed, &mint)?;
        let snapshot = match input.snapshot {
            Some(snapshot) => snapshot.clone(),
            None => self.snapshot(&CatalogSnapshotInput {
                audience_id: input.audience_id,
                retained_bindings: None,
                retained_providers: None,
                signal: input.signal,
                bot_id: Some(input.bot_id),
            })?,
        };
        reconcile_bound_bot_custom_selection(&parsed, &snapshot)
    }
}

/// `createBotCapabilityCatalogMainService`.
pub fn create_bot_capability_catalog_main_service(
    ports: Arc<dyn CapabilityInventoryPorts>,
    hooks: BotCatalogMainHooks,
) -> BotCapabilityCatalogMainService {
    BotCapabilityCatalogMainService::new(ports, hooks)
}
