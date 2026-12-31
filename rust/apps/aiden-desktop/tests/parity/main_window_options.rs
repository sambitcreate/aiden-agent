//! port-of: main/windows/main-window-options.test.ts
//!
//! Electron's `webPreferences.sandbox` has no Rune counterpart (there is no renderer process), so
//! the two sandbox assertions have nothing to check; every other assertion is ported.

use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::app::App;
use aiden_desktop::core::window_options::{
    LINUX_DARK_BACKGROUND, LINUX_LIGHT_BACKGROUND, TitleBarStyle, Vibrancy, VibrancyTarget, main_window_options,
    resolve_main_window_translucent_sidebar, resolve_main_window_vibrancy, sync_main_window_vibrancy,
};
use aiden_desktop::launch::{bootstrap, launch_env, test_profile};
use aiden_shared::window_chrome::{WindowChrome, window_chrome_from_argv};
use aiden_theme::{AppearanceConfig, AppearanceMode};

/// ts: macOS keeps inset vibrancy on an opaque native NSWindow
#[test]
fn macos_keeps_aidens_inset_transparent_window_treatment() {
    let options = main_window_options(Platform::MacOs, false, None, true);
    assert_eq!(options.title_bar_style, TitleBarStyle::HiddenInset);
    assert!(options.transparent);
    assert_eq!(options.vibrancy, Some(Vibrancy::Sidebar));
    assert!(options.visual_effect_follows_window);
    assert_eq!(options.traffic_light_position, Some((14.0, 20.0)));
    assert_eq!(window_chrome_from_argv(&options.additional_arguments), Some(WindowChrome::Mac));
}

/// ts: Linux with the system title bar uses compositor-owned opaque native chrome
#[test]
fn linux_with_the_system_title_bar_uses_compositor_owned_opaque_native_chrome() {
    let options = main_window_options(Platform::Linux, false, Some(WindowChrome::System), true);
    assert_eq!(options.title_bar_style, TitleBarStyle::Default);
    assert!(!options.transparent);
    assert_eq!(options.background_color, "#f6f7f9");
    assert_eq!(options.background_color, LINUX_LIGHT_BACKGROUND);
    assert_eq!(options.vibrancy, None);
    assert_eq!(options.traffic_light_position, None);
    assert_eq!(window_chrome_from_argv(&options.additional_arguments), Some(WindowChrome::System));
    assert_eq!(
        main_window_options(Platform::Linux, true, Some(WindowChrome::System), true).background_color,
        "#181b21"
    );
}

/// ts: Linux with Aiden's title bar hides the desktop frame and tells the renderer
#[test]
fn linux_with_aidens_title_bar_hides_the_desktop_frame_and_tells_the_renderer() {
    let options = main_window_options(Platform::Linux, true, Some(WindowChrome::Aiden), true);
    assert_eq!(options.title_bar_style, TitleBarStyle::Hidden);
    assert_eq!(options.title_bar_overlay, None, "Aiden draws its own controls, not the overlay");
    assert!(!options.transparent);
    assert_eq!(options.background_color, LINUX_DARK_BACKGROUND);
    assert_eq!(window_chrome_from_argv(&options.additional_arguments), Some(WindowChrome::Aiden));
}

/// ts: macOS disables vibrancy and restores an opaque backing color when translucentSidebar is false
#[test]
fn macos_disables_vibrancy_when_translucent_sidebar_is_false_while_keeping_transparent_window() {
    let options = main_window_options(Platform::MacOs, false, Some(WindowChrome::Mac), false);
    assert_eq!(options.title_bar_style, TitleBarStyle::HiddenInset);
    assert!(options.transparent);
    assert_eq!(options.background_color, "#00000000");
    assert_eq!(options.vibrancy, None);
    assert!(!options.visual_effect_follows_window);
}

fn split() -> AppearanceConfig {
    let mut split = AppearanceConfig { mode: AppearanceMode::System, ..AppearanceConfig::default() };
    split.light.translucent_sidebar = true;
    split.dark.translucent_sidebar = false;
    split
}

