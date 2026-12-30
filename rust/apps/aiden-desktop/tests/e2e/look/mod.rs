//! rust-only e2e: a walk through the pages and dialogs that have no picture of React in a golden
//! test. Each stop checks that the page is there. With `AIDEN_SNAP_DIR` it also writes a picture,
//! to lay beside the one `rust/tools/reference-shots/tour.mjs` makes of the same page in Electron.

use aiden_e2e::{AppHarness, Options};
use aiden_settings_core::SettingsSection as S;

/// Every Settings tab.
const SETTINGS: [(S, &str); 31] = [
    (S::Providers, "providers"),
    (S::AgentSlider, "agentSlider"),
    (S::Limits, "limits"),
    (S::SubagentModels, "subagentModels"),
    (S::Subagents, "subagents"),
    (S::SubagentWatchdog, "subagentWatchdog"),
    (S::Memory, "memory"),
    (S::Skills, "skills"),
    (S::Mcp, "mcp"),
    (S::Hooks, "hooks"),
    (S::Websearch, "websearch"),
    (S::ImageGeneration, "imageGeneration"),
    (S::Voice, "voice"),
    (S::Tts, "tts"),
    (S::GeminiLive, "geminiLive"),
    (S::Approvals, "approvals"),
    (S::AppControls, "appControls"),
    (S::ScheduledTasks, "scheduledTasks"),
    (S::ComputerUse, "computerUse"),
    (S::Bots, "bots"),
    (S::BotComputers, "botComputers"),
    (S::Simulator, "simulator"),
    (S::RemoteAccess, "remoteAccess"),
    (S::PeerHosts, "peerHosts"),
    (S::OtherApps, "otherApps"),
    (S::Appearance, "appearance"),
    (S::Shortcut, "shortcut"),
    (S::Notifications, "notifications"),
    (S::Experiments, "experiments"),
    (S::Storage, "storage"),
    (S::About, "about"),
];

const LIGHT_AND_DARK: [(bool, &str); 2] = [(false, "light"), (true, "dark")];

/// Writes `<name>-<theme>.png` when `AIDEN_SNAP_DIR` is set.
fn snap(app: &mut AppHarness, name: &str, theme: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    drop(std::fs::create_dir_all(&dir));
    app.h.rt.pointer_move(1.0, 1.0);
    for _ in 0..60 {
        app.pump();
    }
    app.h.settle();
    drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}-{theme}.png"))));
}

fn launch(dark: bool, height: f32) -> AppHarness {
    let mut app =
        AppHarness::launch(Options { dark, viewport: (1280.0, height), ..Options::default().with_workspace("Aiden") });
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app
}

#[test]
fn every_settings_page_opens() {
    for (dark, theme) in LIGHT_AND_DARK {
        let mut app = launch(dark, 1700.0);
        for (section, name) in SETTINGS {
            crate::open_settings_section(&mut app, section);
            snap(&mut app, &format!("settings-{name}"), theme);
        }
        app.click_button("Back to app");
    }
}
