//! port-of: tests/e2e/linux-window-controls.spec.ts

mod background_tray;

use aiden_core::Platform;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::appearance::{SAVE_DEBOUNCE_MS, WINDOW_GROUP_KEY};
use aiden_json::Value;
use aiden_shared::window_chrome::WindowChrome;
use aiden_shell::split::{FORWARD_KEY, MAIN_MENU_KEY, TOGGLE_KEY};
use aiden_shell::top_bar::{TITLE_KEY, TOP_BAR_KEY};
use aiden_shell::window_controls::WINDOW_CONTROLS_KEY;
use aiden_shell_core::route::Route;

fn linux_options() -> Options {
    Options::default().with_platform(Platform::Linux)
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn rect_of(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h
        .rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .map(|e| e.rect)
        .unwrap_or_else(|| panic!("expected element with key {key:?}"))
}

fn start_chat(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    app.fill(COMPOSER_INPUT_KEY, "Window controls check");
    app.click_button("Send message");
    app.wait_until("chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
}

/// ts: draws the window controls in the top bar instead of a desktop title bar
#[test]
fn draws_the_window_controls_in_the_top_bar_instead_of_a_desktop_title_bar() {
    let mut app = AppHarness::launch(linux_options().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 800.0));
    start_chat(&mut app);

    assert_eq!(app.state().window_chrome, WindowChrome::Aiden);
    assert!(!app.state().menu_bar_visible());

    let controls = app.role("group", "Window").expect("Window controls group");
    let control_buttons = app.within(&controls.info.path, "button");
    assert_eq!(control_buttons.len(), 3, "Minimize, Maximize, Close");
    assert!(app.role("button", "Minimize").is_some());
    assert!(app.role("button", "Maximize").is_some());
    assert!(app.role("button", "Close").is_some());

    // The controls sit in the top-right corner of the 52px bar.
    let controls_box = rect_of(&app, WINDOW_CONTROLS_KEY);
    assert_eq!(controls_box[1].round(), 0.0, "controls top sits at y=0: {controls_box:?}");
    assert_eq!(
        (controls_box[0] + controls_box[2]).round(),
        1280.0,
        "controls right edge sits at viewport width: {controls_box:?}"
    );

    // The leading cluster starts at the window edge with the main menu first;
    // no space is held for macOS traffic lights.
    assert!(app.role("button", "Main menu").is_some());
    let menu_box = rect_of(&app, MAIN_MENU_KEY);
    assert!(menu_box[0].round() < 20.0, "Main menu starts near window edge: {menu_box:?}");

    // No top-bar action sits under the window controls.
    let header = app.h.by_key(TOP_BAR_KEY).expect("top bar");
    let actions = app.within(&header.info.path, "button");
    assert!(!actions.is_empty(), "the top bar has actions");
    for action in actions {
        let action_box = action.info.rect;
        if action_box[2] <= 0.0 || action_box[3] <= 0.0 {
            continue;
        }
        assert!(
            !overlaps(action_box, controls_box),
            "top bar action {:?} ({action_box:?}) overlaps window controls ({controls_box:?})",
            action.name()
        );
    }

    // A docked Environment panel takes the corner, so its tab strip makes room
    // instead of the chat header.
    app.resize((1600.0, 800.0));
    app.pump();
    app.click_key(aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY);
    // The panel slides in; read again until it settles (Playwright reads the settled layout).
    let check = |a: &AppHarness| -> String {
        let Some(strip) = a.h.by_key(aiden_desktop::environment_ui::TOOLS_HEADER_KEY) else {
            return "no Environment tab strip".to_owned();
        };
        let strip_box = strip.info.rect;
        if (strip_box[0] + strip_box[2]).round() != 1600.0 {
            return format!("at 1600px the Environment panel docks against the right edge: {strip_box:?}");
        }
        let docked_controls = rect_of(a, WINDOW_CONTROLS_KEY);
        let actions = a.within(&strip.info.path, "button");
        if actions.is_empty() {
            return "the Environment tab strip has no actions".to_owned();
        }
        for action in actions {
            if overlaps(action.info.rect, docked_controls) {
                return format!(
                    "docked Environment header action {:?} ({:?}) overlaps window controls ({docked_controls:?})",
                    action.name(),
                    action.info.rect
                );
            }
        }
        "ok".to_owned()
    };
    if !app.try_wait_until(5_000, &|a| check(a) == "ok") {
        panic!("{}", check(&app));
    }
    app.click_button("Hide Environment");
    app.resize((1280.0, 800.0));
    app.pump();

    // Maximize follows the window's state, and full screen hides the controls.
    app.h.update(|s, _| s.set_window_state(true, false));
    app.pump();
    assert!(app.role("button", "Restore").is_some(), "maximized window shows Restore");

    app.h.update(|s, _| s.set_window_state(false, true));
    app.pump();
    assert!(app.role("group", "Window").is_none(), "full screen hides window controls");

    app.h.update(|s, _| s.set_window_state(false, false));
    app.pump();
    assert!(app.role("button", "Maximize").is_some(), "leaving full screen restores Maximize");

    // Minimize reaches the main window.
    let before = app.state().shell_cores.window.minimize_calls;
    app.click_button("Minimize");
    assert_eq!(app.state().shell_cores.window.minimize_calls, before + 1);
}

/// ts: the system title bar switch takes effect on the next launch
#[test]
fn the_system_title_bar_switch_takes_effect_on_the_next_launch() {
    let mut app = AppHarness::launch(linux_options().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    assert!(app.button("Window Aiden title bar").is_some());
    crate::open_settings_card(&mut app, WINDOW_GROUP_KEY);

    assert!(app.role("switch", "Use system title bar").is_some());
    assert!(!app.has_state("switch", "Use system title bar", "checked"), "switch starts unchecked under Aiden chrome");
    app.h.update(|_, tx| tx.scroll_to_y(aiden_feature_settings::shell::CONTENT_KEY, 1200.0));
    app.pump();
    app.click_role("switch", "Use system title bar");

    assert!(app.has_state("switch", "Use system title bar", "checked"), "switch becomes checked");
    assert!(
        app.has_text_containing("Takes effect the next time you open Aiden."),
        "restart hint appears after toggling"
    );
    // Aiden's controls stay until the relaunch.
    assert!(app.role("group", "Window").is_some());

    // The preference is saved after a short debounce.
    app.advance_clock(SAVE_DEBOUNCE_MS as u64 + 100);
    let saved = read_json(&app.paths().user_data.join("settings.json"));
    assert_eq!(
        saved
            .get("settings")
            .and_then(|s| s.get("appearance"))
            .and_then(|a| a.get("linuxTitleBar"))
            .and_then(Value::as_str),
        Some("system")
    );

    let app = app.relaunch();
    assert_eq!(app.state().window_chrome, WindowChrome::System);
    assert!(app.role("group", "Window").is_none());
    assert!(app.role("button", "Main menu").is_none());
    assert!(app.state().menu_bar_visible());
}

/// ts: the window controls stay on top of setup's own dialogs
#[test]
fn the_window_controls_stay_on_top_of_setups_own_dialogs() {
    let mut app = AppHarness::launch(linux_options().empty());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    // The usage-data row's "What’s sent" sheet sits on Step 1 in `#1047`, over the setup dialog.
    app.click_button("What’s sent");
    app.wait_until("the What’s sent sheet", |a| a.role("dialog", "What’s sent").is_some());

    // Window controls remain positioned above the modal dialog and clickable at their centers.
    // The modal hides the rest of the app, but each window button is still what a press at its
    // centre lands on.
    for (key, label) in [("window-minimize", "Minimize"), ("window-maximize", "Maximize"), ("window-close", "Close")] {
        let b = rect_of(&app, key);
        assert!(b[2] > 0.0 && b[3] > 0.0, "{label} has non-zero bounds");
        let picked = app.h.rt.element_at(b[0] + b[2] / 2.0, b[1] + b[3] / 2.0).expect("an element under the centre");
        assert!(
            picked.key() == Some(key) || picked.path().split('/').any(|segment| segment == key),
            "a press at {label}'s centre lands on {:?} ({})",
            picked.key(),
            picked.path()
        );
    }

    let before = app.state().shell_cores.window.minimize_calls;
    let min_box = rect_of(&app, "window-minimize");
    app.h.click_at(min_box[0] + min_box[2] / 2.0, min_box[1] + min_box[3] / 2.0);
    app.pump();
    assert_eq!(app.state().shell_cores.window.minimize_calls, before + 1);
    // A window action is not a press outside the dialog.
    assert!(app.role("dialog", "What’s sent").is_some(), "clicking Minimize does not dismiss the What’s sent sheet");
    // The sheet's modal hides setup from assistive tech (as TS notes), so read its state instead.
    assert!(app.state().onboarding_ui.open, "the setup dialog stays too");
}

/// ts: default to system chrome with an auto-hidden menu bar and in-bar Main menu button
///
/// `#1079` (linux-window-controls.spec.ts:220-235 at v0.74): the desktop's menu bar is hidden there,
/// and the main menu button opens the same menu.
#[test]
fn tiling_window_managers_default_to_the_system_title_bar() {
    for session in [("XDG_CURRENT_DESKTOP", "sway"), ("HYPRLAND_INSTANCE_SIGNATURE", "sig")] {
        let mut app = AppHarness::launch(linux_options().with_env(session.0, session.1));
        app.finish_lm_studio_onboarding();
        assert_eq!(app.state().window_chrome, WindowChrome::System);
        assert!(app.role("group", "Window").is_none());
        assert!(!app.state().menu_bar_visible());
        assert!(rect_of(&app, MAIN_MENU_KEY)[0].round() < 20.0, "the main menu starts at the window's edge");
        // On Linux Rune hands the menu to the app's hook, which draws it in the window.
        app.h.rt.set_in_window_popup_menus(true);
        app.h.rt.set_on_popup_menu(Some(aiden_desktop::on_popup_menu));
        app.click_button("Main menu");
        app.wait_until("the application menu", |a| a.role("menuitem", "File").is_some());
    }
}

/// The headers that span the window make room for the whole leading cluster, the main menu button
/// included, while the sidebar is collapsed (`renderer/components/split-view-inset.ts:13-15`).
#[test]
fn page_headers_clear_the_main_menu_button_on_tiling_window_managers() {
    let options =
        linux_options().with_env("XDG_CURRENT_DESKTOP", "sway").with_env("AIDEN_EXPERIMENTAL_CREATE_IMAGES", "1");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    for (location, title) in [("/profile", "Profile"), ("/images", "Images")] {
        app.h.update(|s, _| s.navigate(Route::parse(location)));
        app.wait_until(title, |a| a.role("heading", title).is_some());
        if !app.state().shell.split.state().collapsed {
            app.click_key(TOGGLE_KEY);
        }
        // Only the end of the slide counts: on its way the title passes the button.
        app.h.settle();
        let forward = rect_of(&app, FORWARD_KEY);
        let heading = app.role("heading", title).expect("the page's title").info.rect;
        assert!(forward[0] < 200.0, "the sidebar is collapsed: {forward:?}");
        assert!(
            heading[0] >= forward[0] + forward[2],
            "{title}'s title {heading:?} sits under the forward button {forward:?}"
        );
    }
}

/// rust-only (`#1047` F2): Linux Aiden window controls never overlap "Skip provider" on Step 2.
#[test]
fn onboarding_step_two_skip_provider_clears_linux_window_controls() {
    let mut app = AppHarness::launch(linux_options().empty());
    app.resize((1280.0, 800.0));
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill(aiden_feature_onboarding::view::NAME_KEY, aiden_e2e::E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());

    let skip_rect = rect_of(&app, aiden_feature_onboarding::view::SKIP_KEY);
    let controls_rect = rect_of(&app, WINDOW_CONTROLS_KEY);
    assert!(skip_rect[2] > 0.0 && skip_rect[3] > 0.0, "Skip provider has non-zero bounds: {skip_rect:?}");
    assert!(
        controls_rect[2] > 0.0 && controls_rect[3] > 0.0,
        "Window controls have non-zero bounds: {controls_rect:?}"
    );
    assert!(
        !overlaps(skip_rect, controls_rect),
        "Skip provider ({skip_rect:?}) overlaps Linux window controls ({controls_rect:?})"
    );
    assert!(
        skip_rect[0] + skip_rect[2] <= controls_rect[0],
        "Skip provider right edge must sit clear of Linux window controls: skip={skip_rect:?}, controls={controls_rect:?}"
    );
}
