//! The person's own keys and presses in the window, told apart from the keys Aiden Live sends.

use aiden_live::live_app_control::LiveAppControlInputEvent;
use rune::{El, el};

use super::live_runtime;
use crate::app::App;

/// Hears the user's own presses and keys in the window, so Live lets go the moment they act
/// (`LiveAppControlLayer`'s capture listeners). Live consumes nothing. The keys Live sends to the
/// control it is using are counted as they go out (`live_keys`), so they never read as the user.
pub fn hear_user_input(app: &App, root: El) -> El {
    let root = root
        .on_any_press(|app: &mut App, _button, _at, _tx| {
            let answers_confirmation = std::mem::take(&mut app.live.answering);
            app.composer.driven = false;
            user_input(app, "pointerdown", None, answers_confirmation);
        })
        .on_key_preview(|app: &mut App, key, tx| {
            // What this key does to a message box, or presses, is then Live's doing.
            app.composer.driven = app.live.live_keys > 0;
            if app.composer.driven {
                app.live.live_keys -= 1;
            } else {
                let answers_confirmation =
                    tx.focus_within("live-ribbon-confirm-yes") || tx.focus_within("live-ribbon-confirm-no");
                user_key(app, key, answers_confirmation);
            }
            // An element has one key preview, so the chat's approval keys and the window's area keys
            // (F6) are heard here too, before a focused control. (On the shell's root they would
            // replace its own keys.)
            crate::commands::approval_keys::heard_first(app, key, tx) || crate::commands::area_key(app, key, tx)
        });
    // Rune skips a frame that would look the same, and Live reads a frame as it is drawn. This one
    // point of near-clear paint changes with every look, so a still window draws for it.
    match app.live.app_control_bridge.frame() {
        0 => root,
        frame => {
            let alpha = if frame % 2 == 0 { 0.004 } else { 0.008 };
            root.child(
                el().key("live-look-frame")
                    .pin(Some(0.0), Some(0.0), None, None)
                    .size(1.0, 1.0)
                    .fill(rune::Color::WHITE.alpha(alpha))
                    .inert(),
            )
        }
    }
}

/// A key the window heard with nothing focused.
pub fn user_key(app: &mut App, key: &rune::KeyEvent, answers_confirmation: bool) {
    let name = match &key.key {
        rune::Key::Modifier { pressed: false, .. } => return,
        // Holding a modifier moves nothing by itself; the DOM names them, and one name is enough.
        rune::Key::Modifier { .. } => "Shift",
        rune::Key::Tab => "Tab",
        rune::Key::Escape => "Escape",
        _ => "",
    };
    user_input(app, "keydown", Some(name.to_owned()), answers_confirmation);
}

fn user_input(app: &mut App, event_type: &str, key: Option<String>, answers_confirmation: bool) {
    let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
    app.live.user_input(LiveAppControlInputEvent {
        event_type: event_type.to_owned(),
        is_trusted: true,
        key,
        answers_confirmation,
    });
}