fn with_mode(base: &AppearanceConfig, mode: AppearanceMode) -> AppearanceConfig {
    let mut next = base.clone();
    next.mode = mode;
    next
}

/// ts: resolves sidebar vibrancy from appearance mode and system theme
#[test]
fn resolves_sidebar_vibrancy_from_appearance_mode_and_system_theme() {
    let split = split();
    assert!(resolve_main_window_translucent_sidebar(&split, false));
    assert!(!resolve_main_window_translucent_sidebar(&split, true));
    assert_eq!(resolve_main_window_vibrancy(&split, false, Platform::MacOs), Some(Vibrancy::Sidebar));
    assert_eq!(resolve_main_window_vibrancy(&split, true, Platform::MacOs), None);
    assert_eq!(resolve_main_window_vibrancy(&split, false, Platform::Linux), None);
    assert_eq!(
        resolve_main_window_vibrancy(&with_mode(&split, AppearanceMode::Light), true, Platform::MacOs),
        Some(Vibrancy::Sidebar)
    );
    assert_eq!(resolve_main_window_vibrancy(&with_mode(&split, AppearanceMode::Dark), false, Platform::MacOs), None);
}

struct FakeWindow<'a> {
    destroyed: bool,
    calls: &'a mut Vec<Option<Vibrancy>>,
}

impl VibrancyTarget for FakeWindow<'_> {
    fn is_destroyed(&self) -> bool {
        self.destroyed
    }
    fn set_vibrancy(&mut self, vibrancy: Option<Vibrancy>) {
        self.calls.push(vibrancy);
    }
}

/// ts: syncMainWindowBackdrop swaps vibrancy and fill in a flash-free order and skips no-ops
/// rust-only: a case main had until v0.75.0, "syncMainWindowVibrancy updates live macOS windows and skips destroyed or non-macOS windows"
#[test]
fn sync_main_window_vibrancy_updates_live_macos_windows_and_skips_destroyed_or_non_macos_windows() {
    let base = AppearanceConfig::default();
    let mut dark_solid = with_mode(&base, AppearanceMode::Dark);
    dark_solid.dark.translucent_sidebar = false;
    let sidebar = Some(Some(Vibrancy::Sidebar));
    let mut calls = Vec::new();
    let mut live = FakeWindow { destroyed: false, calls: &mut calls };
    let mac = Platform::MacOs;

    let mut applied = sync_main_window_vibrancy(Some(&mut live), &base, false, mac, None);
    assert_eq!(applied, sidebar);
    // Same vibrancy ("sidebar") does not re-invoke setVibrancy.
    applied = sync_main_window_vibrancy(Some(&mut live), &base, true, mac, applied);
    assert_eq!(applied, sidebar);
    // Actual transition ("sidebar" -> null -> "sidebar") updates once per change.
    applied = sync_main_window_vibrancy(Some(&mut live), &dark_solid, false, mac, applied);
    assert_eq!(applied, Some(None));
    applied = sync_main_window_vibrancy(Some(&mut live), &dark_solid, true, mac, applied);
    assert_eq!(applied, Some(None));
    applied = sync_main_window_vibrancy(Some(&mut live), &base, false, mac, applied);
    assert_eq!(applied, sidebar);
    assert_eq!(*live.calls, vec![Some(Vibrancy::Sidebar), None, Some(Vibrancy::Sidebar)]);

    assert_eq!(sync_main_window_vibrancy(Some(&mut live), &base, false, Platform::Linux, applied), None);
    let mut destroyed_calls = Vec::new();
    let mut destroyed = FakeWindow { destroyed: true, calls: &mut destroyed_calls };
    assert_eq!(sync_main_window_vibrancy(Some(&mut destroyed), &base, false, mac, None), None);
    assert_eq!(sync_main_window_vibrancy(None, &base, false, mac, applied), None);
    assert!(destroyed_calls.is_empty());
    assert_eq!(calls, vec![Some(Vibrancy::Sidebar), None, Some(Vibrancy::Sidebar)]);
}

