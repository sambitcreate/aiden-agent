//! `AidenRemoteStateRegistry`: serialized, validated, durable state mutations plus the
//! synchronous revocation fence.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_json::{Object, Value};
use aiden_remote_proto::tokens::{LEGACY_CAPABILITIES, NEGOTIABLE_CAPABILITIES};
use aiden_remote_proto::{Capability, ErrorCode};
use tokio::sync::{oneshot, watch};

use super::auth_cache::{AuthDigestCache, DerivationClaim, DerivationGuard};
use super::document::{
    AGENT_CLIENT_VERSION, AgentAccess, ApprovedRoot, ConnectionMode, DeviceType, LAST_SEEN_WRITE_INTERVAL_MS,
    MAX_AGENT_APPS, MAX_APPROVED_ROOTS, MAX_DEVICES, MAX_RETAINED_DEVICES, McpServerSettings, StateDocument,
    StoredDevice, TailscaleOwnership, agent_capabilities, filter_persisted_capabilities, is_bot, is_digest_string,
    is_host, is_mobile_simulator, is_opt_in, is_progress, is_simulator, is_valid_mcp_server_port,
    may_hold_host_capability, normalize_display_name, parse_approved_root, parse_capability_list,
    parse_pending_outcome, parse_state_document,
};
use crate::error::{HostError, HostResult, ServiceError};
use crate::util::{BoxFut, b64url, bounded_str};

/// `AidenRemoteStateStorage`.
pub trait StateStorage: Send + Sync {
    /// Reads the raw stored document (the default document when none exists).
    fn load(&self) -> BoxFut<'_, HostResult<Value>>;
    /// Durably writes a validated document.
    fn save(&self, document: Value) -> BoxFut<'_, HostResult<()>>;
    /// `needsSaveAfterLoad?()`; `None` uses the registry's own legacy-key check.
    fn needs_save_after_load(&self) -> Option<BoxFut<'_, HostResult<bool>>> {
        None
    }
}

/// `AidenRemoteStateDependencies`.
pub trait StateDependencies: Send + Sync {
    /// `Date.now()`.
    fn now(&self) -> i64;
    /// `randomBytes(size)`.
    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>>;
    /// scrypt credential digest (32 bytes); runs off the async executor in production.
    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>>;
}

/// `AidenRemoteStateHostPolicy`.
pub trait StateHostPolicy: Send + Sync {
    /// Whether this host may grant Bot capabilities.
    fn bot_capabilities_supported(&self) -> bool;
}

/// Bot support everywhere (the TS default).
#[derive(Debug, Clone, Copy, Default)]
pub struct BotsSupported;

impl StateHostPolicy for BotsSupported {
    fn bot_capabilities_supported(&self) -> bool {
        true
    }
}

/// Production dependencies: injected clock and randomness, scrypt on the blocking pool.
pub struct SystemStateDependencies {
    /// Wall clock.
    pub clock: Arc<dyn aiden_core::Clock>,
    /// Randomness.
    pub random: Arc<dyn aiden_remote_crypto::RandomSource>,
}

impl StateDependencies for SystemStateDependencies {
    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        self.random.bytes(size).map_err(|_| HostError::msg("Aiden could not read secure randomness."))
    }

    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || aiden_remote_crypto::derive_credential_digest(&credential, &salt))
                .await
                .map_err(|_| HostError::msg("Aiden Remote credential derivation failed."))?
                .map(|digest| digest.to_vec())
                .map_err(|_| HostError::msg("Aiden Remote credential derivation failed."))
        })
    }
}

/// `AidenRemoteDeviceProjection`.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceProjection {
    /// Id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Type.
    pub device_type: DeviceType,
    /// Client version.
    pub client_version: String,
    /// Capabilities.
    pub capabilities: Vec<Capability>,
    /// Created.
    pub created_at: i64,
    /// Last seen.
    pub last_seen_at: i64,
    /// Revoked.
    pub revoked_at: Option<i64>,
}

impl DeviceProjection {
    /// The projection as `JSON.stringify` writes it: no credential digest, salt or push state.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("id", self.id.as_str().into());
        object.insert("name", self.name.as_str().into());
        object.insert("type", self.device_type.as_str().into());
        object.insert("clientVersion", self.client_version.as_str().into());
        let capabilities = self.capabilities.iter().map(|capability| capability.as_str().into());
        object.insert("capabilities", Value::Array(capabilities.collect()));
        object.insert("createdAt", self.created_at.into());
        object.insert("lastSeenAt", self.last_seen_at.into());
        if let Some(revoked) = self.revoked_at {
            object.insert("revokedAt", revoked.into());
        }
        Value::Object(object)
    }
}

/// `AidenRemoteAgentAppProjection`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentAppProjection {
    /// Id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Access level.
    pub access: AgentAccess,
    /// Capabilities.
    pub capabilities: Vec<Capability>,
    /// Created.
    pub created_at: i64,
    /// Last seen.
    pub last_seen_at: i64,
    /// Revoked.
    pub revoked_at: Option<i64>,
}

