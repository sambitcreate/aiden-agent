//! A phone's push registration in the device document (contract revision 76): where its alerts go
//! and the key its previews are sealed with. It exists only while the phone is paired.

use aiden_json::Value;
use aiden_remote_proto::push::PushRegistration;
use aiden_remote_proto::time::{is_js_date, iso_millis};
use aiden_remote_proto::{Capability, ErrorCode};

use super::registry::StateRegistry;
use crate::error::{HostError, HostResult};

/// `StoredAidenRemotePush`. The registration's `Debug` hides its token and key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPush {
    /// What the phone sent.
    pub registration: PushRegistration,
    /// When it was saved (ISO).
    pub updated_at: String,
}

impl StoredPush {
    /// `parseStoredPush(value)`.
    pub fn parse(value: &Value) -> Option<Self> {
        let mut record = value.as_object()?.clone();
        let updated_at = record.remove("updatedAt")?.as_str().filter(|at| is_js_date(at))?.to_owned();
        let registration = PushRegistration::parse(&Value::Object(record)).ok()?;
        Some(Self { registration, updated_at })
    }

    pub(super) fn to_value(&self) -> Value {
        let mut out = self.registration.to_object();
        out.insert("updatedAt", self.updated_at.as_str().into());
        Value::Object(out)
    }
}

/// A paired phone that asked for alerts (`listPushDevices()`'s entries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushDevice {
    /// Device id.
    pub device_id: String,
    /// Its stored grants.
    pub capabilities: Vec<Capability>,
    /// Its registration.
    pub push: StoredPush,
}

impl StateRegistry {
    /// `setDevicePush(deviceId, push)`: only a live paired phone may register.
    pub async fn set_device_push(&self, device_id: &str, registration: PushRegistration) -> HostResult<StoredPush> {
        let updated_at =
            iso_millis(self.now_ms()).ok_or_else(|| HostError::msg("The computer's clock is out of range."))?;
        let stored = StoredPush { registration, updated_at };
        self.mutate(|draft| {
            let device = draft
                .devices
                .iter_mut()
                .find(|device| device.id == device_id)
                .filter(|device| device.revoked_at.is_none() && device.device_type.is_mobile())
                .ok_or_else(|| {
                    HostError::service(
                        ErrorCode::CapabilityDenied,
                        "Push alerts are only available to active paired phones.",
                        403,
                    )
                })?;
            device.push = Some(stored.clone());
            Ok(stored)
        })
        .await
    }

    /// `clearDevicePush(deviceId, expectedToken?)`: whether a registration was removed. A newer
    /// token than `expected_token` stays: the phone registered again meanwhile.
    pub async fn clear_device_push(&self, device_id: &str, expected_token: Option<&str>) -> HostResult<bool> {
        self.mutate_if_changed(|draft| {
            let push = draft.devices.iter_mut().find(|device| device.id == device_id).map(|device| &mut device.push);
            let cleared = push.is_some_and(|push| {
                push.take_if(|push| expected_token.is_none_or(|token| push.registration.token == token)).is_some()
            });
            Ok((cleared, cleared))
        })
        .await
    }

    /// `listPushDevices()`: live phones with a registration.
    pub async fn list_push_devices(&self) -> HostResult<Vec<PushDevice>> {
        let document = self.snapshot().await?;
        let phones = document.devices.into_iter().filter(|d| d.revoked_at.is_none() && d.device_type.is_mobile());
        Ok(phones
            .filter_map(|device| {
                Some(PushDevice { push: device.push?, device_id: device.id, capabilities: device.capabilities })
            })
            .collect())
    }
}