/// rust-only: the macOS inset title bar maps onto Rune's full-size content with the traffic
/// lights at (14, 20) and drag bands only where the shell marks them; the Linux frames keep the
/// desktop's own title bar.
#[test]
fn the_window_frame_maps_onto_rune_chrome_per_title_bar_style() {
    let mac = main_window_options(Platform::MacOs, false, None, true);
    let (titlebar, chrome) = aiden_desktop::window_chrome(&mac).expect("macOS gets custom chrome");
    assert_eq!(titlebar, rune::Titlebar::new(aiden_shell::look::HEADER_BAND));
    assert!(chrome.full_size_content);
    assert!(chrome.drag_regions);
    assert_eq!(chrome.traffic_lights, Some((14.0, 20.0)));

    let system = main_window_options(Platform::Linux, false, Some(WindowChrome::System), true);
    assert!(aiden_desktop::window_chrome(&system).is_none());
    let aiden = main_window_options(Platform::Linux, false, Some(WindowChrome::Aiden), true);
    assert!(aiden_desktop::window_chrome(&aiden).is_none(), "Linux keeps a native frame in v0.1");
}

/// rust-only: the window opens at the saved size (never below the minimum), else 1280×800.
#[test]
fn the_window_opens_at_the_saved_size_or_the_default() {
    use aiden_shell_core::window_state::{MainWindowState, WindowBounds};
    assert_eq!(aiden_desktop::initial_window_size(&MainWindowState::default()), (1280.0, 800.0));
    let saved = MainWindowState {
        bounds: Some(WindowBounds { x: 40, y: 60, width: 1440, height: 900 }),
        ..MainWindowState::default()
    };
    assert_eq!(aiden_desktop::initial_window_size(&saved), (1440.0, 900.0));
    let tiny = MainWindowState { bounds: Some(WindowBounds { x: 0, y: 0, width: 10, height: 10 }), ..saved };
    assert_eq!(aiden_desktop::initial_window_size(&tiny), (390.0, 456.0));
}

/// The app's window keeps enough of a long chat's scrolled-out rows built (Rune-only: its default
/// holds 256 rows).
#[test]
fn the_main_window_keeps_a_long_chats_rows_warm() {
    let root = tempfile::tempdir().expect("profile");
    let paths = test_profile(root.path());
    bootstrap(&paths).expect("bootstrap the profile");
    let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
    let state = aiden_desktop::ui_state::load_window_state(&paths.user_data);
    let window = aiden_desktop::rune_app(move || App::new(paths, env), &state)
        .headless_runtime((1280.0, 800.0), rune::Env::default());
    assert_eq!(window.virtual_row_cold_budget(), (4 << 20, 2_048));
}

/// ts: Linux tiling WMs under system chrome auto-hide the GTK menu bar and enable the in-bar menu button
#[test]
fn linux_tiling_wm_system_chrome_auto_hides_menu_bar_and_enables_window_menu_button() {
    use aiden_desktop::core::window_options::main_window_options_with_env;
    use aiden_shared::window_chrome::window_menu_from_argv;

    let hyprland = EnvSnapshot::from_pairs([("HYPRLAND_INSTANCE_SIGNATURE", "sig")]);
    let options = main_window_options_with_env(Platform::Linux, true, Some(WindowChrome::System), false, &hyprland);
    assert!(options.auto_hide_menu_bar);
    assert_eq!(window_menu_from_argv(&options.additional_arguments), Some(true));

    let gnome = EnvSnapshot::from_pairs([("XDG_CURRENT_DESKTOP", "GNOME")]);
    let gnome_sys = main_window_options_with_env(Platform::Linux, false, Some(WindowChrome::System), false, &gnome);
    assert!(!gnome_sys.auto_hide_menu_bar);
    assert_eq!(window_menu_from_argv(&gnome_sys.additional_arguments), Some(false));

    let gnome_aiden = main_window_options_with_env(Platform::Linux, false, Some(WindowChrome::Aiden), false, &gnome);
    assert!(!gnome_aiden.auto_hide_menu_bar);
    assert_eq!(window_menu_from_argv(&gnome_aiden.additional_arguments), Some(true));
}
