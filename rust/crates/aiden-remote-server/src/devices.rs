//! The device registry seam and the authentication rules (`authenticateCredential`,
//! `negotiatedDeviceCapabilities`, `servedDeviceCapabilities`, `advertisedServerCapabilities`).

use std::collections::BTreeSet;
use std::sync::Arc;

use aiden_remote_host::pairing::PairingHooks;
use aiden_remote_host::state::document::DeviceType;
use aiden_remote_host::state::registry::{AuthenticatedDevice, StateRegistry};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::tokens::{
    BOT_CAPABILITIES, HOST_CAPABILITIES, LEGACY_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES, PROGRESS_CAPABILITIES,
};
use aiden_remote_proto::{Capability, ErrorCode};

/// A held authorization; dropping it releases the revocation fence.
pub type Authorization = Box<dyn Send + Sync>;

/// What the router needs from the device registry (`AidenRemoteRouterDeviceRegistry`).
pub trait Devices: Send + Sync {
    /// `authenticate(credential)`.
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>>;
    /// `acquireDeviceAuthorization(deviceId, tracksMutationDrain)`: the synchronous fence.
    fn acquire(&self, device_id: &str, tracks_mutation: bool) -> HostResult<Authorization>;
    /// `updateDeviceName`: the stored name, or `None` when the device is gone or revoked.
    fn update_device_name<'a>(&'a self, device_id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>>;
    /// `upgradeDeviceCapabilities`: the stored grants, or `None` when refused.
    fn upgrade_capabilities<'a>(
        &'a self,
        device_id: &'a str,
        accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>>;
}

impl Devices for StateRegistry {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        Box::pin(StateRegistry::authenticate(self, credential))
    }

    fn acquire(&self, device_id: &str, tracks_mutation: bool) -> HostResult<Authorization> {
        self.acquire_device_authorization(device_id, tracks_mutation).map(|held| Box::new(held) as Authorization)
    }

    fn update_device_name<'a>(&'a self, device_id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        Box::pin(async move { Ok(StateRegistry::update_device_name(self, device_id, name).await?.map(|d| d.name)) })
    }

    fn upgrade_capabilities<'a>(
        &'a self,
        device_id: &'a str,
        accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        Box::pin(async move {
            let accepts: Vec<&str> = accepts.iter().map(String::as_str).collect();
            Ok(StateRegistry::upgrade_device_capabilities(self, device_id, &accepts).await?.map(|d| d.capabilities))
        })
    }
}

impl<T: Devices + ?Sized> Devices for Arc<T> {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        (**self).authenticate(credential)
    }
    fn acquire(&self, device_id: &str, tracks_mutation: bool) -> HostResult<Authorization> {
        (**self).acquire(device_id, tracks_mutation)
    }
    fn update_device_name<'a>(&'a self, device_id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        (**self).update_device_name(device_id, name)
    }
    fn upgrade_capabilities<'a>(
        &'a self,
        device_id: &'a str,
        accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        (**self).upgrade_capabilities(device_id, accepts)
    }
}

/// An authenticated device with its negotiated grants.
#[derive(Debug, Clone)]
pub struct Device {
    /// Device id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Device type.
    pub device_type: DeviceType,
    /// Negotiated grants in stored order.
    pub capabilities: Vec<Capability>,
    /// `acceptsBotCapabilities`.
    pub accepts_bot: bool,
    /// `acceptsProgressCapabilities`.
    pub accepts_progress: bool,
}

impl Device {
    /// `device.capabilities.has(capability)`.
    pub fn has(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// `isDesktopDevice`.
    pub fn is_desktop(&self) -> bool {
        self.device_type.is_desktop()
    }
}

/// `capability_denied`.
pub fn capability_denied() -> HostError {
    HostError::service(ErrorCode::CapabilityDenied, "This device does not have access to that Aiden capability.", 403)
}

fn is_phone_run(capability: Capability) -> bool {
    aiden_remote_host::state::document::is_phone_run(capability)
}

/// `negotiatedDeviceCapabilities(device)`.
pub fn negotiated_capabilities(device: &AuthenticatedDevice) -> Vec<Capability> {
    let desktop = device.device_type.is_desktop();
    let mobile = device.device_type.is_mobile();
    device
        .capabilities
        .iter()
        .copied()
        .filter(|c| !BOT_CAPABILITIES.contains(c) || device.accepts_bot_capabilities)
        .filter(|c| !PROGRESS_CAPABILITIES.contains(c) || device.accepts_progress_capabilities)
        .filter(|c| {
            (*c != Capability::SimulatorsControl && !HOST_CAPABILITIES.contains(c)) || desktop || is_phone_run(*c)
        })
        .filter(|c| !MOBILE_SIMULATOR_CAPABILITIES.contains(c) || mobile)
        .collect()
}

/// `isChatAudience(id)`: a lead chat's internal audience.
pub fn is_chat_audience(id: &str) -> bool {
    id.starts_with("chat:")
}

/// What the router checks before authenticating (`authenticateCredential`'s header half).
pub struct Credentials<'a> {
    /// `Aiden-Protocol-Version` values.
    pub protocol_version: Option<&'a str>,
    /// `Authorization`.
    pub authorization: Option<&'a str>,
}

