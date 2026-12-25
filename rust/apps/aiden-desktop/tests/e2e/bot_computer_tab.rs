//! port-of: tests/e2e/bot-computer-tab.spec.ts
//!
//! Drives the real mounted desktop `AppHarness` (`DesktopBots` + `DesktopBotComputers` with fake
//! Lume/secrets/low-memory resource probe + real Bot side panel Computer tab + applied appearance
//! tokens) through the exact `bot-computer-tab.spec.ts` low-memory failure path (zero raw snapshot
//! injection, zero Keychain/network/VM touches).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::Ordering;

use aiden_bot_computers::shared::{BotComputerController, BotComputerRunState};
use aiden_bot_computers::vm_names::BOT_COMPUTER_SHARED_VM as VM;
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_theme::statics::Cascade;
use aiden_ui::Pal;
use aiden_ui::pal::{Tone, to_color};
use serde_json::json;

use crate::bot_computers::fakes::{BUILD, Computers, World};

const BOT_ID: &str = "bot-planner";
const EMPTY_NOTE: &str = "It starts when Planner needs it, or when you start it here.";

/// Planner's computer, stopped, as a launch reads it back, and too little memory to start it.
fn install_low_memory_computers(app: &mut AppHarness) -> Computers {
    let computer = json!({
        "id": "shared", "name": "Shared computer", "kind": "shared", "vmName": VM, "baseBuild": BUILD, "createdAt": 1000,
    });
    let saved = json!({
        "version": 1,
        "settings": { "maxRunning": 2, "idleStopMinutes": 10, "defaultComputerMode": "shared" },
        "setup": { "guestOs": "linux", "baseBuild": BUILD, "baseVersion": "13" },
        "vms": { "shared": computer },
        "assignments": { BOT_ID: "shared" },
    });
    Computers::install_over(app, World { free_memory: 1024 * 1024 * 1024, ..World::default() }, Some(&saved))
}

fn app_color_of_text(app: &AppHarness, text: &str) -> rune::Color {
    app.h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(text))
        .unwrap_or_else(|| panic!("no text element {text:?} in mounted desktop App"))
        .text_color
        .unwrap_or_else(|| panic!("text element {text:?} has no resolved color"))
}

/// Planner, made through the real application service, with a stopped computer that can't start.
fn launch_with_planner() -> (AppHarness, Computers) {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(BOT_ID.to_owned()),
            bot: BotCreateInput::new("Planner", "Plans meals").description("Plans meals"),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .expect("create Planner");
    let computers = install_low_memory_computers(&mut app);
    (app, computers)
}

fn open_planner(app: &mut AppHarness) {
    app.click_role("button", "Bots");
    app.wait_until("Planner listed under Bots", |a| a.button("Planner").is_some());
    app.click_button("Planner");
    app.wait_until("real live feed delivered Planner's chat snapshot", |a| {
        a.state().bots_ui.active_bot_id.as_deref() == Some(BOT_ID)
            && a.state().bots_ui.chat_pane.snapshot().is_some()
            && a.role("textbox", "Message Planner").is_some()
    });
}

