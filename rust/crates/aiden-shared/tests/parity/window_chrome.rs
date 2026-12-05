//! port-of: renderer/shared/window-chrome.test.ts

use aiden_core::{EnvSnapshot, Platform};
use aiden_json::{Value, json};
use aiden_shared::window_chrome::{
    LinuxTitleBarPreference as Pref, WindowChrome, WindowControlsState, is_tiling_window_manager,
    parse_window_controls_state, resolve_window_chrome, window_chrome_from_argv,
};

fn env(pairs: &[(&str, &str)]) -> EnvSnapshot {
    EnvSnapshot::from_pairs(pairs.iter().copied())
}

fn gnome() -> EnvSnapshot {
    env(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"), ("XDG_SESSION_TYPE", "wayland")])
}

/// ts: macOS always keeps its traffic lights and other non-Linux hosts their native frame
#[test]
fn macos_always_keeps_its_traffic_lights_and_other_non_linux_hosts_their_native_frame() {
    for preference in [Pref::Auto, Pref::Aiden, Pref::System] {
        assert_eq!(resolve_window_chrome(Platform::MacOs, preference, &gnome()), WindowChrome::Mac);
        assert_eq!(
            resolve_window_chrome(Platform::from_node_name("win32"), preference, &env(&[])),
            WindowChrome::System
        );
    }
}

/// ts: Linux draws Aiden's title bar on desktops like GNOME and KDE by default
#[test]
fn linux_draws_aidens_title_bar_on_desktops_like_gnome_and_kde_by_default() {
    assert_eq!(resolve_window_chrome(Platform::Linux, Pref::Auto, &gnome()), WindowChrome::Aiden);
    assert_eq!(
        resolve_window_chrome(Platform::Linux, Pref::Auto, &env(&[("XDG_CURRENT_DESKTOP", "KDE")])),
        WindowChrome::Aiden
    );
    assert_eq!(resolve_window_chrome(Platform::Linux, Pref::Auto, &env(&[])), WindowChrome::Aiden);
}

/// ts: tiling window managers default to the system title bar
#[test]
fn tiling_window_managers_default_to_the_system_title_bar() {
    let tiling = [
        ("XDG_CURRENT_DESKTOP", "sway"),
        ("XDG_CURRENT_DESKTOP", "Hyprland"),
        ("XDG_CURRENT_DESKTOP", "i3"),
        ("XDG_SESSION_DESKTOP", "niri"),
        ("DESKTOP_SESSION", "bspwm"),
        ("SWAYSOCK", "/run/user/1000/sway-ipc.sock"),
        ("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
        ("I3SOCK", "/run/user/1000/i3/ipc-socket"),
    ];
    for pair in tiling {
        let e = env(&[pair]);
        assert!(is_tiling_window_manager(&e), "{pair:?}");
        assert_eq!(resolve_window_chrome(Platform::Linux, Pref::Auto, &e), WindowChrome::System, "{pair:?}");
    }
    // A desktop name that merely contains a tiling WM's name is not one.
    assert!(!is_tiling_window_manager(&env(&[("XDG_CURRENT_DESKTOP", "swaylike-gnome")])));
}

/// ts: an explicit Linux choice wins over detection
#[test]
fn an_explicit_linux_choice_wins_over_detection() {
    assert_eq!(
        resolve_window_chrome(Platform::Linux, Pref::Aiden, &env(&[("XDG_CURRENT_DESKTOP", "sway")])),
        WindowChrome::Aiden
    );
    assert_eq!(resolve_window_chrome(Platform::Linux, Pref::System, &gnome()), WindowChrome::System);
}

/// ts: the renderer reads its chrome from the command line and ignores anything else
#[test]
fn the_renderer_reads_its_chrome_from_the_command_line_and_ignores_anything_else() {
    assert_eq!(
        window_chrome_from_argv(&["electron", "--type=renderer", "--aiden-window-chrome=aiden"]),
        Some(WindowChrome::Aiden)
    );
    assert_eq!(window_chrome_from_argv(&["--aiden-window-chrome=system"]), Some(WindowChrome::System));
    assert_eq!(window_chrome_from_argv(&["--aiden-window-chrome=fancy"]), None);
    assert_eq!(window_chrome_from_argv(&["--type=renderer"]), None);
}

/// ts: window state payloads must carry both flags as booleans
#[test]
fn window_state_payloads_must_carry_both_flags_as_booleans() {
    assert_eq!(
        parse_window_controls_state(&json!({"maximized": true, "fullScreen": false})),
        Some(WindowControlsState { maximized: true, full_screen: false })
    );
    assert_eq!(parse_window_controls_state(&json!({"maximized": "yes", "fullScreen": false})), None);
    assert_eq!(parse_window_controls_state(&json!({"maximized": true})), None);
    assert_eq!(parse_window_controls_state(&Value::Null), None);
}
