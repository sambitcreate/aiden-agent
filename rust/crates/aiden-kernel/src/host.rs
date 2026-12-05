//! Host capability traits implemented once by the shell. Feature host traits extend them
//! (`pub trait SidebarHost: AppEnv + AppFeedback + AppOverlays { ... }`) instead of
//! re-declaring the clock, motion and toasts on every host.
//!
//! Feature views take the host and a context typed over it. At the Rune pin the root view
//! receives `&mut rune::Cx<S>`; a feature's view reads the environment through a shared
//! borrow and stays generic over its host:
//!
//! ```ignore
//! pub fn view<H: SidebarHost + 'static>(host: &H, cx: &rune::Cx<H>) -> rune::El { ... }
//! // in the shell's root view: sidebar::view(state, &*cx)
//! ```

use aiden_core::Platform;

/// Read-only environment.
pub trait AppEnv {
    /// Wall time (epoch ms) from the injected clock.
    fn now_ms(&self) -> i64;

    /// The platform the shell runs on.
    fn platform(&self) -> Platform;

    /// Reduced motion (system setting or Aiden's Appearance override).
    fn reduced_motion(&self) -> bool {
        false
    }

    /// UI zoom factor.
    fn zoom(&self) -> f32 {
        1.0
    }

    /// Running without a window (tests, offscreen renders).
    fn is_headless(&self) -> bool {
        rune::is_headless()
    }
}

/// Toasts.
pub trait AppFeedback {
    /// A neutral toast.
    fn toast(&mut self, _title: &str, _description: Option<&str>) {}
    /// A success toast.
    fn toast_success(&mut self, _title: &str, _description: Option<&str>) {}
    /// An error toast.
    fn toast_error(&mut self, _title: &str, _description: Option<&str>) {}
}

/// Overlay notifications (so the shell can open and close kernel overlays for a feature).
pub trait AppOverlays {
    /// An overlay opened; `return_focus` is the element focus goes back to.
    fn on_overlay_opened(&mut self, _id: &'static str, _return_focus: Option<String>) {}
    /// An overlay closed.
    fn on_overlay_closed(&mut self, _id: &'static str) {}
}
