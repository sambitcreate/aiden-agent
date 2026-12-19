//! Minimize, maximize/restore and close (TS `window-controls.tsx`), drawn by Aiden at the right
//! end of the 52 pt top bar when a Linux window has no desktop title bar. Hidden in full screen.
//!
//! v0.1 never shows it (D23: the Linux window keeps its system decorations), so the shell never
//! mounts it; it is ported and tested for the milestone that turns Aiden's own frame on.

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::OverDialogs;
use rune::{El, Icon, Tx, el, row};

use crate::look::{HEADER_BAND, Look};

/// The controls' glyphs: 24 pt grid, 2 pt rounded strokes (Lucide has no restore glyph).
pub static MINIMIZE_GLYPH: Icon = Icon {
    name: "aiden-window-minimize",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 12h12"/></g>"#,
};
pub static MAXIMIZE_GLYPH: Icon = Icon {
    name: "aiden-window-maximize",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/></g>"#,
};
pub static RESTORE_GLYPH: Icon = Icon {
    name: "aiden-window-restore",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="9" width="10" height="10" rx="2"/><path d="M9 9V7a2 2 0 0 1 2-2h6a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2h-2"/></g>"#,
};
pub static CLOSE_GLYPH: Icon = Icon {
    name: "aiden-window-close",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 7l10 10M17 7 7 17"/></g>"#,
};

/// The cluster's key.
pub const WINDOW_CONTROLS_KEY: &str = "window-controls";

/// A window action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Minimize,
    ToggleMaximize,
    Close,
}

/// Runs a window action on the window that owns `tx`.
pub fn run_window_action(action: WindowAction, tx: &mut Tx) {
    match action {
        WindowAction::Minimize => tx.minimize(),
        WindowAction::ToggleMaximize => tx.toggle_maximized(),
        WindowAction::Close => tx.close_window(),
    }
}

/// The controls, or nothing in full screen. `on_action` runs each press (the app's guarded close
/// path, or [`run_window_action`]).
pub fn window_controls<S: 'static>(
    maximized: bool,
    full_screen: bool,
    on_action: impl Fn(&mut S, WindowAction, &mut Tx) + Clone + 'static,
    look: &Look,
) -> Option<El> {
    if full_screen {
        return None;
    }
    let button = |key: &str, label: &str, tip: &str, glyph: &'static Icon, action: WindowAction| {
        let run = on_action.clone();
        // The controls act on the window, not the page: an open dialog stays as it is.
        let control = OverDialogs::new(key, move |s: &mut S, tx: &mut Tx| run(s, action, tx));
        let rect = control.rect().clone();
        Button::<S>::new(key.to_owned(), label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .on_press(move |s: &mut S, tx| control.run(s, tx))
            .build(&look.p, &look.t)
            .help(tip.to_owned())
            .drawn_rect_into(&rect)
    };
    let restore = if maximized { "Restore" } else { "Maximize" };
    Some(
        row()
            .key(WINDOW_CONTROLS_KEY)
            .role("group")
            .label("Window")
            .pin(None, Some(0.0), Some(0.0), None)
            .h(HEADER_BAND)
            .items_center()
            .gap(4.0)
            .pl(4.0)
            .pr(12.0)
            .paint_order(80)
            .child(el().a11y_hidden().mr(4.0).h(16.0).w(1.0).fill(look.p.separator))
            .child(button("window-minimize", "Minimize", "Minimize", &MINIMIZE_GLYPH, WindowAction::Minimize))
            .child(button(
                "window-maximize",
                restore,
                restore,
                if maximized { &RESTORE_GLYPH } else { &MAXIMIZE_GLYPH },
                WindowAction::ToggleMaximize,
            ))
            .child(button("window-close", "Close", "Close window", &CLOSE_GLYPH, WindowAction::Close)),
    )
}
