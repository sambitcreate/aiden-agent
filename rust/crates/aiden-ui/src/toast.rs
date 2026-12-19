//! `ToastStack`: Sonner 2.0.7's toaster as a state machine (`ui.tsx` `<Toaster position="top-center"
//! offset={52}>`, `node_modules/sonner/dist/index.mjs`). Newest on top; 3 visible; collapsed, the
//! toasts behind the front one peek 14 below it at 95 %, 90 % scale; hovering expands the stack
//! (each at the sum of the heights above it plus 14 a gap) and pauses every timer; a toast lives
//! 4000 ms of unpaused time and is unmounted 200 ms after it is removed. Constants come from the
//! generated `SONNER` tokens.

use aiden_theme::generated::SONNER;

/// `toast.success`, `toast.error`, ...
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastKind {
    #[default]
    Normal,
    Success,
    Info,
    Warning,
    Error,
    Loading,
}

/// An action button on a toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastAction {
    pub label: String,
    pub id: String,
}

/// One toast's content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToastSpec {
    pub kind: ToastKind,
    pub title: String,
    pub description: Option<String>,
    pub action: Option<ToastAction>,
    /// `duration`; `None` takes the toaster's 4000 ms; infinite never times out.
    pub duration_ms: Option<f64>,
}

/// A toast's id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ToastId(pub u64);

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    id: ToastId,
    spec: ToastSpec,
    height: f32,
    remaining_ms: f64,
    started_ms: Option<f64>,
    removed_at: Option<f64>,
}

/// Where one toast sits, relative to the toaster's top edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToastPlacement {
    pub id: ToastId,
    /// 0 is the front (newest).
    pub index: usize,
    pub y: f32,
    pub scale: f32,
    /// Collapsed toasts behind the front take its height and hide their content.
    pub height: f32,
    pub content_visible: bool,
    /// `data-visible`: within the first three.
    pub visible: bool,
    /// Being removed: fading out until it unmounts.
    pub removed: bool,
}

/// The toaster.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToastStack {
    toasts: Vec<Entry>,
    next: u64,
    expanded: bool,
    interacting: bool,
}

impl ToastStack {
    /// No toasts.
    pub fn new() -> Self {
        Self::default()
    }

    fn paused(&self) -> bool {
        self.expanded || self.interacting
    }

    /// `toast(...)`: adds a toast in front, measured at `height`.
    pub fn push(&mut self, spec: ToastSpec, height: f32, now_ms: f64) -> ToastId {
        self.next += 1;
        let id = ToastId(self.next);
        let remaining_ms = spec.duration_ms.unwrap_or(f64::from(SONNER.lifetime_ms));
        let started_ms = if self.paused() { None } else { Some(now_ms) };
        self.toasts.insert(0, Entry { id, spec, height, remaining_ms, started_ms, removed_at: None });
        id
    }

    /// `toast(..., { id })`: updates an existing live toast in place (resetting its timer without
    /// advancing the rest of the stack), or pushes a new toast when `id` is absent or already
    /// dismissed.
    pub fn replace(&mut self, id: ToastId, spec: ToastSpec, height: f32, now_ms: f64) -> ToastId {
        let remaining_ms = spec.duration_ms.unwrap_or(f64::from(SONNER.lifetime_ms));
        let started_ms = if self.paused() { None } else { Some(now_ms) };
        if let Some(existing) = self.toasts.iter_mut().find(|t| t.id == id && t.removed_at.is_none()) {
            existing.spec = spec;
            existing.height = height;
            existing.remaining_ms = remaining_ms;
            existing.started_ms = started_ms;
            return existing.id;
        }
        self.push(spec, height, now_ms)
    }

    /// `toast.dismiss(id)`: starts its exit.
    pub fn dismiss(&mut self, id: ToastId, now_ms: f64) {
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id && t.removed_at.is_none()) {
            t.removed_at = Some(now_ms);
        }
        if self.live_count() <= 1 {
            self.expanded = false;
        }
    }

    fn live_count(&self) -> usize {
        self.toasts.iter().filter(|t| t.removed_at.is_none()).count()
    }

    /// The pointer entered or left the stack (or focus moved into it): expands it and pauses
    /// every timer.
    pub fn set_expanded(&mut self, expanded: bool, now_ms: f64) {
        let expanded = expanded && self.live_count() > 0;
        if expanded == self.expanded {
            return;
        }
        self.expanded = expanded;
        self.retime(now_ms);
    }

    /// A press or swipe on a toast (`interacting`) pauses timers too.
    pub fn set_interacting(&mut self, interacting: bool, now_ms: f64) {
        if interacting != self.interacting {
            self.interacting = interacting;
            self.retime(now_ms);
        }
    }

    fn retime(&mut self, now_ms: f64) {
        let paused = self.paused();
        for t in &mut self.toasts {
            if paused {
                if let Some(start) = t.started_ms.take() {
                    t.remaining_ms -= now_ms - start;
                }
            } else if t.started_ms.is_none() {
                t.started_ms = Some(now_ms);
            }
        }
    }

    /// Whether the stack is expanded.
    pub fn expanded(&self) -> bool {
        self.expanded
    }

    /// The clock reached `now_ms`: times out toasts and unmounts removed ones after 200 ms.
    pub fn tick(&mut self, now_ms: f64) {
        let mut timed_out = Vec::new();
        for t in &self.toasts {
            if t.removed_at.is_none()
                && let Some(start) = t.started_ms
                && t.remaining_ms.is_finite()
                && now_ms - start >= t.remaining_ms
            {
                timed_out.push(t.id);
            }
        }
        for id in timed_out {
            self.dismiss(id, now_ms);
        }
        let unmount = f64::from(SONNER.time_before_unmount_ms);
        self.toasts.retain(|t| t.removed_at.is_none_or(|r| now_ms - r < unmount));
    }

    /// The mounted toasts, newest first.
    pub fn ids(&self) -> Vec<ToastId> {
        self.toasts.iter().map(|t| t.id).collect()
    }

    /// A toast's content.
    pub fn spec(&self, id: ToastId) -> Option<&ToastSpec> {
        self.toasts.iter().find(|t| t.id == id).map(|t| &t.spec)
    }

    /// Where every mounted toast sits.
    pub fn placements(&self) -> Vec<ToastPlacement> {
        let gap = SONNER.gap;
        let front_height = self.toasts.iter().find(|t| t.removed_at.is_none()).map_or(0.0, |t| t.height);
        let mut before = 0.0_f32;
        let mut out = Vec::with_capacity(self.toasts.len());
        for (index, t) in self.toasts.iter().enumerate() {
            let removed = t.removed_at.is_some();
            let (y, scale, height, content_visible) = if self.expanded || index == 0 {
                (index as f32 * gap + before, 1.0, t.height, true)
            } else {
                (gap * index as f32, 1.0 - 0.05 * index as f32, front_height, false)
            };
            before += t.height;
            out.push(ToastPlacement {
                id: t.id,
                index,
                y,
                scale,
                height,
                content_visible,
                visible: index < SONNER.visible,
                removed,
            });
        }
        out
    }
}
