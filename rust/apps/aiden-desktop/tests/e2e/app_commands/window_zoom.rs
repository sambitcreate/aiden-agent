//! Actual Size, Zoom In and Zoom Out (the `resetZoom`, `zoomIn` and `zoomOut` roles of
//! `application-menu-core.ts:156-158`): the window's contents grow, the window does not.

use std::sync::{Arc, Mutex};

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserAppearance, BrowserSnapshot, BrowserTab, BrowserViewport};
use aiden_desktop::browser_grab::{MOD_CMD, MOD_CTRL};
use aiden_desktop::window_state;
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand};

use super::*;

const SIDEBAR: &str = aiden_shell::sidebar::SIDEBAR_KEY;

/// How wide `key` is on the screen, in window points.
fn width_on_screen(app: &AppHarness, key: &str) -> f32 {
    app.h.by_key(key).unwrap_or_else(|| panic!("no {key}")).info.rect[2] * app.state().zoom_factor()
}

/// The window in the points it is laid out in.
fn room(app: &AppHarness) -> (f32, f32) {
    let (width, height) = app.state().viewport();
    (width.round(), height.round())
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.5
}

#[test]
fn the_three_keys_zoom_the_contents_and_the_window_keeps_its_size() {
    let mut app = started();
    app.resize((1_200.0, 800.0));
    let sidebar = width_on_screen(&app, SIDEBAR);
    app.h.focus(COMPOSER_INPUT_KEY);
    // Two steps are one level: 1.2 times as large.
    app.press("mod+=");
    app.press("mod+=");
    app.pump();
    assert_eq!(room(&app), (1_000.0, 667.0));
    assert!(near(width_on_screen(&app, SIDEBAR), sidebar * 1.2), "the sidebar grows with the rest");
    assert_eq!(app.state().composer.edit.text, "", "the keys type nothing");

    // The saved window is as large as it was, and the next launch is as zoomed.
    app.h.update(window_state::close);
    let path = app.paths().user_data.join("main-window-state.json");
    let saved = aiden_e2e::read_json(&path);
    let side = |name: &str| saved.get("bounds")?.get(name)?.as_f64();
    assert_eq!((side("width"), side("height")), (Some(1_200.0), Some(800.0)));
    let mut app = app.relaunch();
    app.resize((1_200.0, 800.0));
    assert_eq!(room(&app), (1_000.0, 667.0));

    app.press("mod+-");
    app.press("mod+-");
    app.press("mod+-");
    app.pump();
    assert!(near(app.state().viewport().0, 1_200.0 * 1.2_f32.sqrt()), "{:?}", app.state().viewport());
    app.press("mod+0");
    app.pump();
    assert_eq!(room(&app), (1_200.0, 800.0));
}

#[test]
fn a_window_too_narrow_for_the_sidebar_when_zoomed_folds_it() {
    let mut app = started();
    app.resize((1_000.0, 700.0));
    let wide = app.state().environment_container_width();
    for _ in 0..6 {
        app.press("mod+=");
    }
    app.pump();
    // 1.2^3: the layout has 579 of its points where it had 1000.
    assert!(near(app.state().viewport().0, 1_000.0 / 1.728));
    assert!(app.state().environment_container_width() < wide);
    // The width limits count the points of the layout, as media queries do.
    let content = app.h.by_key("conversation").expect("the chat").info.rect;
    assert!(content[0] + content[2] <= app.state().viewport().0 + 1.0, "{content:?}");
}

/// rust-only: one step used to be undone for a frame, and the size of that frame was saved.
#[test]
fn a_zoom_step_leaves_the_saved_window_alone() {
    let mut app = started();
    app.resize((1_200.0, 800.0));
    app.advance_clock(1_000);
    let path = app.paths().user_data.join("main-window-state.json");
    let width = || aiden_e2e::read_json(&path).get("bounds").and_then(|b| b.get("width")?.as_f64());
    assert_eq!(width(), Some(1_200.0), "the new size was saved");
    let writes = app.state().window_state.writes();
    app.press("mod+=");
    app.advance_clock(1_000);
    assert_eq!(app.state().window_state.writes(), writes);
    assert_eq!(width(), Some(1_200.0));
}

