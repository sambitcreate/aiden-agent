//! The Aiden desktop app on Rune: `App::new(paths, env)` and `view`, kernel wiring, host implementations and the tokio bridge. The binary renders offscreen with `--snap`, `--tree`, `--scene`, `--script` and `--settle`.
//!
//! Tier 4 app (docs/plans/rust-rune-port-plan.md, section 2.2; shell.md section 5). The library
//! holds everything; `main.rs` only parses the desktop's own flags and runs [`rune_app`].

pub mod analytics_wiring;
pub mod app;
pub mod app_controls;
pub mod app_proposals;
pub mod approval_keys;
pub mod attach_workspace;
mod attachment_intake;
pub mod mention_index;
// NOTE G-agent: workspace artifacts store/runner/handlers/tool and Environment panel Artifacts tab.
pub mod artifacts_ui;
// NOTE H1-bot-computers: desktop Bot computers host/control/sessions/viewer wiring (Plan §10).
pub mod bot_computers;
// NOTE H2H-desktop-bots-mount: desktop Bots runtime, handlers, bubbles, UI & remote mount.
pub mod bots;
pub mod browser;
pub mod browser_annotate;
pub mod browser_favicons;
pub mod browser_floating;
pub mod browser_grab;
pub mod browser_import;
pub mod browser_pip;
pub mod browser_recording_ui;
pub mod browser_screenshot;
pub mod browser_servers;
pub mod browser_tool_port;
pub mod chat_application;
pub mod chat_copy_export;
pub mod chat_hooks;
pub mod chat_lead;
pub mod child_chats;
pub mod command_palette;
pub mod commands;
pub mod composer;
pub mod computer_use;
pub mod core;
pub mod create_images;
pub mod credential_snapshot;
pub mod design;
pub mod devices;
pub mod diagnostics;
pub mod dictation;
// NOTE R-voice2: Linux dictation paste's OS boundary (`dictation-paste-linux.ts`).
pub mod dictation_linux;
// NOTE R-voice2: dictation cues (`renderer/lib/dictation-sounds.ts`).
pub mod dictation_sounds;
pub mod dock_badge;
pub mod environment_ui;
pub mod follow_through;
pub mod follow_through_chips;
pub mod foundation_models;
pub mod git_queries;
pub mod git_review_ui;
pub mod github_pr;
pub mod goal_turn_hooks;
pub mod hosts;
pub mod html_guests;
pub mod image_actions;
pub mod image_generation;
pub mod keep_awake;
pub mod kernel_features;
pub mod launch;
pub mod limits_settings;
pub mod links;
// NOTE H1-live: Live voice desktop wiring (plan §10 v0.5).
pub mod live;
pub mod mcp_apps;
pub mod memory_reclaim;
pub mod menu;
pub mod navigation_queue;
pub mod notice_delivery;
pub mod notifications;
pub mod onboarding_reset;
pub mod online_signal;
pub mod periodic_wake;
// NOTE G-peers: paired computers registry, manager, discovery, sidebar/host routes & project clone.
pub mod peer_sidebar;
pub mod peer_storage;
pub mod peers;
pub mod profile_page;
pub mod prompt_cache;
pub mod providers;
pub mod remote_chat;
pub use providers::onboarding;
pub mod quick_chat;
pub mod quick_view;
pub mod quit;
pub mod read_marks;
pub mod remote_access;
pub mod remote_api;
pub mod remote_providers;
pub mod remote_schedules;
pub mod remote_workspaces;
pub mod scenes;
pub mod schedule_runtime;
pub mod scheduled;
pub mod scheduled_ext;
pub mod scheduled_handlers;
pub mod shell_wiring;
pub mod singleton;
pub mod startup_artifacts;
// NOTE G-subcore: durable subagent run store, transcript store, runtime diagnostics, and chat-deletion journal.
pub mod subagents_core;
// NOTE G-subtools: subagent file-mutation/workspace-write, MCP, shell, web-proxy, watchdog+LSP, and workflows.
pub mod step_recaps;
pub mod subagent_detail_reads;
pub mod subagent_health_metrics;
pub mod subagent_inference;
pub mod subagent_mcp_boundary;
pub mod subagent_model_policy;
pub mod subagent_notifications;
pub mod subagent_panel_resume;
pub mod subagent_refinements;
pub mod subagent_tools;
pub mod subagent_transcript_reads;
pub mod subagents_ui;
pub mod terminal;
pub mod tts;
pub mod turn_audience;
pub mod turns;
pub use turns::generation;
pub use turns::limits;
pub mod type_to_compose;
pub mod ui_state;
pub mod updates_ui;
pub mod view;
pub mod voice_usage;
pub mod window_state;
pub mod workspace_folder;
pub mod workspace_host;
pub mod workspace_intake;
pub mod workspace_remove;
pub mod workspaces;
pub mod worktree_send;
// NOTE R-git-wt: managed worktree Delete / Restore and launch deletion reconciliation.
pub mod worktree_delete;
pub mod write_guard;

