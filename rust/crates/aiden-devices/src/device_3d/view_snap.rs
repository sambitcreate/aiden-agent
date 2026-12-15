//! Nearest useful view selection. Port of `renderer/lib/device-3d/view-snap.ts`.

use super::math::{Quaternion, Vec3};

/// A candidate view: a rotation and the yaw range it tolerates.
pub trait SnapView: Clone {
    fn rotation(&self) -> &Quaternion;
    fn yaw_limit(&self) -> f64;
    fn with_rotation(&self, rotation: Quaternion) -> Self;
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceViewSnap {
    pub orientation: &'static str,
    pub rotation: Quaternion,
    pub yaw_limit: f64,
}

impl SnapView for DeviceViewSnap {
    fn rotation(&self) -> &Quaternion {
        &self.rotation
    }
    fn yaw_limit(&self) -> f64 {
        self.yaw_limit
    }
    fn with_rotation(&self, rotation: Quaternion) -> Self {
        Self { rotation, ..self.clone() }
    }
}

/// Each useful view permits a small yaw. Pick the closest member of each family, then the closest family.
pub fn nearest_device_view<T: SnapView>(rotation: &Quaternion, snaps: &[T]) -> Option<T> {
    let y = Vec3::new(0.0, 1.0, 0.0);
    let mut closest: Option<T> = None;
    let mut distance = f64::INFINITY;
    for snap in snaps {
        let relative = rotation.multiplied(&snap.rotation().inverted());
        let turn = 2.0 * relative.y.atan2(relative.w);
        let yaw = turn.sin().atan2(turn.cos()).clamp(-snap.yaw_limit(), snap.yaw_limit());
        let candidate_rotation = Quaternion::from_axis_angle(y, yaw).multiplied(snap.rotation());
        let next_distance = candidate_rotation.angle_to(rotation);
        if next_distance < distance - 1e-8 {
            distance = next_distance;
            closest = Some(snap.with_rotation(candidate_rotation));
        }
    }
    closest
}