/// rust-only: the frame before the step has the width that folds the sidebar away again.
#[test]
fn the_sidebar_stays_open_when_zooming_out_makes_room_for_it() {
    let mut app = started();
    app.resize((680.0, 700.0));
    app.advance_clock(1_000);
    assert!(app.state().shell.split.state().compact());
    if app.state().shell.split.state().collapsed {
        run(&mut app, CommandId::SidebarToggle);
        app.advance_clock(1_000);
    }
    assert!(!app.state().shell.split.state().collapsed, "the sidebar is a sheet over the chat");
    app.press("mod+-");
    app.advance_clock(1_000);
    let split = app.state().shell.split.state();
    assert!(!split.compact(), "{:?}", app.state().viewport());
    assert!(!split.collapsed);
}

/// A page that keeps what it is sent.
#[derive(Default)]
struct InputEngine {
    input: Mutex<Vec<Input>>,
}

#[derive(Clone, Debug, PartialEq)]
enum Input {
    Mouse { kind: String, at: (f32, f32) },
    Wheel { at: (f32, f32), by: (i32, i32) },
    Key(String),
    Zoom(f64),
}

impl InputEngine {
    fn heard(&self, input: Input) -> Result<(), BrowserEngineError> {
        self.input.lock().unwrap().push(input);
        Ok(())
    }

    fn take(&self) -> Vec<Input> {
        std::mem::take(&mut self.input.lock().unwrap())
    }
}

fn blank(url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
    Ok(EnginePageInfo { url: url.to_owned(), title: "Page".to_owned(), can_go_back: false, can_go_forward: false })
}

impl BrowserEngine for InputEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        blank(url.unwrap_or("about:blank"))
    }
    fn navigate(&self, _tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        blank(url)
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        blank("about:blank")
    }
    fn go_back(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        blank("about:blank")
    }
    fn go_forward(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        blank("about:blank")
    }
    fn close_page(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }
    fn set_page_state(
        &self,
        _tab_id: &str,
        _viewport: Option<&BrowserViewport>,
        zoom: Option<f64>,
        _appearance: Option<BrowserAppearance>,
        _muted: Option<bool>,
    ) -> Result<(), BrowserEngineError> {
        zoom.map_or(Ok(()), |zoom| self.heard(Input::Zoom(zoom)))
    }
    fn snapshot(
        &self,
        _tab_id: &str,
        _tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed("no snapshot".to_owned()))
    }
    fn interact(
        &self,
        _tab_id: &str,
        _action: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        Ok(serde_json::json!({}))
    }
    fn send_mouse(
        &self,
        _tab_id: &str,
        kind: &str,
        x: f32,
        y: f32,
        _button: &str,
        _modifiers: u32,
        _click_count: i32,
    ) -> Result<(), BrowserEngineError> {
        self.heard(Input::Mouse { kind: kind.to_owned(), at: (x.round(), y.round()) })
    }
    fn send_wheel(
        &self,
        _tab_id: &str,
        x: f32,
        y: f32,
        delta_x: i32,
        delta_y: i32,
        _modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        self.heard(Input::Wheel { at: (x.round(), y.round()), by: (delta_x, delta_y) })
    }
    fn send_key(
        &self,
        _tab_id: &str,
        _kind: &str,
        key: &str,
        _text: Option<&str>,
        _modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        self.heard(Input::Key(key.to_owned()))
    }
}