pub use app::{App, AppPaths, LaunchEnv, UiEvent, poll};
pub use hosts::settings::desktop_updater::PostExitUpdateSlot;

use aiden_shell_core::window_state::{DEFAULT_MAIN_WINDOW_SIZE, MIN_MAIN_WINDOW_SIZE, MainWindowState};

/// The window title.
pub const TITLE: &str = "Aiden";

fn setup(s: &mut App, waker: rune::Waker) {
    s.start(waker);
}

/// `AppSpec::on_key`: modifier holds reveal chat shortcuts, then keymap, type-to-focus
/// and the window's zoom.
pub fn on_key(s: &mut App, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if tx.focused().is_none() {
        crate::live::user_input::user_key(s, ev, false);
    }
    html_guests::note_keydown(s, &ev.key);
    if aiden_feature_transcript::selection_quote::handle_key(s, ev, tx) {
        return true;
    }
    if matches!(ev.key, rune::Key::Modifier { .. }) {
        aiden_shell::sidebar::modifiers_changed(s, ev.mods, tx);
        return false;
    }
    if command_palette::handle_key(s, ev, tx) {
        return true;
    }
    if ev.key == rune::Key::Escape
        && (environment_ui::handle_escape(s, tx)
            || workspace_folder::handle_escape(s, tx)
            || bots::side_panel::handle_escape(s, tx))
    {
        return true;
    }
    bots::approval_keys::handle_key(s, ev, tx)
        || approval_keys::handle_key(s, ev, tx)
        || menu::on_key(s, ev, tx)
        || commands::dispatch_key(s, ev, tx)
        || type_to_compose::handle_key(s, ev, tx)
        || window_state::zoom::on_key(s, ev, tx)
}

/// `AppSpec::on_modifiers`: arm or cancel the held-modifier shortcut reveal (`⌘1–9`).
pub fn on_modifiers(s: &mut App, mods: rune::Mods, tx: &mut rune::Tx) {
    aiden_shell::sidebar::modifiers_changed(s, mods, tx);
    if s.is_open_chat_design_mode_on() {
        let typing = commands::is_typing(s, tx);
        s.design_pane.shell.on_modifiers(mods, typing);
    }
}

/// `AppSpec::on_focus`: cancel any pending or visible shortcut hints on blur; a window back in front
/// looks again at what may have moved meanwhile, like a wake-up ([`online_signal::apply_peer_wake`]).
pub fn on_focus(s: &mut App, focused: bool, _tx: &mut rune::Tx) {
    if !focused {
        aiden_shell::sidebar::cancel_shortcut_reveal(s);
        aiden_shell::hover_preview::cancel(s);
        s.devices.cancel_3d_input();
    } else {
        crate::online_signal::apply_peer_wake(s);
    }
}

