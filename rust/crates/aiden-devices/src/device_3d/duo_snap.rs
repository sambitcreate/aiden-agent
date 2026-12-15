//! Rest views for the hinged Duo. Port of `renderer/lib/device-3d/duo-snap.ts`.

use std::f64::consts::PI;

use crate::shared::DeviceOrientationValue;

use super::math::{Matrix4, Quaternion, Vec3};
use super::view_snap::{SnapView, nearest_device_view};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuoRestFace {
    Cover,
    Inside,
    Left,
    Right,
}

impl DuoRestFace {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cover => "cover",
            Self::Inside => "inside",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DuoRestFrame {
    pub face: DuoRestFace,
    pub normal: Vec3,
    pub up: Vec3,
    pub center: Vec3,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DuoViewSnap {
    pub rotation: Quaternion,
    pub face: DuoRestFace,
    pub orientation: DeviceOrientationValue,
    pub center: Vec3,
    pub yaw_limit: f64,
}

impl SnapView for DuoViewSnap {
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

/// Build views from the actual hinged display planes, rather than model-specific Euler offsets.
pub fn duo_view_snaps(frames: &[DuoRestFrame], panel: u32) -> Vec<DuoViewSnap> {
    let orientations = [
        DeviceOrientationValue::Portrait,
        DeviceOrientationValue::LandscapeLeft,
        DeviceOrientationValue::PortraitUpsideDown,
        DeviceOrientationValue::LandscapeRight,
    ];
    let z = Vec3::new(0.0, 0.0, 1.0);
    let y = Vec3::new(0.0, 1.0, 0.0);
    let x = Vec3::new(1.0, 0.0, 0.0);
    let mut snaps = Vec::new();
    for frame in frames {
        let mut normal = frame.normal;
        normal.normalize();
        if normal.length_sq() < 0.5 {
            continue;
        }
        let mut right = frame.up.cross(normal);
        right.normalize();
        let mut up = normal.cross(right);
        up.normalize();
        let basis = Matrix4::make_basis(right, up, normal);
        let face_rotation = Quaternion::from_rotation_matrix(&basis).inverted();
        for (index, orientation) in orientations.iter().enumerate() {
            // Only these rolls put the partner below the focused lid.
            if frame.face == DuoRestFace::Right && index != 0 {
                continue;
            }
            if frame.face == DuoRestFace::Left && index != 2 {
                continue;
            }
            let roll = (if panel == 3 { PI / 2.0 } else { 0.0 }) - (index as f64 * PI) / 2.0;
            let mut rotation = face_rotation;
            rotation.premultiply(&Quaternion::from_axis_angle(z, roll));
            // A leaf-focused view looks slightly down onto its partner, as in a seated laptop.
            if frame.face == DuoRestFace::Left || frame.face == DuoRestFace::Right {
                rotation.premultiply(&Quaternion::from_axis_angle(x, PI / 12.0));
            }
            if panel == 3
                && frames.iter().any(|leaf| {
                    (leaf.face == DuoRestFace::Left || leaf.face == DuoRestFace::Right)
                        && leaf.normal.apply_quaternion_copy(&rotation).z < 0.04
                })
            {
                continue;
            }
            // Bound yaw using both real leaf normals. A narrow fold cannot tolerate the same side
            // view as a fully open display.
            let mut yaw_limit = if frame.face == DuoRestFace::Cover { PI / 9.0 } else { PI / 3.0 };
            if panel == 3 {
                for sign in [-1.0f64, 1.0] {
                    for step in 1..=60 {
                        let turn = Quaternion::from_axis_angle(y, sign * step as f64 * PI / 180.0);
                        if frames.iter().any(|leaf| {
                            (leaf.face == DuoRestFace::Left || leaf.face == DuoRestFace::Right)
                                && leaf.normal.apply_quaternion_copy(&rotation).apply_quaternion_copy(&turn).z < 0.04
                        }) {
                            yaw_limit = yaw_limit.min((step - 1) as f64 * PI / 180.0);
                            break;
                        }
                    }
                }
            }
            snaps.push(DuoViewSnap {
                rotation,
                face: frame.face,
                orientation: *orientation,
                center: frame.center,
                yaw_limit,
            });
        }
    }
    snaps
}

/// Fold-specific candidates use the base viewer's nearest-family selection.
pub fn nearest_duo_view(rotation: &Quaternion, snaps: &[DuoViewSnap]) -> Option<DuoViewSnap> {
    nearest_device_view(rotation, snaps)
}