/// A page in a zoomed window is pressed and scrolled where the pointer is on the screen, and
/// the keys pressed inside it zoom the page, not the window (`service.ts:1697`).
#[test]
fn input_in_a_page_lands_under_the_pointer_and_its_keys_zoom_the_page() {
    let mut app = started();
    let engine = Arc::new(InputEngine::default());
    let installed = engine.clone();
    app.h.update(move |s, tx| {
        s.services.browser.set_engine_for_tests(installed);
        s.on_browser_command(
            BrowserPanelCommand::Create { url: Some("https://page.invalid/".to_owned()), profile_id: None },
            tx,
        );
    });
    app.wait_until("the page", |a| a.role("button", "Browser menu").is_some());
    app.press("mod+=");
    app.press("mod+=");
    app.pump();
    let window = app.state().zoom_factor();
    assert!((window - 1.2).abs() < 1e-3, "{window}");
    let workspace = app.state().active_browser_workspace_id();
    let page = |app: &AppHarness| {
        let state = app.state().services.browser.get_state(&workspace);
        state.tabs.into_iter().next().expect("the open tab")
    };
    let tab_id = page(&app).id;
    engine.take();

    let command = if cfg!(target_os = "macos") { MOD_CMD } else { MOD_CTRL };
    let key = |key: &str, mods: u32| BrowserPanelCommand::Key {
        tab_id: tab_id.clone(),
        kind: "down".to_owned(),
        key: key.to_owned(),
        text: String::new(),
        mods,
        repeat: false,
    };
    for sent in [
        BrowserPanelCommand::Mouse {
            tab_id: tab_id.clone(),
            kind: "down".to_owned(),
            x: 100.0,
            y: 50.0,
            button: 0,
            clicks: 1,
            mods: 0,
        },
        BrowserPanelCommand::Wheel { tab_id: tab_id.clone(), x: 100.0, y: 50.0, dx: 0.0, dy: 30.0, mods: 0 },
        key("a", 0),
        key("=", command),
    ] {
        app.h.update(move |s, tx| s.on_browser_command(sent, tx));
    }
    let zoom = page(&app).zoom;
    assert!(zoom > 1.05, "the page grew: {zoom}");
    assert_eq!(
        engine.take(),
        [
            Input::Mouse { kind: "down".to_owned(), at: (120.0, 60.0) },
            Input::Wheel { at: (120.0, 60.0), by: (0, 36) },
            Input::Key("a".to_owned()),
            Input::Zoom(zoom),
        ]
    );
    assert_eq!(app.state().zoom_factor(), window, "the window did not");
}

#[test]
fn a_page_in_the_window_keeps_its_own_size() {
    let mut app = started();
    app.press("mod+=");
    app.press("mod+=");
    app.pump();
    app.h.update(|s, tx| {
        let resize = BrowserPanelCommand::Resize { tab_id: "page".to_owned(), width: 500.0, height: 400.0, scale: 2.0 };
        s.on_browser_command(resize, tx);
    });
    // 500 points of the layout are 600 on the screen, which the page gets as its own.
    assert_eq!(app.state().browser.last_sizes.get("page"), Some(&(600.0, 480.0, 2.0)));
}

#[test]
fn an_open_diagram_takes_the_keys_for_itself() {
    let mut app = started();
    let reply = app.provider.enqueue_streamed_reply("Draw it").expect("queue the diagram");
    app.send("Draw it");
    reply.push("```mermaid\nflowchart LR\n  A[Client] --> B[Server]\n```");
    reply.finish(false);
    app.wait_until("the diagram", |a| a.role("button", "Expand diagram").is_some());
    app.click_role("button", "Expand diagram");
    app.wait_until("its preview", |a| a.role("dialog", "Flowchart preview").is_some());
    app.press("mod+=");
    assert!(app.state().transcript_ui.mermaid_zoom.0.owns_escape(), "the diagram grew");
    assert!(near(app.state().zoom_factor(), 1.0), "the window did not");
    app.press("Escape");
    app.press("Escape");
    app.wait_until("the preview closes", |a| a.role("dialog", "Flowchart preview").is_none());
    app.press("mod+=");
    assert!(app.state().zoom_factor() > 1.05, "the window takes them again");
}
