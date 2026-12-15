//! Quaternion orbit dynamics for the 3D device viewers. Port of
//! `renderer/lib/device-3d/device-motion.ts`.

use std::f64::consts::PI;

use super::math::{Quaternion, Vec3};

/// Shortest rotation vector. q and -q represent the same orientation.
pub fn rotation_vector(rotation: &Quaternion) -> Vec3 {
    let mut q = rotation.normalized();
    if q.w < 0.0 {
        q.set(-q.x, -q.y, -q.z, -q.w);
    }
    let length = q.x.hypot(q.y).hypot(q.z);
    if length < 1e-8 { Vec3::ZERO } else { Vec3::new(q.x, q.y, q.z) * ((2.0 * length.atan2(q.w)) / length) }
}

fn from_vector(vector: Vec3) -> Quaternion {
    let angle = vector.length();
    if angle < 1e-8 { Quaternion::IDENTITY } else { Quaternion::from_axis_angle(vector / angle, angle) }
}

const GAIN: f64 = 0.006;
const RESPONSE: f64 = 0.5;
const DAMPING: f64 = 0.78;
const STEP_SECONDS: f64 = 1.0 / 120.0;
const FLICK_THRESHOLD: f64 = 4.5;
const FLICK_LIMIT: f64 = 22.0;
const SPIN_DECAY: f64 = 1.1;
const SETTLE_FREQUENCY: f64 = 2.0;

#[derive(Debug, Clone)]
struct Spring {
    at: f64,
    rotation: Quaternion,
    velocity: Vec3,
    steps: usize,
}

#[derive(Debug, Clone)]
struct Spin {
    at: f64,
    rotation: Quaternion,
    velocity: Vec3,
    correction: Vec3,
}

#[derive(Debug, Clone)]
struct Drag {
    start: Quaternion,
    rest: Quaternion,
    x: f64,
    y: f64,
    error: Vec3,
    at: f64,
}

pub struct DeviceMotion {
    pub rotation: Quaternion,
    target: Quaternion,
    velocity: Vec3,
    gesture_velocity: Vec3,
    spring: Option<Spring>,
    spin: Option<Spin>,
    drag: Option<Drag>,
    held: bool,
    interrupted_drag: bool,
    last_input: f64,
    choose: Box<dyn FnMut(&Quaternion) -> Quaternion>,
}

impl DeviceMotion {
    pub fn rotation(&self) -> Quaternion {
        self.rotation
    }

    fn begin_spring(&mut self, next: Quaternion, now: f64) {
        self.target = next.normalized();
        self.spring = Some(Spring { at: now, rotation: self.rotation, velocity: self.velocity, steps: 0 });
    }

    fn release(&mut self, now: f64) {
        let Some(drag) = self.drag.clone() else { return };
        if now - self.last_input > 100.0 {
            self.gesture_velocity = Vec3::ZERO;
        }
        let prediction = from_vector(self.gesture_velocity * 0.085).multiplied(&self.target);
        self.velocity.multiply_scalar(0.2).add_scaled_vector(self.gesture_velocity, 0.8).clamp_length(0.0, FLICK_LIMIT);
        let moved = drag.x != 0.0 || drag.y != 0.0;
        let rest = drag.rest;
        self.drag = None;
        if moved && self.velocity.length() >= FLICK_THRESHOLD {
            let projected = from_vector(self.velocity * (1.0 / SPIN_DECAY)).multiplied(&self.rotation);
            let chosen = (self.choose)(&projected);
            self.target = chosen.normalized();
            self.spin = Some(Spin {
                at: now,
                rotation: self.rotation,
                velocity: self.velocity,
                correction: rotation_vector(&self.target.multiplied(&projected.inverted())),
            });
            return;
        }
        if moved {
            let chosen = (self.choose)(&prediction);
            self.begin_spring(chosen, now);
        } else {
            self.begin_spring(rest, now);
        }
    }

