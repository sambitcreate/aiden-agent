//! Dock icon surface helper (TS `main/services/dock-icon.ts`).
//!
//! Sets the Dock icon, and shows the Dock tile only when it is hidden. Calling
//! `show()` on a tile that is already visible can cause macOS to drop the window
//! behind other apps on startup icon restore.

/// The slice of the macOS Dock API that changing the Dock icon needs.
pub trait DockIconSurface {
    /// Apply the requested icon identifier or asset.
    fn set_icon(&mut self, icon: &str);
    /// Whether the Dock tile is currently visible.
    fn is_visible(&self) -> bool;
    /// Reveal a hidden Dock tile.
    fn show(&mut self);
}

/// Set the Dock icon and show the Dock tile only if it is currently hidden.
pub fn apply_dock_icon(dock: &mut dyn DockIconSurface, icon: &str) {
    dock.set_icon(icon);
    if !dock.is_visible() {
        dock.show();
    }
}
