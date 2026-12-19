//! port-of: renderer/components/settings/sidebar-view-picker.test.tsx
//!
//! What the view and the switch send to the app icon, over the real Inbox and its badge driver.

use std::cell::RefCell;
use std::rc::Rc;

use aiden_desktop::dock_badge::{BadgeSurface, DOCK_BADGE_UI_STATE_KEY, set_dock_badge_preference};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::host::{SettingsHost as _, SidebarView};

/// Stands in for the Dock tile.
struct Tile(Rc<RefCell<Vec<usize>>>);

impl BadgeSurface for Tile {
    fn show(&mut self, count: usize) {
        self.0.borrow_mut().push(count);
    }
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Alpha"));
    app.finish_lm_studio_onboarding();
    app
}

fn view(app: &mut AppHarness, view: SidebarView) {
    app.with_app(|s| s.set_sidebar_view(view));
    app.pump();
}

/// Whether the badge is on: whether main would count what needs the person.
fn reported(app: &AppHarness) -> bool {
    app.state().inbox.badge_driver.enabled()
}

/// ts: the Dock badge switch shows only while Inbox is the view, on by default, and its choice is stored
#[test]
fn the_dock_badge_switch_shows_only_while_inbox_is_the_view_on_by_default_and_its_choice_is_stored() {
    let mut app = launched();
    let shown = Rc::new(RefCell::new(Vec::new()));
    let tile = Tile(Rc::clone(&shown));
    app.with_app(|s| s.inbox.badge_surface = Some(Box::new(tile)));
    view(&mut app, SidebarView::Projects);
    assert!(!reported(&app), "no badge outside the Inbox");
    view(&mut app, SidebarView::Inbox);
    assert!(reported(&app), "on by default");

    app.with_app(|s| set_dock_badge_preference(s, false));
    app.pump();
    assert!(!reported(&app));
    assert_eq!(app.state().inbox.badge_count, 0, "switching it off clears the badge");
    assert_eq!(shown.borrow().last().copied().unwrap_or_default(), 0);

    view(&mut app, SidebarView::Recent);
    view(&mut app, SidebarView::Inbox);
    assert!(!reported(&app), "the choice is kept for coming back");

    // The choice is stored: the next launch reads it.
    let saved = aiden_desktop::ui_state::load_from(&app.paths().user_data);
    assert_eq!(saved.get(DOCK_BADGE_UI_STATE_KEY).and_then(|value| value.as_str()), Some("false"));
    let app = app.relaunch();
    assert!(!app.state().inbox.dock_badge);
}

/// ts: a host with no badge sends main no reports, whatever the view and switch
#[test]
fn a_host_with_no_badge_sends_main_no_reports_whatever_the_view_and_switch() {
    let mut app = launched();
    app.with_app(|s| {
        s.inbox.badge_surface = None;
        s.inbox.badge_writes.clear();
        s.inbox.dock_badge = true;
    });
    for next in [SidebarView::Inbox, SidebarView::Recent, SidebarView::Inbox] {
        view(&mut app, next);
        assert!(!reported(&app), "{next:?}");
    }
    assert!(app.state().inbox.badge_writes.is_empty());
}
