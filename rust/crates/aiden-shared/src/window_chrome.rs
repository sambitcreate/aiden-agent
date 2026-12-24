//! `renderer/shared/window-chrome.ts`: which window chrome the main window uses.

use aiden_core::{EnvSnapshot, Platform};
use aiden_json::Value;

/// `WindowChrome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowChrome {
    /// macOS traffic lights.
    Mac,
    /// Aiden-drawn Linux controls.
    Aiden,
    /// The desktop's own title bar.
    System,
}

impl WindowChrome {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Aiden => "aiden",
            Self::System => "system",
        }
    }

    /// `isWindowChrome`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mac" => Some(Self::Mac),
            "aiden" => Some(Self::Aiden),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

/// `LinuxTitleBarPreference`, stored in Appearance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum LinuxTitleBarPreference {
    /// Detect.
    #[default]
    Auto,
    /// Aiden's controls.
    Aiden,
    /// The system title bar.
    System,
}

impl LinuxTitleBarPreference {
    /// `isLinuxTitleBarPreference`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "aiden" => Some(Self::Aiden),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

/// `WINDOW_CHROME_ARGUMENT`.
pub const WINDOW_CHROME_ARGUMENT: &str = "--aiden-window-chrome=";
/// `WINDOW_MENU_ARGUMENT` (`#1079`).
pub const WINDOW_MENU_ARGUMENT: &str = "--aiden-window-menu=";

const TILING_DESKTOPS: [&str; 10] =
    ["sway", "hyprland", "i3", "niri", "river", "qtile", "bspwm", "awesome", "dwm", "xmonad"];
const TILING_SOCKETS: [&str; 4] = ["SWAYSOCK", "HYPRLAND_INSTANCE_SIGNATURE", "I3SOCK", "NIRI_SOCKET"];

/// `isTilingWindowManager`.
pub fn is_tiling_window_manager(env: &EnvSnapshot) -> bool {
    if TILING_SOCKETS.iter().any(|name| env.non_empty(name).is_some()) {
        return true;
    }
    let desktops = format!(
        "{}:{}:{}",
        env.get("XDG_CURRENT_DESKTOP").unwrap_or(""),
        env.get("XDG_SESSION_DESKTOP").unwrap_or(""),
        env.get("DESKTOP_SESSION").unwrap_or("")
    )
    .to_lowercase();
    desktops.split([':', ';']).any(|name| TILING_DESKTOPS.contains(&crate::js::trim(name)))
}

/// `resolveWindowChrome`.
pub fn resolve_window_chrome(
    platform: Platform,
    preference: LinuxTitleBarPreference,
    env: &EnvSnapshot,
) -> WindowChrome {
    match platform {
        Platform::MacOs => WindowChrome::Mac,
        Platform::Other => WindowChrome::System,
        Platform::Linux => match preference {
            LinuxTitleBarPreference::Aiden => WindowChrome::Aiden,
            LinuxTitleBarPreference::System => WindowChrome::System,
            LinuxTitleBarPreference::Auto if is_tiling_window_manager(env) => WindowChrome::System,
            LinuxTitleBarPreference::Auto => WindowChrome::Aiden,
        },
    }
}

/// `windowChromeFromArgv`: the first argument with the prefix decides.
pub fn window_chrome_from_argv<S: AsRef<str>>(argv: &[S]) -> Option<WindowChrome> {
    let entry = argv.iter().map(AsRef::as_ref).find(|value| value.starts_with(WINDOW_CHROME_ARGUMENT))?;
    WindowChrome::parse(&entry[WINDOW_CHROME_ARGUMENT.len()..])
}

/// `windowMenuFromArgv` (`#1079`): whether the renderer should show the in-bar main menu button.
pub fn window_menu_from_argv<S: AsRef<str>>(argv: &[S]) -> Option<bool> {
    let entry = argv.iter().map(AsRef::as_ref).find(|value| value.starts_with(WINDOW_MENU_ARGUMENT))?;
    match &entry[WINDOW_MENU_ARGUMENT.len()..] {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// Whether Linux tiling WMs auto-hide the unthemed GTK menu strip (`#1079`).
pub fn should_hide_tiling_menu_bar(platform: Platform, chrome: WindowChrome, env: &EnvSnapshot) -> bool {
    platform == Platform::Linux && chrome == WindowChrome::System && is_tiling_window_manager(env)
}

/// Whether the main window shows the in-bar menu button (`#1079`).
pub fn should_show_window_menu_button(platform: Platform, chrome: WindowChrome, env: &EnvSnapshot) -> bool {
    chrome == WindowChrome::Aiden || should_hide_tiling_menu_bar(platform, chrome, env)
}

/// `WindowControlsState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowControlsState {
    /// Maximized.
    pub maximized: bool,
    /// Full screen.
    pub full_screen: bool,
}

/// `parseWindowControlsState`.
pub fn parse_window_controls_state(value: &Value) -> Option<WindowControlsState> {
    let record = value.as_object()?;
    Some(WindowControlsState {
        maximized: record.get("maximized")?.as_bool()?,
        full_screen: record.get("fullScreen")?.as_bool()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_menu_from_argv_and_tiling_policy_match_hyprland_rules() {
        assert_eq!(window_menu_from_argv(&["--aiden-window-menu=1"]), Some(true));
        assert_eq!(window_menu_from_argv(&["--aiden-window-menu=0"]), Some(false));
        assert_eq!(window_menu_from_argv(&["--aiden-window-menu=yes"]), None);
        assert_eq!(window_menu_from_argv(&["--aiden-window-chrome=system"]), None);

        let hyprland = EnvSnapshot::from_pairs([("HYPRLAND_INSTANCE_SIGNATURE", "sig")]);
        assert!(should_hide_tiling_menu_bar(Platform::Linux, WindowChrome::System, &hyprland));
        assert!(should_show_window_menu_button(Platform::Linux, WindowChrome::System, &hyprland));
        assert!(!should_hide_tiling_menu_bar(Platform::Linux, WindowChrome::Aiden, &hyprland));
        assert!(should_show_window_menu_button(Platform::Linux, WindowChrome::Aiden, &hyprland));

        let gnome = EnvSnapshot::from_pairs([("XDG_CURRENT_DESKTOP", "GNOME")]);
        assert!(!should_hide_tiling_menu_bar(Platform::Linux, WindowChrome::System, &gnome));
        assert!(!should_show_window_menu_button(Platform::Linux, WindowChrome::System, &gnome));
        assert!(should_show_window_menu_button(Platform::Linux, WindowChrome::Aiden, &gnome));
        assert!(!should_show_window_menu_button(Platform::MacOs, WindowChrome::Mac, &hyprland));
    }
}