/// ts: a computer that fails to start says why in the status red, not in the empty state's grey
#[test]
fn a_computer_that_fails_to_start_says_why_in_the_status_red_not_in_the_empty_states_grey() {
    let (mut app, computers) = launch_with_planner();
    assert_eq!(app.state().services.bots.get_bot(BOT_ID).expect("get Bot").map(|b| b.name), Some("Planner".to_owned()));
    let checks = || computers.calls.memory_checks.load(Ordering::SeqCst);
    let started = || computers.calls.lume("run").len();
    let status = app
        .state()
        .services
        .bot_computers
        .status_snapshot()
        .expect("bot computers status snapshot")
        .expect("bot computers status ok");
    let computer = status
        .computers
        .into_iter()
        .find(|c| c.bot_id == BOT_ID)
        .expect("Planner's stopped computer in status_snapshot");
    assert_eq!(computer.vm_name, VM);
    assert_eq!(computer.state, BotComputerRunState::Stopped);
    assert_eq!(computer.controller, BotComputerController::Bot);
    assert_eq!(started(), 0, "status listing must never start a VM");

    open_planner(&mut app);

    // The desktop's applied appearance supplies the exact same palette and type scale the Bot
    // views use. Resolve `--status-red` and `--text-secondary` from the cascade as the page does.
    let applied = app.state().applied.clone();
    let cascade = Cascade::applied(applied.scheme, &applied.tokens);
    let css_status_red = cascade.color("--status-red").expect("--status-red token");
    let css_text_secondary = cascade.color("--text-secondary").expect("--text-secondary token");
    let resolved_red = to_color(css_status_red);
    let resolved_secondary = to_color(css_text_secondary);
    let palette = Pal::new(&applied);
    assert_eq!(palette.status(Tone::Red).ink, resolved_red);
    assert_eq!(palette.text2, resolved_secondary);

    // The panel opens on Activity, so the person switching to Computer is what starts it.
    app.click_button("Show panel");
    app.wait_until("the computer's card", |a| a.h.by_key("bot-computer-card").is_some());
    app.click_key("bot-computer-card");
    app.wait_until("failed start alert visible in Bot panel", |a| {
        a.h.by_key("bot-computer-start-error").is_some() && a.button("Try again").is_some()
    });

    assert_eq!(started(), 0, "low memory refused before starting any VM");

    let start_error = app.state().bots_ui.computer_tab.start_error.clone().expect("real memory refusal error");
    assert!(
        start_error.to_ascii_lowercase().contains("free memory"),
        "expected free-memory refusal from DesktopBotComputers, got: {start_error}"
    );
    let alert = app.h.by_key("bot-computer-start-error").expect("the failed start alert");
    assert_eq!(alert.info.role, "alert");
    assert!(app.has_text_containing("free memory"));
    assert!(app.button("Try again").is_some(), "Try again is offered after the failed start");
    assert!(app.has_text(EMPTY_NOTE), "the empty-state note stays above the alert");

    // The theme's own tokens are the oracle: the alert uses status-red and the note text-secondary.
    let alert_color = app_color_of_text(&app, &start_error);
    let note_color = app_color_of_text(&app, EMPTY_NOTE);
    assert_ne!(resolved_red, resolved_secondary, "--status-red differs from --text-secondary");
    assert_eq!(alert_color, resolved_red, "the alert text uses --status-red");
    assert_eq!(note_color, resolved_secondary, "the note keeps --text-secondary");

    // Clicking "Try again" asks DesktopBotComputers::viewer_grant again and keeps the alert red.
    // Listing a status reads the memory too, for how many may run at once (main host.ts:2343).
    let before = checks();
    app.click_button("Try again");
    app.wait_until("Try again re-ran the real resource check", |_| checks() > before);
    app.wait_until("alert remains visible after Try again", |a| {
        a.h.by_key("bot-computer-start-error").is_some() && a.button("Try again").is_some()
    });
    assert_eq!(started(), 0, "Try again still refused before starting a VM");
    assert_eq!(app_color_of_text(&app, &start_error), resolved_red);
}

/// rust-only: `handleSelectTab` (`bot-workbench.tsx`) starts a stopped computer when a person picks the
/// Computer view from another one, `/computer` included. A panel that comes back on it starts nothing.
#[test]
fn picking_the_computer_starts_it_and_a_panel_that_comes_back_on_it_does_not() {
    let (mut app, computers) = launch_with_planner();
    // As the last launch left it.
    app.h.update(|s, _| {
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "computer".to_owned();
    });
    open_planner(&mut app);
    let asked = |a: &AppHarness| {
        let tab = &a.state().bots_ui.computer_tab;
        tab.starting || tab.start_error.is_some() || tab.viewer_grants_requested.iter().any(|request| request.start)
    };
    app.wait_until("Start", |a| a.button("Start").is_some());
    app.pump();
    app.pump();
    assert!(!asked(&app), "a restored view only shows the computer");
    app.click_button("Hide panel");
    app.click_button("Show panel");
    app.wait_until("Start again", |a| a.button("Start").is_some());
    app.pump();
    assert!(!asked(&app), "neither does opening the panel again where it was");

    app.click_key("bot-panel-back");
    app.wait_until("Activity", |a| a.role("tabpanel", "Activity").is_some());
    app.fill("bcp-composer", "/computer");
    app.press("Enter");
    app.wait_until("why it could not start", |a| a.h.by_key("bot-computer-start-error").is_some());
    assert!(computers.calls.lume("run").is_empty(), "too little memory, so nothing ran");
}
