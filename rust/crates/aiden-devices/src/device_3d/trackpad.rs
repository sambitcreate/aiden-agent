//! Canvas trackpad binding for the phone viewer. Port of `renderer/lib/device-3d/trackpad.ts`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use super::interaction::{PhoneNavigation, phone_wheel_navigation};

/// A pinch wheel sequence ends after this long without another Ctrl-wheel event.
pub const TRACKPAD_PINCH_IDLE_MS: u64 = 180;
/// Browsers without a native release signal still return the device to a useful view.
pub const TRACKPAD_ORBIT_FALLBACK_MS: u64 = 1_200;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TrackpadRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

pub trait TrackpadCanvas {
    fn bounding_rect(&self) -> TrackpadRect;
}

pub trait TrackpadTimers {
    fn set_timeout(&mut self, callback: Box<dyn FnOnce()>, ms: u64) -> u64;
    fn clear_timeout(&mut self, id: u64);
}

pub trait TrackpadPinch {
    /// Normalized canvas point; returns whether the pinch is over the device.
    fn begin(&mut self, x: f64, y: f64) -> bool;
    /// Natural-log scale step.
    fn move_by(&mut self, log_scale: f64);
    fn end(&mut self);
}

pub trait TrackpadInteraction {
    fn navigate(&mut self, gesture: PhoneNavigation) -> bool;
    fn end_wheel(&mut self);
}

impl TrackpadInteraction for super::interaction::PhoneInteraction {
    fn navigate(&mut self, gesture: PhoneNavigation) -> bool {
        super::interaction::PhoneInteraction::navigate(self, gesture)
    }
    fn end_wheel(&mut self) {
        super::interaction::PhoneInteraction::end_wheel(self);
    }
}

#[derive(Debug, Clone, Default)]
pub struct TrackpadWheelEvent {
    pub delta_x: f64,
    pub delta_y: f64,
    pub delta_mode: i32,
    pub ctrl_key: bool,
    pub momentum: bool,
    pub client_x: Option<f64>,
    pub client_y: Option<f64>,
    pub default_prevented: bool,
    pub propagation_stopped: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TrackpadGestureEvent {
    pub scale: Option<f64>,
    pub client_x: Option<f64>,
    pub client_y: Option<f64>,
    pub default_prevented: bool,
    pub propagation_stopped: bool,
}

struct TrackpadInner {
    canvas: Rc<RefCell<dyn TrackpadCanvas>>,
    interaction: Rc<RefCell<dyn TrackpadInteraction>>,
    pinch: Option<Rc<RefCell<dyn TrackpadPinch>>>,
    timers: Rc<RefCell<dyn TrackpadTimers>>,
    scale: Option<f64>,
    wheel_active: bool,
    timer: Option<u64>,
    orbit_active: bool,
    orbit_timer: Option<u64>,
    disposed: bool,
}

/// The bound trackpad input surface. Call [`PhoneTrackpad::dispose`] to detach it; events
/// after disposal are ignored and no longer consumed.
#[derive(Clone)]
pub struct PhoneTrackpad {
    inner: Rc<RefCell<TrackpadInner>>,
}

pub fn bind_phone_trackpad(
    canvas: Rc<RefCell<dyn TrackpadCanvas>>,
    interaction: Rc<RefCell<dyn TrackpadInteraction>>,
    pinch: Option<Rc<RefCell<dyn TrackpadPinch>>>,
    timers: Rc<RefCell<dyn TrackpadTimers>>,
) -> PhoneTrackpad {
    PhoneTrackpad {
        inner: Rc::new(RefCell::new(TrackpadInner {
            canvas,
            interaction,
            pinch,
            timers,
            scale: None,
            wheel_active: false,
            timer: None,
            orbit_active: false,
            orbit_timer: None,
            disposed: false,
        })),
    }
}

impl PhoneTrackpad {
    fn end_orbit_state(inner: &mut TrackpadInner) {
        if let Some(timer) = inner.orbit_timer.take() {
            (inner.timers.borrow_mut()).clear_timeout(timer);
        }
        if !inner.orbit_active {
            return;
        }
        inner.orbit_active = false;
        (inner.interaction.borrow_mut()).end_wheel();
    }

    fn finish_state(inner: &mut TrackpadInner) {
        if let Some(timer) = inner.timer.take() {
            (inner.timers.borrow_mut()).clear_timeout(timer);
        }
        inner.wheel_active = false;
        inner.scale = None;
        if let Some(pinch) = inner.pinch.clone() {
            (pinch.borrow_mut()).end();
        }
    }

    pub fn end_orbit(&self) {
        Self::end_orbit_state(&mut self.inner.borrow_mut());
    }

    fn consume_wheel(event: &mut TrackpadWheelEvent) {
        event.default_prevented = true;
        event.propagation_stopped = true;
    }

    fn consume_gesture(event: &mut TrackpadGestureEvent) {
        event.default_prevented = true;
        event.propagation_stopped = true;
    }

    fn begin(&self, client_x: Option<f64>, client_y: Option<f64>) {
        let inner = self.inner.borrow();
        let Some(pinch) = inner.pinch.clone() else { return };
        let rect = (inner.canvas.borrow()).bounding_rect();
        let x = client_x.unwrap_or(f64::NAN);
        let y = client_y.unwrap_or(f64::NAN);
        let _ignored = (pinch.borrow_mut()).begin((x - rect.left) / rect.width, (y - rect.top) / rect.height);
    }

