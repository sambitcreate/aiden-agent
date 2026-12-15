//! Render scheduling, wheel navigation and pointer interaction. Port of
//! `renderer/lib/device-3d/interaction.ts`.

use std::cell::RefCell;
use std::rc::Rc;

type RenderRequest = Box<dyn FnMut(Box<dyn FnOnce()>) -> u64>;

struct SchedulerInner {
    pending: Option<u64>,
    disposed: bool,
    render: Option<Box<dyn FnMut()>>,
    request: RenderRequest,
    cancel: Box<dyn FnMut(u64)>,
}

/// Coalesces invalidations into one render. No work is scheduled while the view is idle.
#[derive(Clone)]
pub struct RenderScheduler {
    inner: Rc<RefCell<SchedulerInner>>,
}

pub fn create_render_scheduler(
    render: impl FnMut() + 'static,
    request: impl FnMut(Box<dyn FnOnce()>) -> u64 + 'static,
    cancel: impl FnMut(u64) + 'static,
) -> RenderScheduler {
    RenderScheduler {
        inner: Rc::new(RefCell::new(SchedulerInner {
            pending: None,
            disposed: false,
            render: Some(Box::new(render)),
            request: Box::new(request),
            cancel: Box::new(cancel),
        })),
    }
}

impl RenderScheduler {
    pub fn invalidate(&self) {
        let weak = Rc::downgrade(&self.inner);
        let mut inner = self.inner.borrow_mut();
        if inner.disposed || inner.pending.is_some() {
            return;
        }
        let callback = Box::new(move || {
            let Some(inner) = weak.upgrade() else { return };
            let render = {
                let mut state = inner.borrow_mut();
                state.pending = None;
                if state.disposed {
                    return;
                }
                state.render.take()
            };
            if let Some(mut render) = render {
                render();
                inner.borrow_mut().render = Some(render);
            }
        });
        inner.pending = Some((inner.request)(callback));
    }

    pub fn dispose(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.disposed = true;
        if let Some(pending) = inner.pending.take() {
            (inner.cancel)(pending);
        }
        inner.pending = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhoneNavigation {
    Orbit { x: f64, y: f64 },
    Zoom { delta: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoneWheelInput {
    pub delta_x: f64,
    pub delta_y: f64,
    pub delta_mode: i32,
    pub ctrl_key: bool,
    pub width: f64,
    pub height: f64,
}

/// Browser wheel units vary by device. Navigation uses viewport fractions and a logarithmic zoom
/// step, so a coarse wheel cannot jump the device off-screen.
pub fn phone_wheel_navigation(input: PhoneWheelInput) -> Option<PhoneNavigation> {
    if ![input.delta_x, input.delta_y, input.width, input.height].into_iter().all(f64::is_finite)
        || input.width <= 0.0
        || input.height <= 0.0
    {
        return None;
    }
    if !(0..=2).contains(&input.delta_mode) {
        return None;
    }
    let unit = if input.delta_mode == 1 {
        16.0
    } else if input.delta_mode == 2 {
        input.height
    } else {
        1.0
    };
    let clamp = |value: f64, limit: f64| value.clamp(-limit, limit);
    if input.ctrl_key {
        return Some(PhoneNavigation::Zoom { delta: clamp(-input.delta_y * unit * 0.01, 1.0) });
    }
    Some(PhoneNavigation::Orbit {
        x: clamp((-input.delta_x * unit) / input.width, 0.25),
        y: clamp((-input.delta_y * unit) / input.height, 0.25),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionMode {
    Touch,
    Orbit,
}

impl InteractionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Touch => "touch",
            Self::Orbit => "orbit",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveInteraction {
    id: u64,
    mode: InteractionMode,
    last: Point,
    screen: Option<Point>,
}

/// A single pointer owns either a device gesture or an orbit until released or cancelled.
pub struct PhoneInteraction {
    pub screen_point: Box<dyn FnMut(Point, bool) -> Option<Point>>,
    pub touch: Box<dyn FnMut(&'static str, Point)>,
    pub orbit: Box<dyn FnMut(f64, f64)>,
    pub zoom_by: Box<dyn FnMut(f64)>,
    pub on_interaction_active: Option<Box<dyn FnMut(bool, InteractionMode)>>,
    active: Option<ActiveInteraction>,
}

impl PhoneInteraction {
    pub fn active(&self) -> bool {
        self.active.is_some()
    }

    pub fn navigate(&mut self, gesture: PhoneNavigation) -> bool {
        // Moving the camera during a captured device touch would change its projected coordinates.
        if self.active.is_some() {
            return false;
        }
        match gesture {
            PhoneNavigation::Zoom { delta } => (self.zoom_by)(delta),
            PhoneNavigation::Orbit { x, y } => (self.orbit)(x, y),
        }
        true
    }

    /// A trackpad orbit has ended; the device may settle on its nearest view.
    pub fn end_wheel(&mut self) {
        if self.active.is_none()
            && let Some(callback) = self.on_interaction_active.as_mut()
        {
            callback(false, InteractionMode::Orbit);
        }
    }

    pub fn begin(&mut self, id: u64, point: Point, force_orbit: bool) -> bool {
        if self.active.is_some() {
            return false;
        }
        let screen = if force_orbit { None } else { (self.screen_point)(point, false) };
        let mode = if screen.is_some() { InteractionMode::Touch } else { InteractionMode::Orbit };
        self.active = Some(ActiveInteraction { id, mode, last: point, screen });
        if let Some(callback) = self.on_interaction_active.as_mut() {
            callback(true, mode);
        }
        if let Some(screen) = screen {
            (self.touch)("begin", screen);
        }
        true
    }

    pub fn move_to(&mut self, id: u64, point: Point) {
        let Some(active) = self.active.as_ref() else { return };
        if active.id != id {
            return;
        }
        let mode = active.mode;
        if mode == InteractionMode::Touch {
            let captured = (self.screen_point)(point, true);
            if let Some(active) = self.active.as_mut() {
                if let Some(screen) = captured {
                    active.screen = Some(screen);
                }
                active.last = point;
            }
            if let Some(screen) = captured {
                (self.touch)("move", screen);
            }
        } else {
            let last = active.last;
            (self.orbit)(point.x - last.x, point.y - last.y);
            if let Some(active) = self.active.as_mut() {
                active.last = point;
            }
        }
    }

    pub fn end(&mut self, id: Option<u64>) {
        let Some(active) = self.active.as_ref() else { return };
        if id.is_some_and(|id| active.id != id) {
            return;
        }
        let previous = self.active.take();
        if let Some(previous) = previous {
            if previous.mode == InteractionMode::Touch
                && let Some(screen) = previous.screen
            {
                (self.touch)("end", screen);
            }
            if let Some(callback) = self.on_interaction_active.as_mut() {
                callback(false, previous.mode);
            }
        }
    }
}

pub fn create_phone_interaction(
    screen_point: impl FnMut(Point, bool) -> Option<Point> + 'static,
    touch: impl FnMut(&'static str, Point) + 'static,
    orbit: impl FnMut(f64, f64) + 'static,
    zoom_by: impl FnMut(f64) + 'static,
    on_interaction_active: Option<Box<dyn FnMut(bool, InteractionMode)>>,
) -> PhoneInteraction {
    PhoneInteraction {
        screen_point: Box::new(screen_point),
        touch: Box::new(touch),
        orbit: Box::new(orbit),
        zoom_by: Box::new(zoom_by),
        on_interaction_active,
        active: None,
    }
}
