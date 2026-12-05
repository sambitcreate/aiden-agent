//! `aiden-remote-revocation.ts`: the main-process device revocation transaction.

use crate::HostResult;
use crate::state::StateRegistry;
use crate::streams::StreamService;

/// Per-device resources a revocation cleans up (`chats`, `workspaceOwners`).
pub trait DeviceResource: Send + Sync {
    /// Drops everything the device owns.
    fn revoke_device(&self, device_id: &str);
}

/// `AidenRemoteRevocationResources`.
pub struct RevocationResources<'a> {
    /// Device state.
    pub state: &'a StateRegistry,
    /// Run streams.
    pub streams: Option<&'a StreamService>,
    /// Chat subscriptions.
    pub chats: Option<&'a dyn DeviceResource>,
    /// Workspace owners.
    pub workspace_owners: &'a dyn DeviceResource,
}

/// `revokeAidenRemoteRuntimeDevice`: device state is committed first so a crash can never revive
/// the credential; cleanup is retried even for an already-revoked device, and stream-journal
/// durability is part of success. Returns whether this call revoked the device.
pub async fn revoke_runtime_device(resources: &RevocationResources<'_>, device_id: &str) -> HostResult<bool> {
    let newly_revoked = resources.state.revoke_device(device_id).await?;
    let snapshot = resources.state.snapshot().await?;
    let revoked = snapshot.devices.iter().any(|d| d.id == device_id && d.revoked_at.is_some());
    if !revoked {
        return Ok(false);
    }
    if let Some(chats) = resources.chats {
        chats.revoke_device(device_id);
    }
    resources.workspace_owners.revoke_device(device_id);
    if let Some(streams) = resources.streams {
        streams.revoke_device(device_id).await?;
    }
    Ok(newly_revoked)
}
