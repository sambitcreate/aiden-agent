//! The Aiden desktop app on Rune: `App::new(paths, env)` and `view`, kernel wiring, host implementations and the tokio bridge. The binary renders offscreen with `--snap`, `--tree`, `--scene`, `--script` and `--settle`.
//!
//! Tier 4 app (docs/plans/rust-rune-port-plan.md, section 2.2; shell.md section 5). The library
//! holds everything; `main.rs` only parses the desktop's own flags and runs [`rune_app`].

pub mod app;
pub mod commands;
pub mod core;
pub mod generation;
pub mod hosts;
pub mod launch;
pub mod limits;
pub mod links;
pub mod onboarding;
pub mod providers;
pub mod scenes;
pub mod ui_state;
pub mod view;
pub mod workspaces;
pub mod write_guard;

pub use app::{App, AppPaths, LaunchEnv, poll};

use aiden_shell_core::window_state::{DEFAULT_MAIN_WINDOW_SIZE, MIN_MAIN_WINDOW_SIZE, MainWindowState};

/// The window title.
pub const TITLE: &str = "Aiden";

fn setup(s: &mut App, waker: rune::Waker) {
    s.start(waker);
}

/// `AppSpec::on_key`: the keymap.
pub fn on_key(s: &mut App, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    commands::dispatch_key(s, ev, tx)
}

fn placeholder_init() -> App {
    unreachable!("the app is always built with `App::init`")
}

/// The Rune spec: first launch 1280×800, minimum 390×456 (shell.md 5).
pub fn spec() -> rune::AppSpec<App> {
    spec_sized((DEFAULT_MAIN_WINDOW_SIZE.0 as f32, DEFAULT_MAIN_WINDOW_SIZE.1 as f32))
}

/// [`spec`] opening at `size` (the restored window size).
pub fn spec_sized(size: (f32, f32)) -> rune::AppSpec<App> {
    rune::AppSpec {
        min_size: Some((MIN_MAIN_WINDOW_SIZE.0 as f32, MIN_MAIN_WINDOW_SIZE.1 as f32)),
        scenes: scenes::SCENES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..rune::AppSpec::new(TITLE, size, placeholder_init, view::view)
    }
}

/// The size the window opens at: the saved `main-window-state.json` bounds, else 1280×800.
pub fn initial_window_size(state: &MainWindowState) -> (f32, f32) {
    state.bounds.as_ref().map_or((DEFAULT_MAIN_WINDOW_SIZE.0 as f32, DEFAULT_MAIN_WINDOW_SIZE.1 as f32), |b| {
        (b.width.max(MIN_MAIN_WINDOW_SIZE.0) as f32, b.height.max(MIN_MAIN_WINDOW_SIZE.1) as f32)
    })
}

/// The window frame `mainWindowOptions` asks for, mapped onto Rune: on macOS the content runs
/// under an inset, title-less bar with the traffic lights at (14, 20) and only the shell's
/// `.window_drag()` bands move the window; elsewhere the desktop's own frame stays (Electron's
/// default `titleBarStyle`).
pub fn window_chrome(options: &core::window_options::MainWindowOptions) -> Option<(rune::Titlebar, rune::Chrome)> {
    use core::window_options::TitleBarStyle;
    match options.title_bar_style {
        TitleBarStyle::HiddenInset => Some((
            rune::Titlebar::new(aiden_shell::look::HEADER_BAND),
            rune::Chrome {
                full_size_content: true,
                traffic_lights: options.traffic_light_position,
                drag_regions: true,
            },
        )),
        TitleBarStyle::Hidden | TitleBarStyle::Default => None,
    }
}

/// The Rune app over `init`, opening with the saved window `state`: macOS keeps running with
/// no window and reopens on the Dock icon. Tab visits every control, as Chromium does.
pub fn rune_app(init: impl FnOnce() -> App + 'static, state: &MainWindowState) -> rune::App<App> {
    let options = core::window_options::main_window_options(aiden_core::Platform::current(), false, None, false);
    let mut app = rune::App::new(spec_sized(initial_window_size(state)))
        .init(init)
        .tab_visits_controls(true)
        .maximized(state.maximized);
    if let Some((titlebar, chrome)) = window_chrome(&options) {
        app = app.titlebar(titlebar).chrome(chrome);
    }
    let app = if cfg!(target_os = "macos") { app.keep_running().on_reopen(|_, _, _| true) } else { app };
    app.on_close_request(|_, _| rune::CloseResponse::Close)
}
