//! port-of: main/services/dock-icon.test.ts

use aiden_shell_core::dock_icon::{DockIconSurface, apply_dock_icon};

struct FakeDock {
    events: Vec<String>,
    shown: bool,
}

impl FakeDock {
    fn new(visible: bool) -> Self {
        Self { events: Vec::new(), shown: visible }
    }
}

impl DockIconSurface for FakeDock {
    fn set_icon(&mut self, icon: &str) {
        self.events.push(format!("icon:{icon}"));
    }

    fn is_visible(&self) -> bool {
        self.shown
    }

    fn show(&mut self) {
        self.events.push("show".to_owned());
        self.shown = true;
    }
}

/// ts: changing the icon of a visible Dock tile never re-shows it, so Aiden keeps focus
#[test]
fn changing_the_icon_of_a_visible_dock_tile_never_re_shows_it() {
    let mut dock = FakeDock::new(true);
    apply_dock_icon(&mut dock, "monochrome");
    apply_dock_icon(&mut dock, "aiden");
    assert_eq!(dock.events, vec!["icon:monochrome", "icon:aiden"]);
}

/// ts: a hidden Dock tile gets the icon and is shown once
#[test]
fn a_hidden_dock_tile_gets_the_icon_and_is_shown_once() {
    let mut dock = FakeDock::new(false);
    apply_dock_icon(&mut dock, "aiden");
    apply_dock_icon(&mut dock, "monochrome");
    assert_eq!(dock.events, vec!["icon:aiden", "show", "icon:monochrome"]);
}
