//! rust-only (main v0.74 `linux-background-tray.test.ts` and the lifecycle around it in
//! `main/index.ts`): on Linux, closing Aiden's window while Aiden
//! Remote runs leaves a tray icon, and the window that comes back takes it away and closes again.
//! A recorder stands in for the desktop's tray; no icon is drawn.
//!
//! port-of: main/services/linux-background-tray.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_core::Platform;
use aiden_desktop::core::background_tray::BackgroundTray;
use aiden_e2e::{AppHarness, Options};
use aiden_shell_core::lifecycle::{CloseKind, CloseState};
use aiden_shell_core::linux_background_tray::{BackgroundTrayHandle, BackgroundTrayMenuItem};

/// What the desktop's tray showed, in order.
#[derive(Clone, Default)]
struct Shown(Rc<RefCell<Vec<String>>>);

struct FakeIcon(Shown, bool);

impl BackgroundTrayHandle for FakeIcon {
    fn set_tool_tip(&mut self, tool_tip: &str) -> Result<(), String> {
        self.0.0.borrow_mut().push(tool_tip.to_owned());
        Ok(())
    }
    fn set_context_menu(&mut self, items: &[BackgroundTrayMenuItem]) -> Result<(), String> {
        let labels: Vec<&str> = items
            .iter()
            .map(|item| match item {
                BackgroundTrayMenuItem::Action { label, .. } => label.as_str(),
                BackgroundTrayMenuItem::Separator => "-",
            })
            .collect();
        self.0.0.borrow_mut().push(labels.join(", "));
        Ok(())
    }
    fn is_destroyed(&self) -> bool {
        self.1
    }
    fn destroy(&mut self) -> Result<(), String> {
        self.1 = true;
        self.0.0.borrow_mut().push("gone".to_owned());
        Ok(())
    }
}

/// Aiden on `platform`, recording its tray, with Aiden Remote on or off.
fn launched(platform: Platform, remote: bool) -> (AppHarness, Shown) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(platform)
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    let shown = Shown::default();
    let icons = shown.clone();
    app.with_app(|s| {
        s.shell_cores.background_tray =
            BackgroundTray::with_factory(platform, move || Ok(Box::new(FakeIcon(icons.clone(), false)) as Box<_>));
        if remote {
            let runtime = s.services.background.as_ref().expect("background work");
            s.services.remote.set_enabled(&runtime.runtime, true).expect("Aiden Remote starts");
        }
    });
    (app, shown)
}

fn close(app: &mut AppHarness) -> rune::CloseResponse {
    let mut response = rune::CloseResponse::Defer;
    app.h.update(|s, tx| response = s.handle_close_request(tx));
    response
}

/// rust-only (a main v0.74 title): tray only shows on Linux when Remote keeps the app alive with no non-auxiliary windows
#[test]
fn closing_the_window_on_linux_with_remote_on_leaves_a_tray_icon_until_it_is_back() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, shown) = launched(Platform::Linux, true);
    assert!(app.state().keeps_running_on_close());
    let first_document = app.state().shell_cores.document_id.clone();

    assert_eq!(close(&mut app), rune::CloseResponse::Close);
    assert_eq!(app.state().shell_cores.close_flow.state(), &CloseState::Finished(CloseKind::Window));
    let icon = ["Aiden Agent — Remote Access running", "Open Aiden, -, Quit Aiden"];
    assert_eq!(*shown.0.borrow(), icon);
    assert!(app.state().shell_cores.background_tray.active());

    // The icon opens the window: it is a new document, and it closes like the first one did.
    app.with_app(aiden_desktop::App::show_main_window);
    assert_eq!(shown.0.borrow().last().map(String::as_str), Some("gone"));
    let second_document = app.state().shell_cores.document_id.clone();
    assert_ne!(second_document, first_document);
    assert!(!app.state().navigation_owner().destroyed);

    assert_eq!(close(&mut app), rune::CloseResponse::Close);
    assert_eq!(shown.0.borrow().len(), 5, "the icon is back: {:?}", shown.0.borrow());
}

/// ts: non-Linux platforms never create a background keep-alive tray
/// rust-only: a second close of a window reopened from the Dock was refused forever.
#[test]
fn a_reopened_window_on_a_mac_closes_again_and_never_shows_a_tray_icon() {
    let (mut app, shown) = launched(Platform::MacOs, false);
    for _ in 0..3 {
        assert_eq!(close(&mut app), rune::CloseResponse::Close);
        app.with_app(aiden_desktop::App::window_reopened);
    }
    assert!(shown.0.borrow().is_empty());
}

/// rust-only (a main v0.74 title): tray only shows on Linux when Remote keeps the app alive with no non-auxiliary windows
/// (without Aiden Remote, the last window's close quits)
#[test]
fn closing_the_window_on_linux_without_remote_quits_and_shows_no_tray_icon() {
    let (mut app, shown) = launched(Platform::Linux, false);
    assert_eq!(close(&mut app), rune::CloseResponse::Close);
    assert_eq!(app.state().shell_cores.close_flow.state(), &CloseState::Finished(CloseKind::Quit));
    assert!(shown.0.borrow().is_empty());
}