    fn zoom(&self, delta: f64) {
        if delta.is_finite() && delta != 0.0 {
            let inner = self.inner.borrow();
            let clamped = delta.clamp(-1.0, 1.0);
            let _ignored = (inner.interaction.borrow_mut()).navigate(PhoneNavigation::Zoom { delta: clamped });
        }
    }

    fn schedule_timer(&self, ms: u64, orbit: bool) {
        let weak: Weak<RefCell<TrackpadInner>> = Rc::downgrade(&self.inner);
        let timers = self.inner.borrow().timers.clone();
        let timer_id = (timers.borrow_mut()).set_timeout(
            Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                let mut state = inner.borrow_mut();
                if orbit {
                    state.orbit_timer = None;
                    Self::end_orbit_state(&mut state);
                } else {
                    state.timer = None;
                    Self::finish_state(&mut state);
                }
            }),
            ms,
        );
        let mut inner = self.inner.borrow_mut();
        if orbit {
            if let Some(previous) = inner.orbit_timer.replace(timer_id) {
                (inner.timers.borrow_mut()).clear_timeout(previous);
            }
        } else if let Some(previous) = inner.timer.replace(timer_id) {
            (inner.timers.borrow_mut()).clear_timeout(previous);
        }
    }

    pub fn wheel(&self, event: &mut TrackpadWheelEvent) {
        if self.inner.borrow().disposed {
            return;
        }
        Self::consume_wheel(event);
        if self.inner.borrow().scale.is_some() {
            return;
        }
        if event.ctrl_key {
            self.end_orbit();
            let rect = (self.inner.borrow().canvas.borrow()).bounding_rect();
            let unit = if event.delta_mode == 1 {
                16.0
            } else if event.delta_mode == 2 {
                rect.height
            } else {
                1.0
            };
            if self.inner.borrow().pinch.is_none() {
                self.zoom((-event.delta_y * unit) / 100.0);
                return;
            }
            if !self.inner.borrow().wheel_active {
                self.begin(event.client_x, event.client_y);
                self.inner.borrow_mut().wheel_active = true;
            }
            if let Some(pinch) = self.inner.borrow().pinch.clone() {
                (pinch.borrow_mut()).move_by((-event.delta_y * unit) / 100.0);
            }
            self.schedule_timer(TRACKPAD_PINCH_IDLE_MS, false);
            return;
        }
        if self.inner.borrow().wheel_active {
            Self::finish_state(&mut self.inner.borrow_mut());
        }
        if event.momentum {
            self.end_orbit();
            return;
        }
        let rect = (self.inner.borrow().canvas.borrow()).bounding_rect();
        let navigation = phone_wheel_navigation(super::interaction::PhoneWheelInput {
            width: rect.width,
            height: rect.height,
            delta_x: event.delta_x,
            delta_y: event.delta_y,
            delta_mode: event.delta_mode,
            ctrl_key: false,
        });
        if let Some(navigation) = navigation
            && (self.inner.borrow().interaction.borrow_mut()).navigate(navigation)
        {
            self.inner.borrow_mut().orbit_active = true;
            self.schedule_timer(TRACKPAD_ORBIT_FALLBACK_MS, true);
        }
    }

    fn gesture_scale(event: &TrackpadGestureEvent) -> Option<f64> {
        event.scale.filter(|scale| scale.is_finite() && *scale > 0.0)
    }

    pub fn gesture_start(&self, event: &mut TrackpadGestureEvent) {
        if self.inner.borrow().disposed {
            return;
        }
        Self::consume_gesture(event);
        self.end_orbit();
        Self::finish_state(&mut self.inner.borrow_mut());
        self.begin(event.client_x, event.client_y);
        let scale = Self::gesture_scale(event).unwrap_or(1.0);
        self.inner.borrow_mut().scale = Some(scale);
    }

    pub fn gesture_change(&self, event: &mut TrackpadGestureEvent) {
        if self.inner.borrow().disposed {
            return;
        }
        Self::consume_gesture(event);
        let next = Self::gesture_scale(event);
        let scale = self.inner.borrow().scale;
        let (Some(scale), Some(next)) = (scale, next) else { return };
        let step = (next / scale).ln();
        if let Some(pinch) = self.inner.borrow().pinch.clone() {
            (pinch.borrow_mut()).move_by(step);
        } else {
            self.zoom(step);
        }
        self.inner.borrow_mut().scale = Some(next);
    }

    pub fn gesture_end(&self, event: &mut TrackpadGestureEvent) {
        if self.inner.borrow().disposed {
            return;
        }
        Self::consume_gesture(event);
        Self::finish_state(&mut self.inner.borrow_mut());
    }

    pub fn cancel(&self) {
        self.end_orbit();
        Self::finish_state(&mut self.inner.borrow_mut());
    }

    pub fn dispose(&self) {
        self.end_orbit();
        Self::finish_state(&mut self.inner.borrow_mut());
        self.inner.borrow_mut().disposed = true;
    }

    pub fn is_disposed(&self) -> bool {
        self.inner.borrow().disposed
    }
}
