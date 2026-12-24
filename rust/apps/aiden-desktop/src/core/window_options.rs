//! Port of `main/windows/main-window-options.ts`: the main window's options per platform and the
//! macOS sidebar vibrancy that follows the active appearance (D24).

use aiden_core::{EnvSnapshot, Platform};
use aiden_shared::window_chrome::{
    WINDOW_CHROME_ARGUMENT, WINDOW_MENU_ARGUMENT, WindowChrome, should_hide_tiling_menu_bar,
    should_show_window_menu_button,
};
use aiden_theme::{AppearanceConfig, AppearanceMode};

/// `MainWindowVibrancy`: `Some(Sidebar)` or `None` (`null`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vibrancy {
    Sidebar,
}

/// `titleBarStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleBarStyle {
    /// macOS: content under an inset, title-less bar with the traffic lights.
    HiddenInset,
    /// Linux "aiden" chrome: no desktop frame.
    Hidden,
    /// The compositor's own title bar.
    Default,
}

/// The `BrowserWindowConstructorOptions` fields the main window sets, as data.
#[derive(Debug, Clone, PartialEq)]
pub struct MainWindowOptions {
    pub width: f32,
    pub height: f32,
    pub min_width: f32,
    pub min_height: f32,
    /// Hidden until ready.
    pub show: bool,
    pub title_bar_style: TitleBarStyle,
    pub traffic_light_position: Option<(f32, f32)>,
    /// `#rrggbb` or `#rrggbbaa`.
    pub background_color: &'static str,
    pub transparent: bool,
    pub vibrancy: Option<Vibrancy>,
    /// `visualEffectState: "followWindow"`.
    pub visual_effect_follows_window: bool,
    /// `titleBarOverlay` (never set: Aiden draws its own controls).
    pub title_bar_overlay: Option<()>,
    /// Auto-hide unthemed GTK menu strip on Linux tiling WMs with system chrome (`#1079`).
    pub auto_hide_menu_bar: bool,
    /// What the content is told about the window controls (`--aiden-window-chrome=`, `--aiden-window-menu=`).
    pub additional_arguments: Vec<String>,
}

/// `resolveMainWindowTranslucentSidebar`.
pub fn resolve_main_window_translucent_sidebar(appearance: &AppearanceConfig, system_prefers_dark: bool) -> bool {
    let dark =
        appearance.mode == AppearanceMode::Dark || (appearance.mode == AppearanceMode::System && system_prefers_dark);
    if dark { appearance.dark.translucent_sidebar } else { appearance.light.translucent_sidebar }
}

/// `resolveMainWindowVibrancy`.
pub fn resolve_main_window_vibrancy(
    appearance: &AppearanceConfig,
    system_prefers_dark: bool,
    platform: Platform,
) -> Option<Vibrancy> {
    if platform != Platform::MacOs {
        return None;
    }
    resolve_main_window_translucent_sidebar(appearance, system_prefers_dark).then_some(Vibrancy::Sidebar)
}

/// `MainWindowVibrancyTarget`.
pub trait VibrancyTarget {
    fn is_destroyed(&self) -> bool;
    fn set_vibrancy(&mut self, vibrancy: Option<Vibrancy>);
}

/// `syncMainWindowVibrancy`: the outer `None` is `undefined` (nothing applied); the inner value
/// is the vibrancy now in force.
pub fn sync_main_window_vibrancy(
    window: Option<&mut dyn VibrancyTarget>,
    appearance: &AppearanceConfig,
    system_prefers_dark: bool,
    platform: Platform,
    previous: Option<Option<Vibrancy>>,
) -> Option<Option<Vibrancy>> {
    let window = window?;
    if platform != Platform::MacOs || window.is_destroyed() {
        return None;
    }
    let next = resolve_main_window_vibrancy(appearance, system_prefers_dark, platform);
    if previous != Some(next) {
        window.set_vibrancy(next);
    }
    Some(next)
}

/// The Electron Linux window colours (also the golden render contract's opaque base).
pub const LINUX_LIGHT_BACKGROUND: &str = "#f6f7f9";
pub const LINUX_DARK_BACKGROUND: &str = "#181b21";

/// `mainWindowOptions(preload, platform, dark, chrome, translucentSidebar, env)` (`#1079`).
pub fn main_window_options_with_env(
    platform: Platform,
    dark: bool,
    chrome: Option<WindowChrome>,
    translucent_sidebar: bool,
    env: &EnvSnapshot,
) -> MainWindowOptions {
    let mac = platform == Platform::MacOs;
    let chrome = chrome.unwrap_or(if mac { WindowChrome::Mac } else { WindowChrome::System });
    let hide_tiling_menu_bar = should_hide_tiling_menu_bar(platform, chrome, env);
    let show_window_menu = should_show_window_menu_button(platform, chrome, env);
    let shared = MainWindowOptions {
        width: 1000.0,
        height: 700.0,
        min_width: 390.0,
        min_height: 456.0,
        show: false,
        title_bar_style: TitleBarStyle::Default,
        traffic_light_position: None,
        background_color: "",
        transparent: false,
        vibrancy: None,
        visual_effect_follows_window: false,
        title_bar_overlay: None,
        auto_hide_menu_bar: false,
        additional_arguments: vec![
            format!("{WINDOW_CHROME_ARGUMENT}{}", chrome.as_str()),
            format!("{WINDOW_MENU_ARGUMENT}{}", if show_window_menu { "1" } else { "0" }),
        ],
    };
    if !mac {
        return MainWindowOptions {
            background_color: if dark { LINUX_DARK_BACKGROUND } else { LINUX_LIGHT_BACKGROUND },
            title_bar_style: if chrome == WindowChrome::Aiden { TitleBarStyle::Hidden } else { TitleBarStyle::Default },
            auto_hide_menu_bar: hide_tiling_menu_bar,
            transparent: false,
            ..shared
        };
    }
    MainWindowOptions {
        title_bar_style: TitleBarStyle::HiddenInset,
        traffic_light_position: Some((14.0, 20.0)),
        background_color: "#00000000",
        transparent: true,
        vibrancy: translucent_sidebar.then_some(Vibrancy::Sidebar),
        visual_effect_follows_window: translucent_sidebar,
        ..shared
    }
}

/// `mainWindowOptions(preload, platform, dark, chrome, translucentSidebar)`.
pub fn main_window_options(
    platform: Platform,
    dark: bool,
    chrome: Option<WindowChrome>,
    translucent_sidebar: bool,
) -> MainWindowOptions {
    main_window_options_with_env(platform, dark, chrome, translucent_sidebar, &EnvSnapshot::default())
}