/// `AidenRemoteAuthenticatedDevice`.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthenticatedDevice {
    /// Id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Type.
    pub device_type: DeviceType,
    /// Effective capabilities in grant order.
    pub capabilities: Vec<Capability>,
    /// Bot vocabulary.
    pub accepts_bot_capabilities: bool,
    /// Progress vocabulary.
    pub accepts_progress_capabilities: bool,
    /// Revoked credential.
    pub revoked: bool,
}

impl AuthenticatedDevice {
    /// `capabilities.has(capability)`.
    pub fn has(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// `AidenRemoteIssuedCredential`.
#[derive(Debug, Clone, PartialEq)]
pub struct IssuedCredential {
    /// The bearer credential (shown once).
    pub credential: String,
    /// Device projection.
    pub device: DeviceProjection,
}

/// `issueDevice` input.
#[derive(Default)]
pub struct IssueDeviceInput {
    /// Name.
    pub name: String,
    /// Type (paired types only).
    pub device_type: Option<DeviceType>,
    /// Client version.
    pub client_version: String,
    /// Capabilities (legacy set by default).
    pub capabilities: Option<Vec<Capability>>,
    /// Bot vocabulary.
    pub accepts_bot_capabilities: bool,
    /// Progress vocabulary.
    pub accepts_progress_capabilities: bool,
    /// Checked inside the durable mutation.
    pub authorize_commit: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

fn project_device(device: &StoredDevice) -> DeviceProjection {
    DeviceProjection {
        id: device.id.clone(),
        name: device.name.clone(),
        device_type: device.device_type,
        client_version: device.client_version.clone(),
        capabilities: device.capabilities.clone(),
        created_at: device.created_at,
        last_seen_at: device.last_seen_at,
        revoked_at: device.revoked_at,
    }
}

fn project_agent_app(device: &StoredDevice) -> AgentAppProjection {
    AgentAppProjection {
        id: device.id.clone(),
        name: device.name.clone(),
        access: if device.capabilities.contains(&Capability::ChatWrite) {
            AgentAccess::Supervised
        } else {
            AgentAccess::Read
        },
        capabilities: device.capabilities.clone(),
        created_at: device.created_at,
        last_seen_at: device.last_seen_at,
        revoked_at: device.revoked_at,
    }
}

#[derive(Default)]
struct Fence {
    blocked: HashSet<String>,
    active: HashMap<String, usize>,
    waiters: HashMap<String, Vec<oneshot::Sender<()>>>,
}

fn lock(fence: &Mutex<Fence>) -> MutexGuard<'_, Fence> {
    fence.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A held device authorization (`acquireDeviceAuthorization`'s release callback).
pub struct DeviceAuthorization {
    fence: Arc<Mutex<Fence>>,
    device_id: String,
    tracks: bool,
    released: bool,
}

impl DeviceAuthorization {
    /// Releases the authorization (idempotent; also runs on drop).
    pub fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if !self.tracks {
            return;
        }
        let mut fence = lock(&self.fence);
        let remaining = fence.active.get(&self.device_id).copied().unwrap_or(1).saturating_sub(1);
        if remaining > 0 {
            fence.active.insert(self.device_id.clone(), remaining);
            return;
        }
        fence.active.remove(&self.device_id);
        for waiter in fence.waiters.remove(&self.device_id).unwrap_or_default() {
            let _ignored = waiter.send(());
        }
    }
}

impl Drop for DeviceAuthorization {
    fn drop(&mut self) {
        self.release();
    }
}

type RevocationResult = Option<HostResult<bool>>;

enum RevocationStart {
    Join(watch::Receiver<RevocationResult>),
    Lead(watch::Sender<RevocationResult>),
}

/// The leading `revoke_device` call. Dropping it before [`RevocationLeader::settle`] (the caller
/// abandoned the future mid-write) unregisters the shared entry before closing the channel, so
/// joiners and later calls lead a fresh revocation instead of reading a missing result as
/// `Ok(false)`. The fence stays raised: the write may already be on disk, so failing closed
/// in-process is the safe side until a retry settles it.
struct RevocationLeader<'a> {
    registry: &'a StateRegistry,
    device_id: &'a str,
    sender: Option<watch::Sender<RevocationResult>>,
}

impl RevocationLeader<'_> {
    fn settle(mut self, result: HostResult<bool>) {
        self.unregister();
        if let Some(sender) = self.sender.take() {
            let _ignored = sender.send(Some(result));
        }
    }

    fn unregister(&self) {
        let Some(sender) = &self.sender else { return };
        let mut pending = self.registry.pending_revocations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.get(self.device_id).is_some_and(|receiver| receiver.same_channel(&sender.subscribe())) {
            pending.remove(self.device_id);
        }
    }
}

impl Drop for RevocationLeader<'_> {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// `AidenRemoteStateRegistry`.
pub struct StateRegistry {
    storage: Arc<dyn StateStorage>,
    deps: Arc<dyn StateDependencies>,
    policy: Arc<dyn StateHostPolicy>,
    document: tokio::sync::Mutex<Option<StateDocument>>,
    auth_cache: AuthDigestCache,
    fence: Arc<Mutex<Fence>>,
    pending_revocations: Mutex<HashMap<String, watch::Receiver<RevocationResult>>>,
}

enum RevokeStatus {
    Revoked,
    AlreadyRevoked,
    Missing,
}

fn credential_revoked() -> HostError {
    HostError::service(ErrorCode::CredentialRevoked, "This device was revoked in Aiden Settings.", 403)
}

/// `path.relative(from, to)` containment for absolute, lexical paths.
fn contains(parent: &str, child: &str) -> bool {
    let normalize = |p: &str| -> PathBuf {
        let mut out = PathBuf::new();
        for component in Path::new(p).components() {
            match component {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
        out
    };
    normalize(child).starts_with(normalize(parent))
}

impl StateRegistry {
    /// `new AidenRemoteStateRegistry(storage, dependencies, hostPolicy)`.
    pub fn new(
        storage: Arc<dyn StateStorage>,
        deps: Arc<dyn StateDependencies>,
        policy: Arc<dyn StateHostPolicy>,
    ) -> Self {
        let cache_key = deps
            .random_bytes(32)
            .ok()
            .or_else(|| aiden_remote_crypto::RandomSource::bytes(&aiden_remote_crypto::OsRandom, 32).ok());
        let auth_cache = AuthDigestCache::new(cache_key);
        Self {
            storage,
            deps,
            policy,
            document: tokio::sync::Mutex::new(None),
            auth_cache,
            fence: Arc::new(Mutex::new(Fence::default())),
            pending_revocations: Mutex::new(HashMap::new()),
        }
    }

    fn set_cached_document(&self, slot: &mut Option<StateDocument>, document: StateDocument) {
        let blocked = lock(&self.fence).blocked.clone();
        self.auth_cache.prune_for_document(&document, &blocked);
        *slot = Some(document);
    }

    async fn load_into(&self, slot: &mut Option<StateDocument>) -> HostResult<StateDocument> {
        if let Some(document) = slot.as_ref() {
            return Ok(document.clone());
        }
        let raw = self.storage.load().await?;
        let mut loaded = parse_state_document(&raw, None)?;
        let bots_supported = self.policy.bot_capabilities_supported();
        let host_migration = !bots_supported
            && loaded.devices.iter().any(|d| d.accepts_bot_capabilities || d.capabilities.iter().any(|c| is_bot(*c)));
        if host_migration {
            for device in &mut loaded.devices {
                device.accepts_bot_capabilities = false;
                device.capabilities.retain(|c| !is_bot(*c));
            }
        }
        let raw_record = raw.as_object();
        let storage_needs_save = match self.storage.needs_save_after_load() {
            Some(check) => check.await?,
            None => raw_record.is_none_or(|r| !r.contains_key("displayName") || !r.contains_key("lanPortCommitted")),
        };
        let has_cap = |record: &aiden_json::Object, test: fn(Capability) -> bool| {
            record
                .get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|caps| caps.iter().any(|c| c.as_str().and_then(Capability::parse).is_some_and(test)))
        };
        let vocabulary_migration =
            raw_record.and_then(|r| r.get("devices")).and_then(Value::as_array).is_some_and(|devices| {
                devices.iter().filter_map(Value::as_object).any(|record| {
                    !record.contains_key("acceptsBotCapabilities")
                        || (record.get("acceptsBotCapabilities").and_then(Value::as_bool) != Some(true)
                            && has_cap(record, is_bot))
                        || !record.contains_key("acceptsProgressCapabilities")
                        || (record.get("acceptsProgressCapabilities").and_then(Value::as_bool) != Some(true)
                            && has_cap(record, is_progress))
                })
            });
        if storage_needs_save || vocabulary_migration || host_migration {
            self.storage.save(loaded.to_value()).await?;
        }
        self.set_cached_document(slot, loaded.clone());
        Ok(loaded)
    }

    /// `initialize()`.
    pub async fn initialize(&self) -> HostResult<StateDocument> {
        let mut slot = self.document.lock().await;
        self.load_into(&mut slot).await
    }

    /// `mutateIfChanged(operation)`: validate, save, then commit.
    pub(super) async fn mutate_if_changed<T>(
        &self,
        operation: impl FnOnce(&mut StateDocument) -> HostResult<(bool, T)>,
    ) -> HostResult<T> {
        let mut slot = self.document.lock().await;
        let mut draft = self.load_into(&mut slot).await?;
        let (changed, value) = operation(&mut draft)?;
        if !changed {
            return Ok(value);
        }
        let validated = draft.validated()?;
        self.storage.save(validated.to_value()).await?;
        self.set_cached_document(&mut slot, validated);
        Ok(value)
    }

    pub(super) fn now_ms(&self) -> i64 {
        self.deps.now()
    }

    pub(super) async fn mutate<T>(&self, operation: impl FnOnce(&mut StateDocument) -> HostResult<T>) -> HostResult<T> {
        self.mutate_if_changed(|draft| operation(draft).map(|value| (true, value))).await
    }

    /// `snapshot()`.
    pub async fn snapshot(&self) -> HostResult<StateDocument> {
        self.initialize().await
    }

    /// `deviceSupports<Capability>`: a live device that negotiated `capability` (the grant check
    /// `chat-skills-v1` and `chat-question-prompts-v1` read).
    pub async fn device_has_capability(&self, device_id: &str, capability: Capability) -> bool {
        self.snapshot().await.is_ok_and(|document| {
            document.devices.iter().any(|device| {
                device.id == device_id
                    && device.revoked_at.is_none()
                    && device.accepts_progress_capabilities
                    && device.capabilities.contains(&capability)
            })
        })
    }

    /// Test seam for the TS test that pokes the private cached document.
    #[doc(hidden)]
    pub async fn replace_cached_document_for_test(&self, document: StateDocument) {
        let mut slot = self.document.lock().await;
        self.set_cached_document(&mut slot, document);
    }

    /// `setEnabled`.
    pub async fn set_enabled(&self, enabled: bool) -> HostResult<()> {
        self.mutate(|draft| {
            draft.enabled = enabled;
            Ok(())
        })
        .await
    }

    /// `setConnectionMode`.
    pub async fn set_connection_mode(&self, mode: ConnectionMode) -> HostResult<()> {
        self.mutate(|draft| {
            draft.connection_mode = mode;
            Ok(())
        })
        .await
    }

    /// `setDisplayName`.
    pub async fn set_display_name(&self, display_name: &str) -> HostResult<()> {
        let normalized = normalize_display_name(display_name)?;
        self.mutate_if_changed(|draft| {
            if draft.display_name == normalized {
                return Ok((false, ()));
            }
            draft.display_name = normalized;
            Ok((true, ()))
        })
        .await
    }

    /// `commitLanPort`.
    pub async fn commit_lan_port(&self, lan_port: i64) -> HostResult<()> {
        if !(1..65_535).contains(&lan_port) || lan_port % 2 != 0 {
            return Err(HostError::msg("Invalid Aiden Remote listener port."));
        }
        let lan_port = u32::try_from(lan_port).map_err(|_| HostError::msg("Invalid Aiden Remote listener port."))?;
        self.mutate_if_changed(|draft| {
            if draft.lan_port == lan_port && draft.lan_port_committed {
                return Ok((false, ()));
            }
            draft.lan_port = lan_port;
            draft.lan_port_committed = true;
            Ok((true, ()))
        })
        .await
    }

    /// `listDevices()`: paired devices only.
    pub async fn list_devices(&self) -> HostResult<Vec<DeviceProjection>> {
        let document = self.snapshot().await?;
        Ok(document.devices.iter().filter(|d| d.device_type.is_paired()).map(project_device).collect())
    }

    /// `listAgentApps()`.
    pub async fn list_agent_apps(&self) -> HostResult<Vec<AgentAppProjection>> {
        let document = self.snapshot().await?;
        Ok(document.devices.iter().filter(|d| d.device_type == DeviceType::Agent).map(project_agent_app).collect())
    }

    /// `mcpServerSettings()`.
    pub async fn mcp_server_settings(&self) -> HostResult<McpServerSettings> {
        Ok(self.snapshot().await?.mcp_server.unwrap_or_default())
    }

    /// `setMcpServerEnabled`.
    pub async fn set_mcp_server_enabled(&self, enabled: bool) -> HostResult<()> {
        self.mutate_if_changed(|draft| {
            if draft.mcp_server.is_some_and(|m| m.enabled) == enabled {
                return Ok((false, ()));
            }
            let port = draft.mcp_server.and_then(|m| m.port);
            draft.mcp_server = Some(McpServerSettings { enabled, port });
            Ok((true, ()))
        })
        .await
    }

    /// `commitMcpServerPort`.
    pub async fn commit_mcp_server_port(&self, port: i64) -> HostResult<()> {
        if !is_valid_mcp_server_port(port) {
            return Err(HostError::msg("Invalid MCP server port."));
        }
        let port = u32::try_from(port).map_err(|_| HostError::msg("Invalid MCP server port."))?;
        self.mutate_if_changed(|draft| {
            if draft.mcp_server.and_then(|m| m.port) == Some(port) {
                return Ok((false, ()));
            }
            let enabled = draft.mcp_server.is_some_and(|m| m.enabled);
            draft.mcp_server = Some(McpServerSettings { enabled, port: Some(port) });
            Ok((true, ()))
        })
        .await
    }

    /// `issueAgentApp`.
    pub async fn issue_agent_app(&self, name: &str, access: AgentAccess) -> HostResult<(String, AgentAppProjection)> {
        if !bounded_str(name, 80) {
            return Err(HostError::msg("Invalid outside app metadata."));
        }
        let (credential, device) = self
            .create_credential(CredentialSpec {
                name: normalize_display_name(name)?,
                device_type: DeviceType::Agent,
                client_version: AGENT_CLIENT_VERSION.to_owned(),
                capabilities: agent_capabilities(access),
                accepts_bot: false,
                accepts_progress: false,
                authorize_commit: None,
            })
            .await?;
        Ok((credential, project_agent_app(&device)))
    }

    /// `updateDeviceName`.
    pub async fn update_device_name(&self, device_id: &str, name: &str) -> HostResult<Option<DeviceProjection>> {
        if !bounded_str(device_id, 128) {
            return Ok(None);
        }
        let normalized = normalize_display_name(name)?;
        self.mutate_if_changed(|draft| {
            let Some(device) = draft.devices.iter_mut().find(|d| d.id == device_id) else {
                return Ok((false, None));
            };
            if device.revoked_at.is_some() {
                return Ok((false, None));
            }
            if device.name == normalized {
                return Ok((false, Some(project_device(device))));
            }
            device.name = normalized;
            Ok((true, Some(project_device(device))))
        })
        .await
    }

    /// `upgradeDeviceCapabilities(deviceId, accepts)`; unknown strings reject the upgrade.
    pub async fn upgrade_device_capabilities(
        &self,
        device_id: &str,
        accepts: &[&str],
    ) -> HostResult<Option<DeviceProjection>> {
        let mut unique = HashSet::new();
        let parsed: Option<Vec<Capability>> = accepts.iter().map(|a| Capability::parse(a)).collect();
        let Some(accepts) = parsed else { return Ok(None) };
        if !bounded_str(device_id, 128)
            || accepts.is_empty()
            || accepts.len() > NEGOTIABLE_CAPABILITIES.len()
            || !accepts.iter().all(|c| unique.insert(*c))
            || accepts.iter().any(|c| {
                !is_progress(*c) && !is_simulator(*c) && !is_mobile_simulator(*c) && !is_host(*c) && !is_opt_in(*c)
            })
        {
            return Ok(None);
        }
        self.mutate_if_changed(|draft| {
            let Some(device) = draft.devices.iter_mut().find(|d| d.id == device_id) else {
                return Ok((false, None));
            };
            if device.revoked_at.is_some() || device.device_type == DeviceType::Agent {
                return Ok((false, None));
            }
            let ty = device.device_type;
            if (accepts.iter().any(|c| is_simulator(*c)) && !ty.is_desktop())
                || (accepts.iter().any(|c| is_mobile_simulator(*c)) && !ty.is_mobile())
                || accepts.iter().any(|c| is_host(*c) && !may_hold_host_capability(Some(ty), *c))
            {
                return Ok((false, None));
            }
            let additions: Vec<Capability> =
                accepts.iter().copied().filter(|c| !device.capabilities.contains(c)).collect();
            let accepts_progress = accepts.iter().any(|c| is_progress(*c));
            if additions.is_empty() && (!accepts_progress || device.accepts_progress_capabilities) {
                return Ok((false, Some(project_device(device))));
            }
            device.capabilities.extend(additions);
            if accepts_progress {
                device.accepts_progress_capabilities = true;
            }
            Ok((true, Some(project_device(device))))
        })
        .await
    }

    /// `issueDevice`.
    pub async fn issue_device(&self, input: IssueDeviceInput) -> HostResult<IssuedCredential> {
        let device_type = input.device_type.filter(|t| t.is_paired());
        let (Some(device_type), true, true) =
            (device_type, bounded_str(&input.name, 80), bounded_str(&input.client_version, 40))
        else {
            return Err(HostError::msg("Invalid pairing device metadata."));
        };
        let capabilities = parse_capability_list(input.capabilities.as_deref().unwrap_or(LEGACY_CAPABILITIES));
        let invalid = match &capabilities {
            None => true,
            Some(caps) => {
                (!input.accepts_bot_capabilities && caps.iter().any(|c| is_bot(*c)))
                    || (!input.accepts_progress_capabilities && caps.iter().any(|c| is_progress(*c)))
                    || (!device_type.is_desktop() && caps.iter().any(|c| is_simulator(*c) || is_host(*c)))
                    || caps.iter().any(|c| is_mobile_simulator(*c))
                    || (!self.policy.bot_capabilities_supported()
                        && (input.accepts_bot_capabilities || caps.iter().any(|c| is_bot(*c))))
            }
        };
        let (false, Some(capabilities)) = (invalid, capabilities) else {
            return Err(HostError::msg("Invalid device capabilities."));
        };
        let (credential, device) = self
            .create_credential(CredentialSpec {
                name: input.name,
                device_type,
                client_version: input.client_version,
                capabilities,
                accepts_bot: input.accepts_bot_capabilities,
                accepts_progress: input.accepts_progress_capabilities,
                authorize_commit: input.authorize_commit,
            })
            .await?;
        Ok(IssuedCredential { credential, device: project_device(&device) })
    }

    async fn create_credential(&self, spec: CredentialSpec) -> HostResult<(String, StoredDevice)> {
        let credential = b64url(&self.deps.random_bytes(32)?);
        let salt = self.deps.random_bytes(32)?;
        let digest = self.deps.derive_credential_digest(credential.clone(), salt.clone()).await?;
        if digest.len() != 32 {
            return Err(HostError::msg("Aiden Remote credential derivation failed."));
        }
        let now = self.deps.now();
        let device = StoredDevice {
            id: format!("device_{}", b64url(&self.deps.random_bytes(24)?)),
            name: spec.name,
            device_type: spec.device_type,
            client_version: spec.client_version,
            lookup_digest: aiden_remote_crypto::credential_lookup_digest(&credential),
            credential_salt: b64url(&salt),
            credential_digest: b64url(&digest),
            capabilities: spec.capabilities,
            unserved_capabilities: Vec::new(),
            accepts_bot_capabilities: spec.accepts_bot,
            accepts_progress_capabilities: spec.accepts_progress,
            created_at: now,
            last_seen_at: 0,
            revoked_at: None,
            push: None,
        };
        let authorize = spec.authorize_commit;
        let stored = device.clone();
        self.mutate(move |draft| {
            if let Some(authorize) = &authorize
                && !authorize()
            {
                return Err(ServiceError::new(
                    ErrorCode::PairingClosed,
                    "This pairing window was closed before the device was created.",
                    403,
                )
                .into());
            }
            let agent = stored.device_type == DeviceType::Agent;
            let active = draft
                .devices
                .iter()
                .filter(|d| d.revoked_at.is_none() && (d.device_type == DeviceType::Agent) == agent)
                .count();
            if active >= if agent { MAX_AGENT_APPS } else { MAX_DEVICES } {
                return Err(HostError::msg(if agent {
                    "Aiden outside app capacity reached."
                } else {
                    "Aiden Remote device capacity reached."
                }));
            }
            if draft.devices.len() >= MAX_RETAINED_DEVICES {
                let index = draft
                    .devices
                    .iter()
                    .position(|d| d.revoked_at.is_some())
                    .ok_or_else(|| HostError::msg("Aiden Remote device capacity reached."))?;
                draft.devices.remove(index);
            }
            draft.devices.push(stored);
            Ok(())
        })
        .await?;
        Ok((credential, device))
    }

    async fn derive_credential_digest_coalesced(
        &self,
        credential: &str,
        salt: Vec<u8>,
        salt_b64: &str,
    ) -> HostResult<Vec<u8>> {
        loop {
            match self.auth_cache.claim_derivation(salt_b64, credential) {
                DerivationClaim::Bypass => {
                    return self.deps.derive_credential_digest(credential.to_owned(), salt).await;
                }
                DerivationClaim::Join(mut rx) => loop {
                    if let Some(result) = rx.borrow().clone() {
                        return result;
                    }
                    if rx.changed().await.is_err() {
                        if let Some(result) = rx.borrow().clone() {
                            return result;
                        }
                        break;
                    }
                },
                DerivationClaim::Lead { key, sender } => {
                    let guard = DerivationGuard::new(&self.auth_cache, key, sender);
                    let result = self.deps.derive_credential_digest(credential.to_owned(), salt).await;
                    guard.settle(result.clone());
                    return result;
                }
            }
        }
    }

    fn build_authenticated_device(&self, device: &StoredDevice) -> Option<AuthenticatedDevice> {
        let accepts_bot = self.policy.bot_capabilities_supported() && device.accepts_bot_capabilities;
        let capabilities = filter_persisted_capabilities(
            &device.capabilities,
            accepts_bot,
            device.accepts_progress_capabilities,
            device.device_type,
        )?;
        Some(AuthenticatedDevice {
            id: device.id.clone(),
            name: device.name.clone(),
            device_type: device.device_type,
            capabilities,
            accepts_bot_capabilities: accepts_bot,
            accepts_progress_capabilities: device.accepts_progress_capabilities,
            revoked: device.revoked_at.is_some(),
        })
    }

    /// `authenticate(credential)`.
    pub async fn authenticate(&self, credential: &str) -> HostResult<Option<AuthenticatedDevice>> {
        if !is_digest_string(credential) {
            return Ok(None);
        }
        let document = self.snapshot().await?;
        let lookup = aiden_remote_crypto::credential_lookup_digest(credential);
        let Some(device) = document.devices.iter().find(|d| d.lookup_digest == lookup) else {
            return Ok(None);
        };
        let blocked = self.is_device_blocked(&device.id);
        let cache_hit = self.auth_cache.verify_cached(device, credential, blocked);
        if !cache_hit {
            let salt = aiden_remote_crypto::decode_base64url_exact(&device.credential_salt, 32);
            let stored = aiden_remote_crypto::decode_base64url_exact(&device.credential_digest, 32);
            let (Some(salt), Some(stored)) = (salt, stored) else { return Ok(None) };
            let actual = self.derive_credential_digest_coalesced(credential, salt, &device.credential_salt).await?;
            if !aiden_remote_crypto::constant_time_eq(&stored, &actual) {
                return Ok(None);
            }
            let blocked_now = self.is_device_blocked(&device.id);
            self.auth_cache.remember(device, credential, blocked_now);
        }
        let now = self.deps.now();
        let blocked_now = self.is_device_blocked(&device.id);
        let needs_last_seen = device.revoked_at.is_none()
            && !blocked_now
            && (device.last_seen_at == 0 || now - device.last_seen_at >= LAST_SEEN_WRITE_INTERVAL_MS);
        if !needs_last_seen && !blocked_now && device.revoked_at.is_none() {
            return Ok(self.build_authenticated_device(device));
        }
        let device_id = device.id.clone();
        self.mutate_if_changed(|draft| {
            let Some(current) = draft.devices.iter_mut().find(|d| d.id == device_id) else {
                return Ok((false, None));
            };
            let Some(mut authenticated) = self.build_authenticated_device(current) else {
                return Ok((false, None));
            };
            if self.is_device_blocked(&current.id) {
                authenticated.revoked = true;
            }
            let persist = !authenticated.revoked
                && (current.last_seen_at == 0 || now - current.last_seen_at >= LAST_SEEN_WRITE_INTERVAL_MS);
            if persist {
                current.last_seen_at = now;
            }
            Ok((persist, Some(authenticated)))
        })
        .await
    }

    /// `acquireDeviceAuthorization(deviceId, tracksMutationDrain)`: synchronous fence.
    pub fn acquire_device_authorization(
        &self,
        device_id: &str,
        tracks_mutation_drain: bool,
    ) -> HostResult<DeviceAuthorization> {
        let mut fence = lock(&self.fence);
        if fence.blocked.contains(device_id) {
            return Err(credential_revoked());
        }
        if tracks_mutation_drain {
            *fence.active.entry(device_id.to_owned()).or_insert(0) += 1;
        }
        Ok(DeviceAuthorization {
            fence: Arc::clone(&self.fence),
            device_id: device_id.to_owned(),
            tracks: tracks_mutation_drain,
            released: false,
        })
    }

    /// Whether new work for this device is fenced off.
    pub fn is_device_blocked(&self, device_id: &str) -> bool {
        lock(&self.fence).blocked.contains(device_id)
    }

    async fn wait_for_device_authorizations(&self, device_id: &str) {
        let receiver = {
            let mut fence = lock(&self.fence);
            if fence.active.get(device_id).copied().unwrap_or(0) == 0 {
                return;
            }
            let (sender, receiver) = oneshot::channel();
            fence.waiters.entry(device_id.to_owned()).or_default().push(sender);
            receiver
        };
        let _ignored = receiver.await;
    }

    /// `revokeDevice(deviceId)`: blocks new work synchronously (before the returned future is
    /// polled, like the TS call), persists `revokedAt`, then drains admitted work. Concurrent calls
    /// for one device share the in-flight revocation.
    ///
    /// A TS promise always runs to completion; a Rust future can be dropped mid-write. The leader
    /// therefore clears its shared entry on drop, and a joiner whose leader vanished without a
    /// result retries as the new leader, so a later call still persists `revokedAt`.
    pub fn revoke_device(&self, device_id: &str) -> impl std::future::Future<Output = HostResult<bool>> + Send + '_ {
        let start = if bounded_str(device_id, 128) { Some(self.claim_revocation(device_id)) } else { None };
        let device_id = device_id.to_owned();
        async move {
            let Some(mut start) = start else { return Ok(false) };
            loop {
                match start {
                    RevocationStart::Join(mut receiver) => loop {
                        if let Some(result) = receiver.borrow().clone() {
                            return result;
                        }
                        if receiver.changed().await.is_err() {
                            if let Some(result) = receiver.borrow().clone() {
                                return result;
                            }
                            // The leader was dropped before it settled: take over.
                            start = self.claim_revocation(&device_id);
                            break;
                        }
                    },
                    RevocationStart::Lead(sender) => {
                        let leader = RevocationLeader { registry: self, device_id: &device_id, sender: Some(sender) };
                        let result = self.revoke_inner(&device_id).await;
                        leader.settle(result.clone());
                        return result;
                    }
                }
            }
        }
    }

    /// Joins the in-flight revocation for `device_id`, or registers a new one, raises the fence,
    /// and leads it.
    fn claim_revocation(&self, device_id: &str) -> RevocationStart {
        let mut pending = self.pending_revocations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(receiver) = pending.get(device_id) {
            // A leader that vanished without settling leaves a closed channel with no result.
            let abandoned = receiver.has_changed().is_err() && receiver.borrow().is_none();
            if !abandoned {
                return RevocationStart::Join(receiver.clone());
            }
        }
        let (sender, receiver) = watch::channel(None);
        pending.insert(device_id.to_owned(), receiver);
        drop(pending);
        self.begin_revocation(device_id);
        RevocationStart::Lead(sender)
    }

    /// Raises the synchronous revocation fence for a device and evicts its cached credential
    /// before revocation is acknowledged.
    pub fn begin_revocation(&self, device_id: &str) {
        self.auth_cache.evict(device_id);
        lock(&self.fence).blocked.insert(device_id.to_owned());
    }

    async fn revoke_inner(&self, device_id: &str) -> HostResult<bool> {
        let now = self.deps.now();
        let status = self
            .mutate(|draft| {
                Ok(match draft.devices.iter_mut().find(|d| d.id == device_id) {
                    None => RevokeStatus::Missing,
                    Some(device) if device.revoked_at.is_some() => RevokeStatus::AlreadyRevoked,
                    Some(device) => {
                        device.revoked_at = Some(now);
                        // A removed phone gets no more alerts.
                        device.push = None;
                        RevokeStatus::Revoked
                    }
                })
            })
            .await;
        let status = match status {
            Ok(status) => status,
            Err(error) => {
                lock(&self.fence).blocked.remove(device_id);
                return Err(error);
            }
        };
        if matches!(status, RevokeStatus::Missing) {
            lock(&self.fence).blocked.remove(device_id);
            return Ok(false);
        }
        self.wait_for_device_authorizations(device_id).await;
        Ok(matches!(status, RevokeStatus::Revoked))
    }

    /// `setTailscaleOwnership`.
    pub async fn set_tailscale_ownership(&self, ownership: Option<TailscaleOwnership>) -> HostResult<()> {
        self.mutate(|draft| {
            draft.tailscale_ownership = ownership;
            Ok(())
        })
        .await
    }

    /// `beginTailscalePendingOutcome`.
    pub async fn begin_tailscale_pending_outcome(&self, outcome: &Value) -> HostResult<()> {
        let validated = parse_pending_outcome(Some(outcome))?
            .ok_or_else(|| HostError::msg("Invalid pending Tailscale outcome."))?;
        self.mutate(|draft| {
            if draft.tailscale_pending_outcome.is_some() {
                return Err(HostError::msg("tailscale_reconciliation_required"));
            }
            draft.tailscale_pending_outcome = Some(validated);
            Ok(())
        })
        .await
    }

    /// `clearTailscalePendingOutcome`.
    pub async fn clear_tailscale_pending_outcome(&self) -> HostResult<()> {
        self.mutate(|draft| {
            draft.tailscale_pending_outcome = None;
            Ok(())
        })
        .await
    }

    /// `commitTailscaleOutcome`.
    pub async fn commit_tailscale_outcome(&self, ownership: Option<TailscaleOwnership>) -> HostResult<()> {
        self.mutate(|draft| {
            draft.tailscale_ownership = ownership;
            draft.tailscale_pending_outcome = None;
            Ok(())
        })
        .await
    }

    /// `addApprovedRoot(root, assertCurrent)`.
    pub async fn add_approved_root(
        &self,
        root: &ApprovedRoot,
        assert_current: &(dyn Fn() -> HostResult<()> + Sync),
    ) -> HostResult<()> {
        let object = root.to_object();
        if parse_approved_root(&Value::Object(object.clone())).is_none() {
            return Err(HostError::msg("Invalid approved root."));
        }
        self.mutate(|draft| {
            assert_current()?;
            if draft.approved_roots.len() >= MAX_APPROVED_ROOTS {
                return Err(HostError::msg("Aiden Remote approved-root capacity reached."));
            }
            let existing: Vec<ApprovedRoot> =
                draft.approved_roots.iter().filter_map(ApprovedRoot::from_object).collect();
            if existing.iter().any(|c| c.id == root.id) {
                return Err(HostError::msg("This approved root already exists."));
            }
            if existing.iter().any(|c| {
                if !root.bots_only && c.bots_only && c.folder_path != root.folder_path {
                    return false;
                }
                contains(&c.folder_path, &root.folder_path) || contains(&root.folder_path, &c.folder_path)
            }) {
                return Err(HostError::msg("This folder would overlap an existing approved root."));
            }
            draft.approved_roots.push(object);
            Ok(())
        })
        .await
    }

    /// `approveRootForPhones`.
    pub async fn approve_root_for_phones(&self, root_id: &str) -> HostResult<ApprovedRoot> {
        self.mutate(|draft| {
            let root = draft
                .approved_roots
                .iter_mut()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(root_id))
                .ok_or_else(|| HostError::msg("This approved root is no longer available."))?;
            root.remove("botsOnly");
            root.remove("botGrantOperationId");
            ApprovedRoot::from_object(root).ok_or_else(|| HostError::msg("Invalid approved root."))
        })
        .await
    }

    /// `removeApprovedRoot(rootId, ownedBy?)`.
    pub async fn remove_approved_root(&self, root_id: &str, owned_by: Option<&str>) -> HostResult<bool> {
        if !bounded_str(root_id, 128) {
            return Ok(false);
        }
        self.mutate(|draft| {
            let Some(index) =
                draft.approved_roots.iter().position(|r| r.get("id").and_then(Value::as_str) == Some(root_id))
            else {
                return Ok(false);
            };
            if let Some(owner) = owned_by {
                let root = &draft.approved_roots[index];
                if root.get("botGrantOperationId").and_then(Value::as_str) != Some(owner)
                    || root.get("botsOnly").and_then(Value::as_bool) != Some(true)
                {
                    return Ok(false);
                }
            }
            draft.approved_roots.remove(index);
            Ok(true)
        })
        .await
    }
}

struct CredentialSpec {
    name: String,
    device_type: DeviceType,
    client_version: String,
    capabilities: Vec<Capability>,
    accepts_bot: bool,
    accepts_progress: bool,
    authorize_commit: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}