fn bearer(authorization: Option<&str>) -> Option<&str> {
    let token = authorization?.strip_prefix("Bearer ")?;
    (token.len() == 43 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).then_some(token)
}

/// `authenticateCredential(request, devices, capability)`: `required` lists grants of which the
/// device must hold at least one (none: any live device).
pub async fn authenticate(
    devices: &dyn Devices,
    credentials: &Credentials<'_>,
    required: &[Capability],
) -> HostResult<Device> {
    if credentials.protocol_version != Some("1") {
        return Err(aiden_remote_host::ServiceError::new(
            ErrorCode::InvalidRequest,
            "Aiden-Protocol-Version must be 1.",
            400,
        )
        .detail("minimumClientVersion", "1")
        .into());
    }
    let Some(credential) = bearer(credentials.authorization) else {
        return Err(HostError::service(
            ErrorCode::AuthenticationRequired,
            "Pair this device in Aiden Settings before connecting.",
            401,
        ));
    };
    let device = devices.authenticate(credential).await?;
    let Some(device) = device.filter(|d| d.device_type != DeviceType::Agent && !is_chat_audience(&d.id)) else {
        return Err(HostError::service(
            ErrorCode::AuthenticationRequired,
            "This device credential is not valid for this Aiden installation.",
            401,
        ));
    };
    if device.revoked {
        return Err(HostError::service(
            ErrorCode::CredentialRevoked,
            "This device was revoked in Aiden Settings.",
            403,
        ));
    }
    let capabilities = negotiated_capabilities(&device);
    if !required.is_empty() && !required.iter().any(|c| capabilities.contains(c)) {
        return Err(capability_denied());
    }
    Ok(Device {
        id: device.id,
        name: device.name,
        device_type: device.device_type,
        capabilities,
        accepts_bot: device.accepts_bot_capabilities,
        accepts_progress: device.accepts_progress_capabilities,
    })
}

/// The legacy grants v0.1 serves: `/server`, chats, turns and streams, approvals and the
/// workspace list.
pub const V0_1_LEGACY: &[Capability] = &[
    Capability::ServerRead,
    Capability::ChatRead,
    Capability::ChatWrite,
    Capability::ApprovalRespond,
    Capability::WorkspaceRead,
];

/// What this host serves beyond the legacy grants. v0.1 wires stream replay only, so the one
/// opt-in it offers is `stream:snapshot-reasons` (TS `streamSnapshotReasonsWired`).
#[derive(Debug, Clone, Copy, Default)]
pub struct HostSupport {
    /// Streams and chats are wired.
    pub stream_replay: bool,
    /// Bot routes are wired.
    pub bots: bool,
    /// Chat skills are wired (`supportsSkills`): `skills:invoke` is offered to progress-aware devices.
    pub skills: bool,
    /// The stream service has a host question responder (`supportsQuestionPrompts`):
    /// `questions:respond` is offered to progress-aware devices.
    pub questions: bool,
}

impl HostSupport {
    /// The opt-in grants this host offers, in `/server` advertisement order.
    pub fn opt_ins(&self) -> Vec<Capability> {
        if self.stream_replay { vec![Capability::StreamSnapshotReasons] } else { Vec::new() }
    }

    /// The legacy grants whose routes v0.1 wires. Electron advertises every legacy grant; a
    /// phone that negotiated `schedule:read`, `files:read` or `git:read` would load those
    /// surfaces and show their unavailable errors, so this host advertises only these.
    pub fn serves_legacy(&self, capability: Capability) -> bool {
        V0_1_LEGACY.contains(&capability)
    }

    /// The progress grants this host serves (`progressCapabilitySupported`), in
    /// `AIDEN_REMOTE_PROGRESS_CAPABILITIES` order.
    pub fn progress(&self) -> Vec<Capability> {
        let mut out = Vec::new();
        if self.questions {
            out.push(Capability::QuestionsRespond);
        }
        if self.skills {
            out.push(Capability::SkillsInvoke);
        }
        out
    }