/// `App::on_popup_menu`: stores the fallback popup menu request for Linux/in-window rendering.
pub fn on_popup_menu(s: &mut App, req: rune::PopupMenuRequest, _tx: &mut rune::Tx) {
    kernel_features::open(s, kernel_features::POPUP_MENU_OVERLAY, &kernel_features::POPUP_MENU, req);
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
        families: aiden_ui::typo::FONT_SLOTS,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..rune::AppSpec::new(TITLE, size, placeholder_init, diagnostics::guarded_view)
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

/// How long the window stays minimized before its GPU memory is freed.
const GPU_RELEASE_WHEN_MINIMIZED: std::time::Duration = std::time::Duration::from_secs(30);
/// The bytes and count of rows scrolled out of a long list that Rune keeps built, so scrolling
/// back through a chat reuses them (Rune's default: 512 KiB, 256 rows). They drain when idle.
const COLD_ROW_BYTES: u64 = 4 << 20;
const COLD_ROWS: usize = 2_048;

/// The Rune app over `init`, opening with the saved window `state`: macOS keeps running with
/// no window and reopens on the Dock icon. Tab visits every control, as Chromium does.
/// Registers Quick Chat as its own secondary `WindowOptions::launcher_panel()` Rune window
/// (`shell.md` §1.3 & §1.1: auxiliary window, never keeps the app alive, never becomes the app window).
pub fn rune_app(init: impl FnOnce() -> App + 'static, state: &MainWindowState) -> rune::App<App> {
    let options = core::window_options::main_window_options(aiden_core::Platform::current(), false, None, false);
    let quick_chat_bridge = std::sync::Arc::new(quick_chat::QuickChatBridge::new());
    let bridge_for_init = std::sync::Arc::clone(&quick_chat_bridge);
    // NOTE R-voice: the dictation pill's secondary window shares this bridge with the app.
    let pill_bridge = std::sync::Arc::new(dictation::PillBridge::default());
    let pill_for_init = std::sync::Arc::clone(&pill_bridge);
    // The Bot heads' overlays open from the running app.
    let overlay_host = std::sync::Arc::new(std::sync::OnceLock::<rune::AppHandle<App>>::new());
    let overlay_host_for_init = std::sync::Arc::clone(&overlay_host);
    let mut app = rune::App::new(spec_sized(initial_window_size(state)))
        .font_smoothing(aiden_ui::platform::launch_font_smoothing())
        .init(move || {
            let mut app = init();
            app.attach_quick_chat_bridge(bridge_for_init);
            app.dictation.pill = pill_for_init;
            if let Some(handle) = overlay_host_for_init.get() {
                app.services.bots.bubbles.attach_app(handle.clone());
                app.navigation.main_window.set(handle.clone());
                app.shell_cores.background_tray.attach(handle.clone());
            }
            app
        })
        .tab_visits_controls(true)
        .maximized(state.maximized)
        .prewarm_effects(rune::PrewarmEffects::NONE)
        .release_gpu_when_closed()
        .release_gpu_when_minimized(GPU_RELEASE_WHEN_MINIMIZED)
        .virtual_row_cold_budget(COLD_ROW_BYTES, COLD_ROWS)
        .trim_c_heap_at_rest(true);
    if let Some((titlebar, chrome)) = window_chrome(&options) {
        app = app.titlebar(titlebar).chrome(chrome);
    }
    // Closing the last window quits only when `App::finish_close_request` says so (Linux without
    // Aiden Remote): Rune itself keeps going, for the Dock, Remote and the tray icon.
    let app = app.keep_running().on_reopen(|s, _, _| {
        s.window_reopened();
        true
    });
    let app = menu::install(app);
    let app = window_state::install(app);
    let mut app = app
        .on_close_request(|s, tx| s.handle_close_request(tx))
        // The Dock's Quit, logout and shutdown ask what the menu's Quit asks (`before-quit`).
        .on_quit_request(|s, tx| {
            if (s.services.quit.is_committed() || create_images::may_close(s, create_images::CloseRequest::Quit, tx))
                && kernel_features::teardown::commit_quit(s)
            {
                s.shell_cores.background_tray.hide();
                rune::QuitResponse::Quit
            } else {
                // The question needs a window to be answered in.
                s.show_closed_main_window();
                rune::QuitResponse::Defer
            }
        })
        .on_popup_menu(on_popup_menu)
        .on_open_url(singleton::deep_link::on_open_url)
        .modifier_keys()
        .on_modifiers(on_modifiers)
        .on_focus(on_focus)
        .on_ime(terminal::on_ime)
        .on_visibility(|s, visible, _| {
            if visible {
                s.window_reopened();
            }
            s.devices.set_document_visible(visible);
            bots::computer_screen::on_visibility(s, visible);
            memory_reclaim::on_visibility(s, visible);
        })
        .on_window(dock_badge::bind_main_window)
        // NOTE Review-H2B: Live reads Aiden's window from the frame just drawn.
        .on_frame_drawn(|rt| {
            live::app_control::observe(rt);
            memory_reclaim::on_frame_drawn(rt);
        });
    let main_handle = app.handle();
    drop(overlay_host.set(main_handle.clone()));
    let (qc_app_handle, qc_window_handle) =
        app.window(quick_chat::window::window_spec(std::sync::Arc::clone(&quick_chat_bridge)));
    quick_chat_bridge.attach_handles(main_handle.clone(), qc_app_handle, qc_window_handle);
    let (pill_app_handle, pill_window_handle) =
        app.window(dictation::pill_window_spec(std::sync::Arc::clone(&pill_bridge)));
    pill_bridge.attach(main_handle, pill_app_handle, pill_window_handle);
    app
}
