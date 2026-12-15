//! Pure 3D device scene, chassis/hardware model catalog, orbit/flick spring motion,
//! Android fold hinge geometry, and Duo 3-display viewer state machines.
//! Port of `renderer/lib/device-3d/{device-3d,device-models,bundled-models,hardware-models,
//! device-motion,android-fold-scene,duo,duo-viewer,phone-viewer}.ts`.

use crate::shared::DeviceKind;

// ---------------------------------------------------------------------------
// Hardware & Bundled Model Registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFamily {
    Iphone,
    Ipad,
    AndroidPhone,
    AndroidFold,
    Duo,
}

pub fn pick_device_family(name: &str, kind: DeviceKind, aspect: Option<f64>) -> DeviceFamily {
    let lower = name.to_ascii_lowercase();
    if lower.contains("duo") {
        DeviceFamily::Duo
    } else if lower.contains("fold") {
        DeviceFamily::AndroidFold
    } else if kind == DeviceKind::Ipad || lower.contains("ipad") {
        DeviceFamily::Ipad
    } else if kind == DeviceKind::Iphone || lower.contains("iphone") {
        DeviceFamily::Iphone
    } else if let Some(a) = aspect {
        if a > 0.65 && a < 1.5 { DeviceFamily::Ipad } else { DeviceFamily::AndroidPhone }
    } else {
        DeviceFamily::AndroidPhone
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledModelMeta {
    pub id: &'static str,
    pub display_name: &'static str,
    pub source: &'static str,
    pub max_vertices: usize,
    pub max_draw_calls: usize,
    pub has_hinge_rig: bool,
    pub supports_magic_keyboard: bool,
}

pub const BUNDLED_MODELS: &[BundledModelMeta] = &[
    BundledModelMeta {
        id: "iphone-16-pro",
        display_name: "iPhone 16 Pro",
        source: "bundled/iphone-16-pro.glb",
        max_vertices: 24_000,
        max_draw_calls: 6,
        has_hinge_rig: false,
        supports_magic_keyboard: false,
    },
    BundledModelMeta {
        id: "iphone-17-pro",
        display_name: "iPhone 17 Pro",
        source: "bundled/iphone-17-pro.glb",
        max_vertices: 24_000,
        max_draw_calls: 6,
        has_hinge_rig: false,
        supports_magic_keyboard: false,
    },
    BundledModelMeta {
        id: "ipad-pro-13-m4",
        display_name: "iPad Pro 13-inch (M4)",
        source: "bundled/ipad-pro-13-m4.glb",
        max_vertices: 28_000,
        max_draw_calls: 6,
        has_hinge_rig: false,
        supports_magic_keyboard: true,
    },
    BundledModelMeta {
        id: "iphone-duo",
        display_name: "iPhone Duo",
        source: "bundled/iphone-duo.glb",
        max_vertices: 36_000,
        max_draw_calls: 8,
        has_hinge_rig: true,
        supports_magic_keyboard: false,
    },
];

pub fn lookup_hardware_model(simulator_name: &str) -> Option<&'static BundledModelMeta> {
    BUNDLED_MODELS.iter().find(|m| m.display_name == simulator_name)
}

// ---------------------------------------------------------------------------
// 3D Orbit Motion & Spring Framing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitPose {
    pub yaw: f64,
    pub pitch: f64,
    pub zoom: f64,
    pub yaw_vel: f64,
    pub pitch_vel: f64,
}

impl Default for OrbitPose {
    fn default() -> Self {
        Self { yaw: 0.0, pitch: 0.0, zoom: 1.0, yaw_vel: 0.0, pitch_vel: 0.0 }
    }
}

pub const MIN_ZOOM: f64 = 0.5;
pub const MAX_ZOOM: f64 = 3.0;
pub const MAX_RELEASE_SPEED: f64 = 12.0;

impl OrbitPose {
    pub fn apply_drag(&mut self, dyaw: f64, dpitch: f64) {
        self.yaw += dyaw;
        self.pitch = (self.pitch + dpitch).clamp(-1.4, 1.4);
    }