    /// `progressCapabilitySupported(capability)` for pairing: only a grant `/server` offers.
    pub fn offers(&self, capability: Capability) -> bool {
        self.opt_ins().contains(&capability) || self.progress().contains(&capability)
    }
}

/// The state registry's host policy for a host that serves no Bot routes (v0.1).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoBots;

impl aiden_remote_host::state::StateHostPolicy for NoBots {
    fn bot_capabilities_supported(&self) -> bool {
        false
    }
}

/// The state registry's host policy for a host whose platform may have Bots
/// (`hostPlatformCapabilities().bots`). Where it has none, saved Bot grants are dropped on load.
#[derive(Debug, Clone, Copy)]
pub struct HostBots {
    pub supported: bool,
}

impl aiden_remote_host::state::StateHostPolicy for HostBots {
    fn bot_capabilities_supported(&self) -> bool {
        self.supported
    }
}

/// Pairing hooks that grant only what this host serves: Bots only where it has them, and of the
/// opt-ins only those [`HostSupport::opt_ins`] lists.
pub fn pairing_hooks(support: HostSupport, display_name: Arc<dyn Fn() -> String + Send + Sync>) -> PairingHooks {
    PairingHooks {
        display_name,
        bot_capabilities_supported: Arc::new(move || support.bots),
        host_capabilities_supported: Arc::new(|| false),
        progress_capability_supported: Arc::new(move |capability| support.offers(capability)),
        ..PairingHooks::default()
    }
}

/// What a pairing device may be given beyond the grants every device gets: only what `/server`
/// offers, whether it pairs by code or by a connection request.
#[derive(Clone)]
pub(crate) struct PairingGrants {
    /// `hostCapabilitiesSupported`: host-wide run authority for a computer, only where it is
    /// served (`hostFeed && hostRuns && chats`, either host-feed seam).
    pub(crate) host: Arc<dyn Fn() -> bool + Send + Sync>,
    /// `progressCapabilitySupported`.
    pub(crate) progress: Arc<dyn Fn(Capability) -> bool + Send + Sync>,
}

impl PairingGrants {
    pub(crate) fn of(extensions: &crate::router::RouterExtensions, support: HostSupport, chats: bool) -> Self {
        let feed = extensions.host_feed.is_some() || extensions.host_feed_live.is_some();
        let host = chats && feed && extensions.host_runs.is_some();
        let mut progress = support.progress();
        progress.extend_from_slice(&extensions.progress);
        if extensions.app_controls.is_some() {
            progress.extend([Capability::AppControlsRead, Capability::AppControlsRespond]);
        }
        Self { host: Arc::new(move || host), progress: Arc::new(move |capability| progress.contains(&capability)) }
    }
}

/// `AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES`: the Bot display and route opt-ins.
pub fn is_bot_opt_in(capability: Capability) -> bool {
    capability.as_str().starts_with("bot:") && aiden_remote_proto::tokens::OPT_IN_CAPABILITIES.contains(&capability)
}

/// `receivesServerCapabilities(device)`.
pub fn receives_server_capabilities(device: &Device) -> bool {
    device.accepts_bot || device.accepts_progress
}

/// `advertisedServerCapabilities(device, dependencies)`: legacy grants, Bot grants for a Bot-aware
/// device, then the wired opt-ins. No progress grant is served in v0.1.
pub fn advertised_server_capabilities(device: &Device, support: HostSupport) -> Vec<Capability> {
    let mut out: Vec<Capability> = LEGACY_CAPABILITIES.iter().copied().filter(|c| support.serves_legacy(*c)).collect();
    if device.accepts_bot && support.bots {
        out.extend_from_slice(BOT_CAPABILITIES);
    }
    out.extend(support.opt_ins());
    if device.accepts_progress {
        out.extend(support.progress());
    }
    out
}

/// `servedDeviceCapabilities(device, capabilities, dependencies)`.
pub fn served_capabilities(device: &Device, capabilities: &[Capability], support: HostSupport) -> Vec<Capability> {
    let advertised: BTreeSet<&'static str> =
        advertised_server_capabilities(device, support).into_iter().map(Capability::as_str).collect();
    if receives_server_capabilities(device) {
        return capabilities.iter().copied().filter(|c| advertised.contains(c.as_str())).collect();
    }
    capabilities
        .iter()
        .copied()
        .filter(|c| !PROGRESS_CAPABILITIES.contains(c))
        .filter(|c| !is_bot_opt_in(*c) || advertised.contains(c.as_str()))
        .collect()
}
