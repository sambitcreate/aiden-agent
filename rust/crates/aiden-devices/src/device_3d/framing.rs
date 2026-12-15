//! Framing dynamics for the 3D device viewers. Port of `renderer/lib/device-3d/framing.ts`.

use super::math::{Box3, Vec3};

pub struct DeviceFraming {
    pub center: Vec3,
    pub target: Vec3,
    pub velocity: Vec3,
    pub bounds: Box3,
    distance: f64,
    target_distance: f64,
    distance_velocity: f64,
    tan_x: f64,
    tan_y: f64,
    at: f64,
    initialized: bool,
    moving: bool,
    held: bool,
}

impl Default for DeviceFraming {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceFraming {
    pub fn new() -> Self {
        Self {
            center: Vec3::ZERO,
            target: Vec3::ZERO,
            velocity: Vec3::ZERO,
            bounds: Box3::make_empty(),
            distance: 1.0,
            target_distance: 1.0,
            distance_velocity: 0.0,
            tan_x: 1.0,
            tan_y: 1.0,
            at: 0.0,
            initialized: false,
            moving: false,
            held: false,
        }
    }

    pub fn advance(&mut self, now: f64, immediate: bool) -> bool {
        if self.held {
            return false;
        }
        let dt = ((now - self.at) / 1000.0).max(0.0);
        self.at = now;
        if !self.moving {
            return false;
        }
        let omega = 14.0;
        let decay = (-omega * dt).exp();
        let error = self.center - self.target;
        let coefficient = self.velocity + error * omega;
        self.center = (error + coefficient * dt) * decay + self.target;
        self.velocity = (self.velocity + coefficient * (-omega * dt)) * decay;
        let distance_error = self.distance - self.target_distance;
        let distance_coefficient = self.distance_velocity + omega * distance_error;
        self.distance = self.target_distance + (distance_error + distance_coefficient * dt) * decay;
        self.distance_velocity = (self.distance_velocity - omega * distance_coefficient * dt) * decay;
        self.moving = self.center.distance_to(self.target) > 0.0005
            || self.velocity.length() > 0.005
            || (self.distance - self.target_distance).abs() > 0.0005
            || self.distance_velocity.abs() > 0.005;
        if immediate || !self.moving {
            self.center = self.target;
            self.distance = self.target_distance;
            self.velocity = Vec3::ZERO;
            self.distance_velocity = 0.0;
            self.moving = false;
        }
        true
    }

    pub fn set_bounds(&mut self, next: Box3, vertical: f64, aspect: f64, now: f64, immediate: bool) {
        if next.is_empty() {
            return;
        }
        self.advance(now, false);
        self.bounds = next;
        self.tan_y = vertical.tan();
        self.tan_x = self.tan_y * aspect;
        self.target = self.bounds.get_center();
        self.target.z = 0.0;
        let size = self.bounds.get_size();
        self.target_distance = 1.0f64.max((size.x / self.tan_x).max(size.y / self.tan_y) * 0.565 + self.bounds.max.z);
        self.moving = true;
        self.advance(now, immediate || !self.initialized);
        self.initialized = true;
    }

    pub fn distance(&self) -> f64 {
        let clearance = ((self.bounds.min.x - self.center.x).abs() / self.tan_x)
            .max((self.bounds.max.x - self.center.x).abs() / self.tan_x)
            .max((self.bounds.min.y - self.center.y).abs() / self.tan_y)
            .max((self.bounds.max.y - self.center.y).abs() / self.tan_y);
        self.distance.max(clearance * 1.02 + self.bounds.max.z).max(1.0)
    }

    pub fn hold(&mut self, active: bool, now: f64) {
        self.held = active;
        self.at = now;
    }

    pub fn needs_frame(&self) -> bool {
        self.moving && !self.held
    }
}

pub fn create_device_framing() -> DeviceFraming {
    DeviceFraming::new()
}