    pub fn advance(&mut self, now: f64, reduced: bool) -> bool {
        if self.held || !now.is_finite() {
            return false;
        }
        if let Some(spin) = self.spin.clone() {
            let seconds = ((now - spin.at) / 1000.0).max(0.0);
            let coast = (-SPIN_DECAY * seconds).exp();
            let settle = (-SETTLE_FREQUENCY * seconds).exp();
            let correction = from_vector(spin.correction * (1.0 - (1.0 + SETTLE_FREQUENCY * seconds) * settle));
            let mut rotation = spin.rotation;
            rotation.premultiply(&from_vector(spin.velocity * ((1.0 - coast) / SPIN_DECAY)));
            rotation.premultiply(&correction);
            rotation.normalize();
            self.rotation = rotation;
            let mut velocity = spin.velocity * coast;
            velocity.apply_quaternion(&correction);
            velocity.add_scaled_vector(spin.correction, SETTLE_FREQUENCY * SETTLE_FREQUENCY * seconds * settle);
            self.velocity = velocity;
            if reduced || (self.rotation.angle_to(&self.target) < 0.01 && self.velocity.length() < 0.08) {
                self.spin = None;
                self.rotation = self.target;
                self.velocity = Vec3::ZERO;
            }
            return true;
        }
        if let Some(mut drag) = self.drag.clone() {
            let seconds = ((now - drag.at) / 1000.0).clamp(0.0, 0.05);
            drag.at = now;
            let steps = (seconds * 120.0).ceil() as usize;
            let dt = if steps > 0 { seconds / steps as f64 } else { 0.0 };
            for _ in 0..steps {
                let mut error = rotation_vector(&self.target.multiplied(&self.rotation.inverted()));
                if error.length_sq() > 1e-10 {
                    let axis = error.normalized();
                    let turns = ((drag.error.dot(axis) - error.length()) / (2.0 * PI)).round();
                    error.add_scaled_vector(axis, turns * 2.0 * PI);
                }
                drag.error = error;
                let omega = (2.0 * PI) / 0.68;
                let mut accel = error;
                accel.clamp_length(0.0, 1.2);
                accel.multiply_scalar(omega * omega);
                accel.add_scaled_vector(self.velocity, -2.0 * 1.12 * omega);
                self.velocity.add_scaled_vector(accel, dt).clamp_length(0.0, 9.0);
                self.rotation.premultiply(&from_vector(self.velocity * dt));
                self.rotation.normalize();
            }
            self.drag = Some(drag);
            if reduced {
                self.rotation = self.target;
                self.velocity = Vec3::ZERO;
            }
            return steps > 0 || reduced;
        }
        let Some(mut spring) = self.spring.clone() else { return false };
        let seconds = ((now - spring.at) / 1000.0).max(0.0);
        let steps = ((seconds / STEP_SECONDS).floor() as usize).min(240);
        let frequency = (2.0 * PI) / RESPONSE;
        let decay = frequency * DAMPING;
        let integrate = |q: &mut Quaternion, speed: &mut Vec3, dt: f64, target: &Quaternion| {
            let mut error = rotation_vector(&target.multiplied(&q.inverted()));
            let mut accel = error.scaled(frequency * frequency);
            accel.add_scaled_vector(*speed, -2.0 * decay);
            error = accel;
            speed.add_scaled_vector(error, dt).clamp_length(0.0, 9.0);
            q.premultiply(&from_vector(*speed * dt));
            q.normalize();
        };
        while spring.steps < steps {
            integrate(&mut spring.rotation, &mut spring.velocity, STEP_SECONDS, &self.target);
            spring.steps += 1;
        }
        self.rotation = spring.rotation;
        self.velocity = spring.velocity;
        let mut next_rotation = spring.rotation;
        let mut next_velocity = spring.velocity;
        integrate(&mut next_rotation, &mut next_velocity, STEP_SECONDS, &self.target);
        let fraction = ((seconds - steps as f64 * STEP_SECONDS) / STEP_SECONDS).min(1.0);
        self.rotation.slerp(&next_rotation, fraction);
        self.velocity.lerp(next_velocity, fraction);
        if reduced || steps == 240 || (self.rotation.angle_to(&self.target) < 0.0005 && self.velocity.length() < 0.005)
        {
            self.rotation = self.target;
            self.velocity = Vec3::ZERO;
            self.spring = None;
        } else {
            self.spring = Some(spring);
        }
        true
    }

