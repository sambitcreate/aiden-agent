//! port-of: renderer/lib/focus-regions.test.tsx
//!
//! The region engine's own cases are in `crates/aiden-shell/tests/parity/focus_regions.rs`; this one
//! needs the real device surfaces, which take every ordinary key themselves.

use aiden_core::Platform;
use aiden_desktop::devices::DEVICE_TAB_RENAME_KEY;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_desktop::menu;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{FakeDeviceBackend, IOS_NAME, TestPortsGuard, click_in_view};

/// Puts focus on a device surface.
type Enter<'a> = &'a dyn Fn(&mut AppHarness);

fn f6(app: &mut AppHarness, shift: bool) {
    let mods = rune::Mods { shift, ..rune::Mods::default() };
    app.h.rt.key(rune::KeyEvent { key: rune::Key::Function(6), mods });
    app.pump();
}

fn focused(app: &AppHarness) -> String {
    app.h.focused().map(|k| k.rsplit('/').next().unwrap_or_default().to_owned()).unwrap_or_default()
}

fn bind_model_change(app: &mut AppHarness, mutation: KeybindingMutation) {
    app.h.update(|s, _| {
        menu::save_keybinding_override(s, mutation).expect("save the shortcut");
    });
    app.pump();
}

/// ts: F6 leaves the real ${name}; a saved key wins and disabling restores navigation
///
/// The TS file renders the stream hook and the full viewer apart; here one screen element streams
/// and belongs to the viewer, so the two surfaces are that live screen and the tab's name field.
#[test]
fn f6_leaves_the_real_device_surfaces_a_saved_key_wins_and_disabling_restores_navigation() {
    let backend = FakeDeviceBackend::new();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.send("Open a phone beside this chat.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let open_chat = aiden_shell::sidebar::chat_key(app.state().open_chat_id().expect("the open chat"));
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("the environment panel", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    app.wait_until("devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    app.click_role("button", &format!("Open {IOS_NAME}"));
    app.wait_until("the live frame", |a| {
        let ui = &a.h.state().devices.ui;
        ui.frame.is_some() && ui.input_connected
    });

    let screen = |app: &mut AppHarness| {
        app.h.focus("devices-viewer-screen");
        assert_eq!(focused(app), "devices-viewer-screen");
    };
    let rename = |app: &mut AppHarness| {
        let tab = app.h.state().devices.service_state.as_ref().expect("devices").sessions[0].clone();
        let key = aiden_devices::client::device_tab_key(&tab.host_id, &tab.device_id);
        app.h.update(|s, tx| s.devices.begin_tab_rename(&key, tx));
        app.pump();
        assert!(app.role("textbox", "Device tab name").is_some_and(|n| n.info.focused), "renaming the tab");
    };
    let surfaces: [(&str, Enter); 2] = [("screen", &screen), ("tab name", &rename)];
    for (name, enter) in surfaces {
        let sent = backend.hub_inputs().len();
        enter(&mut app);
        f6(&mut app, false);
        assert_eq!(focused(&app), open_chat, "F6 leaves the {name} for the sidebar's open chat");
        enter(&mut app);
        f6(&mut app, true);
        assert_eq!(focused(&app), COMPOSER_INPUT_KEY, "⇧F6 leaves the {name} for the message box");

        // A saved ⇧F6 runs its command instead of moving between areas.
        let bind = KeybindingMutation::Bind {
            command_id: CommandId::ModelChange,
            binding: "Shift+F6".to_owned(),
            replace: false,
        };
        bind_model_change(&mut app, bind);
        enter(&mut app);
        f6(&mut app, true);
        app.wait_until("the saved command", |a| a.role("combobox", "Search models").is_some_and(|n| n.info.focused));
        app.press("Escape");
        app.press("Escape");
        app.wait_until("the palette to close", |a| {
            a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none()
        });

        // Turning the command off gives the key back to area navigation.
        bind_model_change(
            &mut app,
            KeybindingMutation::SetDisabled { command_id: CommandId::ModelChange, disabled: true },
        );
        enter(&mut app);
        f6(&mut app, true);
        assert_eq!(focused(&app), COMPOSER_INPUT_KEY, "⇧F6 navigates again from the {name}");
        assert!(app.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
        assert_eq!(backend.hub_inputs().len(), sent, "no area key reached the simulator from the {name}");
    }
    assert!(app.h.by_key(DEVICE_TAB_RENAME_KEY).is_none());
}
