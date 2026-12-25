//! What the app hands to Bot computers: each Bot's own folder, usage counts and what this Mac can do.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aiden_bot_computers::host::HostSupport;
use aiden_bot_computers::shared::BotComputerUnsupportedReason;
use aiden_bot_computers::types::BotComputerStartReason;
use aiden_bot_computers::vm_names::bot_computer_vm_name;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::bot_computers::SET_UP_KEY;
use serde_json::json;

use super::fakes::{BUILD, Computers, World};
use super::{BOT_ID, create_planner, is_ready, mac_app, open_page, set_up};

/// main bot-computers-main.ts: a computer an older Aiden made for one Bot shares the Bot's own folder,
/// so what Electron put there is still in the computer.
#[test]
fn a_bots_older_computer_shares_the_bots_own_folder() {
    let mut app = mac_app();
    create_planner(&app);
    let name = bot_computer_vm_name(BOT_ID).unwrap();
    let computer = json!({ "id": name, "name": "Planner's computer", "kind": "dedicated", "vmName": name,
        "baseBuild": BUILD, "createdAt": 1000 });
    let saved = json!({
        "version": 1,
        "settings": { "maxRunning": 2, "idleStopMinutes": 10, "defaultComputerMode": "shared" },
        "setup": { "guestOs": "linux", "baseBuild": BUILD, "baseVersion": "13" },
        "vms": { &name: computer },
        "assignments": { BOT_ID: name },
    });
    let computers = Computers::install_over(&mut app, World::default(), Some(&saved));
    computers.have_vm(&name);
    let service = Arc::clone(&app.state().services.bot_computers);
    let host = service.host();
    let started = service
        .handle()
        .unwrap()
        .block_on(async move { host.ensure_running(BOT_ID, BotComputerStartReason::Tool, None).await.map(drop) });
    let home = app.state().services.bots.runtime.managed_workspace.resolve(BOT_ID).unwrap().home_path;
    let expected = std::path::Path::new(&home).join("Computer").to_string_lossy().into_owned();
    assert_eq!(computers.calls.shared_dir(&name), Some(expected), "{started:?}");
    service.shutdown();
}

fn set_up_events(app: &AppHarness) -> Vec<String> {
    let log = std::fs::read_to_string(app.paths().user_data.join("logs/aiden-dev.log")).unwrap_or_default();
    let counted = |line: &&str| line.contains("[analytics debug]") && line.contains("bot_computer_set_up");
    log.lines().filter(counted).map(str::to_owned).collect()
}

/// A finished Set up is counted once, with whether element control came with it, and nothing else is.
#[test]
fn a_finished_set_up_is_counted_once() {
    // The reporter is one per process; no other harness may launch (and replace it) meanwhile.
    let _seams = aiden_e2e::hold_process_seams();
    let options = Options::default()
        .with_platform(Platform::MacOs)
        .with_env("AIDEN_ANALYTICS_DEBUG", "1")
        .with_env("AIDEN_ANALYTICS", "1")
        .with_env("DO_NOT_TRACK", "0");
    let mut app = AppHarness::launch(options);
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let _computers = Computers::install(&mut app, World::default());
    set_up(&mut app);
    app.wait_until("the count", |a| !set_up_events(a).is_empty());
    let service = Arc::clone(&app.state().services.bot_computers);
    let host = service.host();
    service.handle().unwrap().block_on(async move { host.update_base().await }).unwrap();
    app.wait_until("the base again", is_ready);
    let events = set_up_events(&app);
    assert_eq!(events.len(), 1, "Update base is not a Set up: {events:?}");
    assert!(events[0].contains("element_control"), "{events:?}");
    service.shutdown();
}

/// main bot-computers-main.ts `hostSupport()`: an Apple-silicon Mac on macOS 13 has the pages, which say
/// what it needs. Nothing starts.
#[test]
fn a_mac_that_is_too_old_says_what_bot_computers_need() {
    const NEEDS: &str = "Bot computers need macOS 14 or later on this Mac.";
    let mut app = mac_app();
    create_planner(&app);
    let support = HostSupport::unsupported(BotComputerUnsupportedReason::HostOs);
    let computers = Computers::install(&mut app, World { support, ..World::default() });
    let service = Arc::clone(&app.state().services.bot_computers);
    assert!(service.supported(), "it is a machine Bot computers exist on");
    open_page(&mut app);
    app.wait_until("what it needs", |a| a.has_text_containing(NEEDS));
    assert!(app.h.by_key(SET_UP_KEY).is_none());

    app.click_button("Back to app");
    app.click_role("button", "Bots");
    app.wait_until("Planner", |a| a.button("Planner").is_some());
    app.click_button("Planner");
    app.wait_until("Planner's chat", |a| a.role("textbox", "Message Planner").is_some());
    app.click_button("Planner settings");
    app.wait_until("what it needs, on the Bot's page", |a| a.has_text_containing(NEEDS));
    let host = service.host();
    let refused = service.handle().unwrap().block_on(async move { host.set_up().await }).unwrap_err();
    assert_eq!(refused.message, "Bot computers need macOS 14 or later.");
    computers.calls.assert_untouched("a Mac that is too old");
    service.shutdown();
}