    fn begin_drag(&mut self, now: f64) {
        if self.held || self.drag.is_some() {
            return;
        }
        self.advance(now, false);
        self.drag = Some(Drag { start: self.rotation, rest: self.target, x: 0.0, y: 0.0, error: Vec3::ZERO, at: now });
        self.target = self.rotation;
        self.gesture_velocity = Vec3::ZERO;
        self.last_input = f64::NEG_INFINITY;
        self.spring = None;
        self.spin = None;
    }

    pub fn set_pose(&mut self, next: Quaternion, now: f64, immediate: bool) {
        self.advance(now, false);
        self.drag = None;
        self.spin = None;
        self.begin_spring(next, now);
        if immediate {
            self.rotation = self.target;
            self.velocity = Vec3::ZERO;
            self.spring = None;
        }
    }

    pub fn drag_active(&mut self, active: bool, now: f64) {
        if active {
            if self.drag.is_some() || self.spin.is_some() {
                self.advance(now, false);
                self.drag = None;
                self.spin = None;
            }
            self.begin_drag(now);
        } else {
            self.advance(now, false);
            self.release(now);
        }
    }

    pub fn orbit(&mut self, x: f64, y: f64, now: f64) {
        if self.held || ![x, y, now].into_iter().all(f64::is_finite) || (x == 0.0 && y == 0.0) {
            return;
        }
        self.advance(now, false);
        self.begin_drag(now);
        let Some(mut drag) = self.drag.clone() else { return };
        let previous = self.target;
        drag.x += x;
        drag.y += y;
        self.target = from_vector(Vec3::new(drag.y * GAIN, drag.x * GAIN, 0.0)).multiplied(&drag.start).normalized();
        self.drag = Some(drag);
        let seconds = (now - self.last_input) / 1000.0;
        self.gesture_velocity = rotation_vector(&self.target.multiplied(&previous.inverted()));
        if seconds > 0.0 && seconds < 0.1 {
            self.gesture_velocity.divide_scalar(seconds).clamp_length(0.0, FLICK_LIMIT);
        } else {
            self.gesture_velocity = Vec3::ZERO;
        }
        self.last_input = now;
    }

    pub fn hold(&mut self, active: bool, now: f64) {
        if self.held == active {
            return;
        }
        if active {
            self.interrupted_drag = self.drag.is_some() || self.spin.is_some();
            self.drag = None;
            self.spin = None;
            self.spring = None;
            self.velocity = Vec3::ZERO;
        }
        self.held = active;
        if !active {
            if self.interrupted_drag {
                let chosen = (self.choose)(&self.rotation);
                self.begin_spring(chosen, now);
            } else if self.rotation.angle_to(&self.target) > 0.0005 {
                let target = self.target;
                self.begin_spring(target, now);
            }
            self.interrupted_drag = false;
        }
    }

    pub fn needs_frame(&self) -> bool {
        !self.held
            && (self.spring.is_some()
                || self.spin.is_some()
                || (self.drag.is_some()
                    && (self.rotation.angle_to(&self.target) > 0.0005 || self.velocity.length() > 0.005)))
    }

    pub fn reset(&mut self, next: Quaternion, now: f64) {
        self.advance(now, false);
        self.drag = None;
        self.spin = None;
        self.begin_spring(next, now);
    }
}

pub fn create_device_motion(choose: impl FnMut(&Quaternion) -> Quaternion + 'static) -> DeviceMotion {
    DeviceMotion {
        rotation: Quaternion::IDENTITY,
        target: Quaternion::IDENTITY,
        velocity: Vec3::ZERO,
        gesture_velocity: Vec3::ZERO,
        spring: None,
        spin: None,
        drag: None,
        held: false,
        interrupted_drag: false,
        last_input: f64::NEG_INFINITY,
        choose: Box::new(choose),
    }
}
