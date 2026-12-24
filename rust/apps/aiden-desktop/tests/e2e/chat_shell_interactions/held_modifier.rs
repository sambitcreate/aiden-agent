//! Holding and releasing the platform's shortcut key.

use aiden_core::Platform;
use aiden_e2e::AppHarness;

use super::primary_mods;

pub(super) fn send_primary_modifier_hold(app: &mut AppHarness, pressed: bool) {
    let key = if Platform::current() == Platform::MacOs {
        rune::PhysicalKeyCode::SuperLeft
    } else {
        rune::PhysicalKeyCode::ControlLeft
    };
    let mods = if pressed { primary_mods() } else { rune::Mods::default() };
    app.h.rt.physical_input(rune::PhysicalInput::Key {
        key,
        mods,
        pressed,
        repeat: false,
        text: None,
        consumed_mods: rune::Mods::default(),
    });
    // A window host also reports every change of the held modifiers (`App::on_modifiers`); a headless
    // runtime has no setter for that hook, so the release would go unheard.
    app.h.update(move |s, tx| aiden_desktop::on_modifiers(s, mods, tx));
    app.pump();
}