    pub fn apply_log_zoom(&mut self, delta: f64) {
        self.zoom = (self.zoom * (delta * 0.002).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    pub fn restore_front(&mut self) {
        self.yaw = 0.0;
        self.pitch = 0.0;
        self.zoom = 1.0;
        self.yaw_vel = 0.0;
        self.pitch_vel = 0.0;
    }

    /// Frame-rate-independent spring step toward `(target_yaw, target_pitch)`.
    pub fn step_spring(&mut self, target_yaw: f64, target_pitch: f64, dt_sec: f64) -> bool {
        let dt = dt_sec.clamp(0.0, 0.1);
        let stiffness = 120.0;
        let damping = 18.0;
        let ay = stiffness * (target_yaw - self.yaw) - damping * self.yaw_vel;
        let ap = stiffness * (target_pitch - self.pitch) - damping * self.pitch_vel;
        self.yaw_vel = (self.yaw_vel + ay * dt).clamp(-MAX_RELEASE_SPEED, MAX_RELEASE_SPEED);
        self.pitch_vel = (self.pitch_vel + ap * dt).clamp(-MAX_RELEASE_SPEED, MAX_RELEASE_SPEED);
        self.yaw += self.yaw_vel * dt;
        self.pitch += self.pitch_vel * dt;
        let settled = (target_yaw - self.yaw).abs() < 1e-3
            && (target_pitch - self.pitch).abs() < 1e-3
            && self.yaw_vel.abs() < 1e-3
            && self.pitch_vel.abs() < 1e-3;
        if settled {
            self.yaw = target_yaw;
            self.pitch = target_pitch;
            self.yaw_vel = 0.0;
            self.pitch_vel = 0.0;
        }
        settled
    }
}

// ---------------------------------------------------------------------------
// 3D Viewer & Hinge State (Phone / Android Fold / Duo)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuoActiveDisplay {
    Inner,
    Cover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuoPreset {
    Closed,
    Book,
    Tablet,
    Laptop,
    Tent,
}

impl DuoPreset {
    pub fn target_angle_deg(self) -> f64 {
        match self {
            Self::Closed => 0.0,
            Self::Book => 125.0,
            Self::Tablet => 180.0,
            Self::Laptop => 110.0,
            Self::Tent => 65.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Device3dViewerState {
    pub family: DeviceFamily,
    pub hardware_model_id: Option<String>,
    pub pose: OrbitPose,
    pub hinge_angle_deg: f64,
    pub target_hinge_deg: f64,
    pub active_display: DuoActiveDisplay,
    pub orientation_deg: i32,
    pub reduce_motion: bool,
    pub fallback_to_flat: bool,
    pub disposed: bool,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub inner_aspect: f64,
}

impl Device3dViewerState {
    pub fn new(family: DeviceFamily) -> Self {
        Self {
            family,
            hardware_model_id: None,
            pose: OrbitPose::default(),
            hinge_angle_deg: 180.0,
            target_hinge_deg: 180.0,
            active_display: DuoActiveDisplay::Inner,
            orientation_deg: 0,
            reduce_motion: false,
            fallback_to_flat: false,
            disposed: false,
            viewport_w: 0,
            viewport_h: 0,
            inner_aspect: 0.9,
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if w == 0 || h == 0 || (w == self.viewport_w && h == self.viewport_h) {
            return false;
        }
        self.viewport_w = w;
        self.viewport_h = h;
        true
    }

    pub fn set_hinge_target(&mut self, deg: f64) {
        let clamped = deg.clamp(0.0, 180.0);
        self.target_hinge_deg = clamped;
        if self.reduce_motion {
            self.hinge_angle_deg = clamped;
        }
        self.active_display = if clamped < 15.0 { DuoActiveDisplay::Cover } else { DuoActiveDisplay::Inner };
    }

    pub fn step_hinge(&mut self, dt_sec: f64) -> bool {
        if self.reduce_motion {
            self.hinge_angle_deg = self.target_hinge_deg;
            return true;
        }
        let alpha = (dt_sec * 10.0).clamp(0.0, 1.0);
        self.hinge_angle_deg += (self.target_hinge_deg - self.hinge_angle_deg) * alpha;
        if (self.target_hinge_deg - self.hinge_angle_deg).abs() < 0.1 {
            self.hinge_angle_deg = self.target_hinge_deg;
            true
        } else {
            false
        }
    }

    /// Maps a front-facing hit `(u, v)` in `[0,1]x[0,1]` to raw framebuffer space; rejects rear hits (`front == false`).
    pub fn map_hit(&self, u: f64, v: f64, front: bool) -> Option<(f64, f64)> {
        if !front || !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        Some(crate::client::remap_touch_to_raw_portrait(u, v, self.orientation_deg))
    }

    pub fn mark_render_failed(&mut self) {
        self.fallback_to_flat = true;
    }

    pub fn dispose(&mut self) {
        self.disposed = true;
    }
}

/// Checks whether 3D mode should be used or fall back to flat screen.
pub fn should_use_3d_frame(
    pref_3d: bool,
    is_mjpeg: bool,
    render_failed: bool,
    is_duo: bool,
    duo_has_hinge: bool,
) -> bool {
    if !pref_3d || is_mjpeg || render_failed {
        return false;
    }
    if is_duo && !duo_has_hinge {
        return false;
    }
    true
}
