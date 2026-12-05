//! Window chrome for the Rust desktop app (D23): macOS keeps its traffic lights; Linux uses the
//! system frame in v0.1 (Aiden's drawn title bar comes later); other hosts use the system frame.

use aiden_core::{EnvSnapshot, Platform};
pub use aiden_shared::window_chrome::{LinuxTitleBarPreference, WindowChrome};

/// The chrome v0.1 draws, whatever the Linux title bar preference says.
#[must_use]
pub fn v0_1_window_chrome(platform: Platform) -> WindowChrome {
    match platform {
        Platform::MacOs => WindowChrome::Mac,
        Platform::Linux | Platform::Other => WindowChrome::System,
    }
}

/// The chrome the Electron app would draw (for later milestones and parity checks).
#[must_use]
pub fn electron_window_chrome(
    platform: Platform,
    preference: LinuxTitleBarPreference,
    env: &EnvSnapshot,
) -> WindowChrome {
    aiden_shared::window_chrome::resolve_window_chrome(platform, preference, env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v0_1_resolves_linux_to_the_system_frame() {
        assert_eq!(v0_1_window_chrome(Platform::MacOs), WindowChrome::Mac);
        assert_eq!(v0_1_window_chrome(Platform::Linux), WindowChrome::System);
        assert_eq!(v0_1_window_chrome(Platform::Other), WindowChrome::System);
    }
}
