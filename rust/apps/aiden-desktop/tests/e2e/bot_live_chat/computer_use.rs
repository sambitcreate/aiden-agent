//! A Bot's Computer Use on the person's Mac, through the app's own chat, cards and rules
//! (`computerUseGranted`, `computerUseFor` and `approvalFor` in
//! `main/services/bot-runtime/bot-tool-sources-main.ts`, `botComputerUseApproval`). The driver is the
//! recording fake: nothing on this Mac is looked at or touched.

use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleTarget};
use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenarioHandle};
use aiden_json::{Value, json};

use super::browser_actions::set_mode;
use super::outside_content::{ask, call, create_bot, launch, open};
use super::person_answers::{finished, send};

const BOT: &str = "bot-uses-the-mac";

/// The Bot in `mode` on a Mac where Computer Use is on and ready.
fn bot_on_the_mac(mode: &str) -> (AppHarness, FakeCuaDriver) {
    let mut app = launch(Options::default().empty().with_platform(Platform::MacOs));
    let driver = FakeCuaDriver::default_macos_desktop();
    let computer_use = &app.state().services.computer_use;
    computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    assert!(computer_use.set_enabled(true).expect("Computer Use is on").ready);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    set_mode(&app, mode);
    (app, driver)
}

fn always_allow(app: &AppHarness, allowed: bool) {
    let mut patch = aiden_json::Object::new();
    patch.insert("computerUseAlwaysAllow", allowed.into());
    app.state().services.stores.patch_settings(patch).expect("Always allow");
}

fn computer_use(arguments: Value) -> ScriptedCall {
    call("computer_use", arguments)
}

/// Looks at TextEdit, then does `action` there.
fn look_and(action: Value) -> Vec<ScriptedCall> {
    let look = json!({ "action": "capture", "mode": "ax", "app": "TextEdit" });
    vec![computer_use(look), computer_use(action)]
}

/// What a Bot does to an app, and the driver's name for it.
fn actions() -> [(Value, &'static str); 3] {
    [
        (json!({ "action": "click", "element": 0 }), "click"),
        (json!({ "action": "type", "text": "buy bread" }), "type_text"),
        (json!({ "action": "key", "keys": "return" }), "press_key"),
    ]
}

/// How often the driver was told to do `name`.
fn done(driver: &FakeCuaDriver, name: &str) -> usize {
    driver.calls().iter().filter(|call| call.name == name).count()
}

fn wait_for_card(app: &mut AppHarness, scenario: &ToolScenarioHandle) {
    app.wait_until("the card", |a| a.button("Allow once").is_some() || scenario.state().completed);
    assert!(!scenario.state().completed, "it ran without a card: {:?}", scenario.state());
}

/// rust-only: a Bot allowed to use the Mac looks without a question, and each click, word and key waits for
/// the person; deleting the Bot ends its hold on the Mac
#[test]
fn each_action_on_the_mac_waits_for_the_person() {
    let (mut app, driver) = bot_on_the_mac("ask");
    always_allow(&app, true);
    for (at, (action, name)) in actions().into_iter().enumerate() {
        for (answer, expected) in [("Deny", 0), ("Allow once", 1)] {
            let before = done(&driver, name);
            let prompt = format!("{answer} step {at}.");
            let scenario = send(&mut app, &prompt, look_and(action.clone()));
            wait_for_card(&mut app, &scenario);
            assert_eq!(done(&driver, name), before, "nothing before the answer");
            app.click_button(answer);
            finished(&mut app, &prompt);
            assert_eq!(done(&driver, name) - before, expected, "{answer} {name}: {:?}", scenario.state());
        }
    }
    let before = driver.shutdowns();
    app.state().services.bots.delete_bot(BOT).expect("delete the Bot");
    app.wait_until("its driver ends", |_| driver.shutdowns() > before);
}

/// rust-only: without Always allow or the chat's own permission the Bot has no such tool, except in Never ask,
/// where it needs no question; a rule of the person's that blocks it stops it there too
#[test]
fn the_grant_the_mode_and_the_rules_decide_whether_a_bot_reaches_the_mac() {
    let (mut app, driver) = bot_on_the_mac("ask");
    let tried = send(&mut app, "Click it.", look_and(actions()[0].0.clone()));
    app.wait_until("the end of the reply", |_| tried.state().error.is_some() || tried.state().completed);
    let error = tried.state().error.expect("nobody allowed this Bot, so its model hears of no such tool");
    assert!(error.contains("did not advertise required tool computer_use"), "{error}");
    app.wait_until("the Bot is idle", |a| !a.state().bots_ui.chat_pane.is_running());
    assert_eq!((done(&driver, "get_window_state"), done(&driver, "click")), (0, 0));

    set_mode(&app, "never");
    ask(&mut app, "Click it now.", look_and(actions()[0].0.clone()));
    assert!(done(&driver, "get_window_state") > 0);
    assert_eq!(done(&driver, "click"), 1);

    for text in ["Save", "buy bread", "return"] {
        let rule = ApprovalRuleAddInput {
            target: ApprovalRuleTarget::Text { text: text.to_owned() },
            decision: ApprovalRuleDecision::Block,
            owner: None,
            hand_off: false,
            label: None,
        };
        app.state().approval_rules.book.add(&rule).expect("the person's rule");
    }
    for (at, (action, _)) in actions().into_iter().enumerate() {
        let (clicks, typed, keys) = (done(&driver, "click"), done(&driver, "type_text"), done(&driver, "press_key"));
        let answers = ask(&mut app, &format!("Blocked step {at}."), look_and(action));
        assert!(answers[1].1.contains("rule"), "{answers:?}");
        assert_eq!(
            (done(&driver, "click"), done(&driver, "type_text"), done(&driver, "press_key")),
            (clicks, typed, keys)
        );
    }
}

/// rust-only: the grant is read again when the person presses Allow, so one taken back while the card waited
/// allows nothing, and the turn stops until the person resumes it
#[test]
fn a_grant_taken_back_while_the_card_waits_allows_nothing() {
    let (mut app, driver) = bot_on_the_mac("ask");
    always_allow(&app, true);
    let scenario = send(&mut app, "Click it.", look_and(actions()[0].0.clone()));
    wait_for_card(&mut app, &scenario);
    let before = driver.shutdowns();
    always_allow(&app, false);
    app.click_button("Allow once");
    app.wait_until("the Bot stops there", |a| a.has_text_containing("I got interrupted while working on this."));
    assert!(app.has_text_containing("1 blocked"), "the answered call was refused");
    assert!(!scenario.state().completed, "its access changed, so the turn waits for Resume");
    assert_eq!(done(&driver, "click"), 0, "{:?}", scenario.state());
    app.wait_until("its driver ends", |_| driver.shutdowns() > before);
}
