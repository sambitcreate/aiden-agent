//! port-of: tests/e2e/bot-computer-tab.spec.ts
//! The live screen in the Computer tab and floating over the chat, in the real app: the stream, the
//! viewer and the person's input are Aiden's own, and only the computer behind them is a fake.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aiden_bot_computers::shared::{BotComputerController, BotComputerPointer};
use aiden_bot_computers::types::BotComputerStartReason;
use aiden_bot_computers::vm_names::BOT_COMPUTER_SHARED_VM;
use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl};
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_desktop::bots::remote::build_remote_bots_extensions;
use aiden_e2e::AppHarness;
use serde_json::json;

use super::fake_screen::{FakeScreens, HEIGHT, WIDTH};
use super::fakes::{Computers, World};
use super::{BOT_ID, create_planner, mac_app, status};

const OTHER_BOT: &str = "bot-grocer";
const FRAME: &str = "bot-computer-frame";

fn screen_key() -> String {
    format!("bot-computer-screen-{BOT_COMPUTER_SHARED_VM}")
}

fn controller(app: &AppHarness, bot_id: &str) -> BotComputerController {
    status(app).computers.into_iter().find(|computer| computer.bot_id == bot_id).unwrap().controller
}

/// Set up done, and every Bot in `bots` on the computer Bots share, which nobody has started.
pub(super) fn with_computer(app: &mut AppHarness, bots: &[&'static str]) -> (Computers, Arc<FakeScreens>) {
    let computers = Computers::install(app, World::default());
    let service = Arc::clone(&app.state().services.bot_computers);
    let screens = Arc::new(FakeScreens::default());
    service.sessions.read().unwrap().set_screen_factory(Arc::clone(&screens) as _);
    service.set_up().unwrap();
    app.wait_until("the base", |_| service.base_ready());
    let (host, bots) = (service.host(), bots.to_vec());
    service.handle().unwrap().block_on(async move {
        for bot in bots {
            host.give(bot).await.unwrap();
        }
    });
    (computers, screens)
}

pub(super) fn start(app: &AppHarness, bot_id: &'static str) {
    let service = Arc::clone(&app.state().services.bot_computers);
    let host = service.host();
    let run = async move { host.ensure_running(bot_id, BotComputerStartReason::Tool, None).await.map(drop) };
    service.handle().unwrap().block_on(run).unwrap();
}

pub(super) fn open_chat(app: &mut AppHarness) {
    app.click_role("button", "Bots");
    app.wait_until("Planner", |a| a.button("Planner").is_some());
    app.click_button("Planner");
    app.wait_until("Planner's chat", |a| {
        a.state().bots_ui.chat_pane.snapshot().is_some() && a.role("textbox", "Message Planner").is_some()
    });
}

/// A sign-in on the Bot's computer, waiting for as long as this is kept.
fn card(app: &AppHarness, bot_id: &str, wait_id: &str) -> impl Sized + use<> {
    app.state().services.bots.runtime.handoffs.request(BotHandoffRequest {
        bot_id: bot_id.to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: format!("call-{wait_id}"),
        kind: BotHandoffKind::SignIn,
        action: "Sign in to the shop".to_owned(),
        why: None,
        open: Some(HandoffOpenUrl { url: "https://shop.example/sign-in".to_owned() }),
        origin: None,
        target: Some(BotHandoffTarget::Computer),
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    })
}

/// Finish on your Mac, as a paired phone asks for it.
fn finish_on_your_mac(app: &AppHarness, bot_id: &str, wait_id: &str) {
    let sessions = build_remote_bots_extensions(&app.state().services.bots.runtime, None).sessions.unwrap();
    let handle = app.state().services.bot_computers.handle().unwrap();
    let body = json!({}).into();
    let opened =
        handle.block_on(sessions.open_handoff_on_mac("phone-1", bot_id, wait_id, "open-on-mac-key-000001", &body));
    assert_eq!(opened.unwrap().get("opened").and_then(aiden_json::Value::as_bool), Some(true));
}

/// The first press, key or wheel takes over and stays outside; what follows reaches the computer.
#[test]
fn the_screen_shows_and_only_a_person_who_took_over_reaches_it() {
    let mut app = mac_app();
    create_planner(&app);
    let (computers, screens) = with_computer(&mut app, &[BOT_ID]);
    let service = Arc::clone(&app.state().services.bot_computers);
    open_chat(&mut app);
    // As a launch restores it: only a person who picks the view from another one starts it.
    app.h.update(|s, _| {
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "computer".to_owned();
    });
    app.wait_until("Start", |a| a.button("Start").is_some());
    assert_eq!(screens.opened(), 0, "looking at a computer that is off watches nothing");
    app.click_button("Start");
    app.wait_until("the picture", |a| a.h.by_key(FRAME).is_some());
    let [_, _, width, height] = app.h.by_key(FRAME).unwrap().info.rect;
    let drawn = width / height;
    assert!((drawn - f32::from(WIDTH) / f32::from(HEIGHT)).abs() < 0.02, "{drawn}");
    assert_eq!(computers.calls.lume("run").iter().filter(|name| *name == BOT_COMPUTER_SHARED_VM).count(), 1);

    // Where the Bot last acted is read while it drives.
    assert!(app.h.by_key("bot-computer-pointer").is_none());
    let pointer = BotComputerPointer { x: 80.0, y: 150.0, width: 320.0, height: 200.0 };
    service.sessions.read().unwrap().record_pointer(BOT_ID, pointer);
    app.wait_until("the Bot's face", |a| a.h.by_key("bot-computer-pointer").is_some());

    // A press while the Bot drives takes over and goes no further.
    app.wait_until("input", |a| a.has_text_containing("Click or type to take over"));
    app.click_key(&screen_key());
    app.wait_until("the person drives", |a| controller(a, BOT_ID) == BotComputerController::Person);
    app.wait_until("the hint to go", |a| {
        a.button("Give back").is_some() && a.h.by_key("bot-computer-pointer").is_none()
    });
    assert_eq!(screens.take(), Vec::<String>::new(), "the press that took over stays outside");

    app.click_key(&screen_key());
    app.wait_until("the press", |_| {
        screens.got("pointer 160,100 buttons 1") && screens.got("pointer 160,100 buttons 0")
    });
    app.h.focus(&screen_key());
    app.press("b");
    app.wait_until("the key", |_| screens.got("key 0x62 down") && screens.got("key 0x62 up"));
    let (x, y) = app.h.by_key(&screen_key()).unwrap().center();
    app.h.rt.wheel_event(rune::WheelEvent::new(0.0, -240.0).at(x, y));
    app.wait_until("the wheel", |_| screens.got("pointer 160,100 buttons 16"));

    // A key while the Bot drives takes over too.
    app.click_button("Give back");
    app.wait_until("Planner drives", |a| {
        controller(a, BOT_ID) == BotComputerController::Bot && a.button("Take over").is_some()
    });
    screens.take();
    app.h.focus(&screen_key());
    app.press("c");
    app.wait_until("the person drives", |a| controller(a, BOT_ID) == BotComputerController::Person);
    app.press("d");
    app.wait_until("the next key", |_| screens.got("key 0x64 up"));
    assert_eq!(screens.take(), ["key 0x64 down", "key 0x64 up"], "the key that took over stays outside");
    service.shutdown();
}

/// Floating over the chat keeps the picture, moves with the keyboard, and docks back into the tab.
/// A hidden window stops watching, and a stream that ended comes back with Reconnect.
#[test]
fn the_screen_floats_over_the_chat_stops_while_hidden_and_reconnects() {
    let mut app = mac_app();
    create_planner(&app);
    let (_computers, screens) = with_computer(&mut app, &[BOT_ID]);
    let service = Arc::clone(&app.state().services.bot_computers);
    start(&app, BOT_ID);
    open_chat(&mut app);
    app.click_button("Show panel");
    app.wait_until("the computer's card", |a| a.h.by_key("bot-computer-card").is_some());
    app.click_key("bot-computer-card");
    app.wait_until("the picture", |a| a.h.by_key(FRAME).is_some());

    app.click_button("Float over chat");
    let float = format!("bot-computer-float-{BOT_ID}");
    app.wait_until("the floating picture", |a| a.h.by_key(&float).is_some() && a.h.by_key(FRAME).is_some());
    assert!(app.has_text("Shared computer is floating over the chat"));
    let left = |a: &AppHarness| a.h.by_key(&float).unwrap().info.rect[0];
    let before = left(&app);
    app.h.focus("bot-computer-float-move-handle");
    app.press("ArrowLeft");
    app.wait_until("it to move", |a| left(a) < before);
    assert!(aiden_desktop::ui_state::load(app.state()).contains_key("aiden-agent.bots.computer-float-v1"));

    app.h.update(|s, _| aiden_desktop::bots::computer_screen::on_visibility(s, false));
    app.pump();
    assert!(app.h.by_key(FRAME).is_none(), "nobody watches a hidden window");
    app.h.update(|s, _| aiden_desktop::bots::computer_screen::on_visibility(s, true));
    app.wait_until("the picture again", |a| a.h.by_key(FRAME).is_some());

    app.h.focus("bot-computer-dock");
    app.press("Escape");
    app.wait_until("the docked picture", |a| a.h.by_key(&float).is_none() && a.h.by_key(FRAME).is_some());

    // The computer's own screen goes away under the stream.
    service.sessions.read().unwrap().set_screen_factory(Arc::clone(&screens) as _);
    let lost = Arc::clone(&screens);
    service.handle().unwrap().block_on(async move { lost.end() });
    app.wait_until("Reconnect", |a| a.h.by_key("bot-computer-reconnect").is_some());
    assert!(app.has_text_containing("stopped updating") && app.h.by_key(FRAME).is_none());
    app.click_key("bot-computer-reconnect");
    app.wait_until("the picture after Reconnect", |a| a.h.by_key(FRAME).is_some());
    service.shutdown();
}

/// main `bot-computer-tab.tsx:397-516`: what a computer without a picture says stands in the middle
/// of the panel.
#[test]
fn a_computer_that_is_off_says_so_in_the_middle_of_the_panel() {
    let mut app = mac_app();
    create_planner(&app);
    let (_computers, _screens) = with_computer(&mut app, &[BOT_ID]);
    open_chat(&mut app);
    app.h.update(|s, _| {
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "computer".to_owned();
    });
    app.wait_until("Start", |a| a.button("Start").is_some());
    crate::bot_side_panel::look::snap(&mut app, "computer-tab");
    let middle = |a: &AppHarness, key: &str| {
        let [x, y, w, h] = a.h.by_key(key).unwrap_or_else(|| panic!("nothing is keyed {key}")).info.rect;
        (x + w / 2.0, y + h / 2.0)
    };
    let body = middle(&app, "bot-panel-body");
    assert!((middle(&app, "bot-computer-start").0 - body.0).abs() < 2.0, "in the middle of the panel");
    let why = |text: &Option<String>| text.as_ref().is_some_and(|text| text.starts_with("It starts when Planner"));
    let words = app.h.elements().into_iter().find(|it| why(&it.text)).expect("why").rect;
    assert!((words[0] + words[2] / 2.0 - body.0).abs() < 2.0 && words[2] < 230.0, "wrapped: {words:?}");

    app.h.update(|s, _| s.bots_ui.computer_tab.starting = true);
    crate::bot_side_panel::look::snap(&mut app, "computer-starting");
    let says = middle(&app, "bot-computer-banner");
    assert!((says.0 - body.0).abs() < 2.0 && (says.1 - body.1).abs() < 40.0, "{says:?} in {body:?}");

    app.h.update(|s, _| s.bots_ui.computer_tab.starting = false);
    app.click_button("Start");
    app.wait_until("the picture", |a| a.h.by_key(FRAME).is_some());
    crate::bot_side_panel::look::snap(&mut app, "computer-live");
    app.state().services.bot_computers.shutdown();
}

/// main `bot-computer-tab.tsx:143-168`: a sign-in the person took from a phone shows the computer here,
/// once, and leaves the keyboard where it was.
#[test]
fn finish_on_your_mac_from_a_phone_brings_the_computer_forward_once() {
    let mut app = mac_app();
    create_planner(&app);
    let (_computers, _screens) = with_computer(&mut app, &[BOT_ID]);
    open_chat(&mut app);
    app.h.focus("bcp-composer");
    let _card = card(&app, BOT_ID, "wait-shop");
    app.wait_until("the card", |a| a.role("group", "Planner needs you").is_some());
    app.wait_until("the computer to be read", |a| a.state().bots_ui.computer_tab.computer.is_some());
    assert!(!app.state().bots_ui.panel_open, "a card alone opens nothing");

    finish_on_your_mac(&app, BOT_ID, "wait-shop");
    app.wait_until("the picture", |a| a.h.by_key(FRAME).is_some());
    assert_eq!(app.state().bots_ui.panel_tab, "computer");
    assert_eq!(app.h.focused().as_deref(), Some("bcp-composer"), "the keyboard stays in the chat");

    app.click_key("bot-panel-back");
    app.wait_until("Activity", |a| a.role("tabpanel", "Activity").is_some());
    app.pump();
    app.pump();
    assert_eq!(app.state().bots_ui.panel_tab, "activity", "one card shows the computer once");
    app.state().services.bot_computers.shutdown();
}

/// Two Bots share a computer, and the person holds a sign-in of each: one opened in the window, one
/// from a phone. Settling the first must not take the screen away from the second.
#[test]
fn a_settled_sign_in_leaves_the_computer_with_the_person_while_another_still_waits() {
    let mut app = mac_app();
    create_planner(&app);
    let grocer = CreateBotApplicationInput {
        audience_id: "desktop:local".to_owned(),
        bot_id: Some(OTHER_BOT.to_owned()),
        bot: BotCreateInput::new("Grocer", "Buys food").description("Buys food"),
        access: None,
        grant_full_web_search: false,
        preset_id: None,
        source: Some("e2e".to_owned()),
    };
    app.state().services.bots.runtime.app_service.create_bot(grocer).unwrap();
    let (_computers, _screens) = with_computer(&mut app, &[BOT_ID, OTHER_BOT]);
    start(&app, BOT_ID);
    let _cards = (card(&app, BOT_ID, "wait-planner"), card(&app, OTHER_BOT, "wait-grocer"));

    let open = json!({ "botId": BOT_ID, "waitId": "wait-planner" });
    let handlers = Arc::clone(&app.state().services.bots.handlers);
    let opened = crate::bot_routine_models::invoke_bot(&handlers, "bots:openHandoff", open).unwrap();
    assert_eq!(opened["opened"], "computer");
    finish_on_your_mac(&app, OTHER_BOT, "wait-grocer");
    assert_eq!(controller(&app, BOT_ID), BotComputerController::Person);

    let handoffs = Arc::clone(&app.state().services.bots.runtime.handoffs);
    handoffs.answer(BOT_ID, "wait-planner", &json!({ "outcome": "done" }));
    app.try_wait_until(500, &|a| controller(a, OTHER_BOT) == BotComputerController::Bot);
    assert_eq!(controller(&app, OTHER_BOT), BotComputerController::Person, "Grocer's sign-in still needs the screen");
    handoffs.answer(OTHER_BOT, "wait-grocer", &json!({ "outcome": "done" }));
    app.wait_until("the Bots have it back", |a| controller(a, OTHER_BOT) == BotComputerController::Bot);
    app.state().services.bot_computers.shutdown();
}
