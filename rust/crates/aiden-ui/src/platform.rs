//! Platform rendering rules (D24): Linux draws text like Chromium on Linux
//! (`FontSmoothing::WindfoilChromium`); only macOS maps the `fontSmoothing` setting to CoreText's
//! `On`/`Off`; only macOS with `translucentSidebar` gets the sidebar material.

use rune::text::FontSmoothing;

/// A desktop host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    MacOs,
    Linux,
    Windows,
}

impl Host {
    /// The host this binary was built for.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Host::MacOs
        } else if cfg!(target_os = "windows") {
            Host::Windows
        } else {
            Host::Linux
        }
    }
}

/// The text smoothing for a host and the `fontSmoothing` appearance setting.
///
/// On macOS `fontSmoothing: true` is Chromium's `-webkit-font-smoothing: antialiased` (Rune `Off`)
/// and `false` is subpixel-style smoothing (Rune `On`). Elsewhere the setting has no effect.
pub fn font_smoothing(host: Host, setting: bool) -> FontSmoothing {
    match host {
        Host::MacOs if setting => FontSmoothing::Off,
        Host::MacOs => FontSmoothing::On,
        Host::Linux => FontSmoothing::WindfoilChromium,
        Host::Windows => FontSmoothing::DirectWrite,
    }
}

/// Whether the sidebar draws the system sidebar material.
pub fn sidebar_material(host: Host, translucent_sidebar: bool) -> Option<rune::SystemMaterial> {
    (host == Host::MacOs && translucent_sidebar).then_some(rune::SystemMaterial::Sidebar)
}
