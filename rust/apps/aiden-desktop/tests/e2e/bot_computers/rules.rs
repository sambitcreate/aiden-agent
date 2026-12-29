//! What a Bot does with its own computer goes through its rules and the person's
//! (`approvalFor` in `main/services/bot-runtime/bot-tool-sources-main.ts` and `botComputerAction`), in
//! the app's own chat. The computer is a picture that writes down what reached it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleTarget};
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Value, json};

use super::fake_screen::FakeScreens;
use super::fakes::Computers;
use super::screen::{open_chat, start, with_computer};
use super::{BOT_ID, create_planner, mac_app};

struct Desk {
    app: AppHarness,
    screens: Arc<FakeScreens>,
    _computers: Computers,
}

impl Desk {
    /// Planner beside its running computer, in `mode`.
    fn new(mode: &str) -> Self {
        let mut app = mac_app();
        create_planner(&app);
        let (computers, screens) = with_computer(&mut app, &[BOT_ID]);
        start(&app, BOT_ID);
        open_chat(&mut app);
        let desk = Self { app, screens, _computers: computers };
        desk.set_mode(mode);
        desk
    }

    fn set_mode(&self, mode: &str) {
        let mut patch = aiden_json::Object::new();
        patch.insert("approvalMode", mode.into());
        self.app.state().services.stores.patch_settings(patch).expect("the approval mode");
    }

    /// Sends `prompt`; the Bot looks at the screen, then does `action`.
    fn send(&mut self, prompt: &str, action: Value) -> ToolScenarioHandle {
        let computer = |arguments: Value| {
            let Value::Object(arguments) = arguments else { unreachable!("an object literal") };
            ScriptedCall { name: "computer".to_owned(), arguments }
        };
        let scenario = ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![computer(json!({ "action": "capture" })), computer(action)],
            final_text: format!("Done with: {prompt}"),
        };
        let scenario = self.app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
        self.app.fill("bcp-composer", prompt);
        self.app.press("Enter");
        scenario
    }

    fn finished(&mut self, prompt: &str, scenario: &ToolScenarioHandle) -> String {
        let done = format!("Done with: {prompt}");
        self.app.wait_until("the reply", |a| a.has_text_containing(&done) && !a.state().bots_ui.chat_pane.is_running());
        let played = scenario.state();
        assert_eq!(played.error, None, "{played:?}");
        aiden_json::to_string(&played.results[1].1)
    }

    fn wait_for_hand_off(&mut self, scenario: &ToolScenarioHandle) {
        self.app.wait_until("the card", |a| {
            !a.state().services.bots.runtime.handoffs.pending(Some(BOT_ID)).is_empty() || scenario.state().completed
        });
        assert!(!scenario.state().completed, "no card: {:?}", scenario.state());
    }

    fn rule(&self, target: ApprovalRuleTarget, decision: ApprovalRuleDecision) {
        let rule = ApprovalRuleAddInput { target, decision, owner: None, hand_off: false, label: None };
        self.app.state().approval_rules.book.add(&rule).expect("the person's rule");
    }

    fn close(self) {
        self.app.state().services.bot_computers.shutdown();
    }
}

fn click(intent: &str) -> Value {
    json!({ "action": "click", "intent": intent, "coordinate": [40, 60] })
}

fn typed(intent: &str, text: &str) -> Value {
    json!({ "action": "type", "intent": intent, "text": text })
}

/// rust-only: ordinary steps on its own computer ask nobody, in no mode; a payment and a password are the
/// person's own steps, so the call never reaches the computer, whatever they answer
#[test]
fn a_payment_or_a_password_on_its_computer_is_handed_to_the_person() {
    let mut desk = Desk::new("ask");
    let plain = desk.send("Open the menu.", click("Open the menu"));
    desk.finished("Open the menu.", &plain);
    assert!(desk.screens.take().iter().any(|sent| sent == "pointer 40,60 buttons 1"), "{:?}", plain.state());

    for (prompt, action, answer) in [
        ("Buy it.", click("Click Pay now"), "Skip"),
        ("Buy it again.", click("Click Pay now"), "I’m done"),
        ("Sign in.", typed("Type the password", "hunter2"), "Skip"),
        ("Finish it.", json!({ "action": "key", "intent": "Confirm the payment", "keys": "return" }), "Skip"),
    ] {
        let scenario = desk.send(prompt, action);
        desk.wait_for_hand_off(&scenario);
        assert!(!desk.app.has_text_containing("hunter2"), "the card never shows what was typed");
        desk.app.wait_until("the card's button", |a| a.h.by_key("bcp-ho-take").is_some());
        desk.app.click_key("bcp-ho-take");
        desk.app.wait_until("its answers", |a| a.button(answer).is_some());
        desk.app.click_button(answer);
        desk.finished(prompt, &scenario);
        desk.app.wait_until("the card is gone", |a| a.state().bots_ui.chat_pane.handoff().is_none());
        assert_eq!(desk.screens.take(), Vec::<String>::new(), "{prompt} {answer}: {:?}", scenario.state());
    }
    desk.close();
}

/// A click, words and a key that a rule about watering the plants covers, and what each sends.
fn covered_steps() -> [(Value, &'static str); 3] {
    [
        (click("Click Start to water the plants"), "pointer 40,60 buttons 1"),
        (typed("Type to water the plants", "h"), "key 0x68 down"),
        (json!({ "action": "key", "intent": "Press return to water the plants", "keys": "return" }), "key 0xff0d down"),
    ]
}

fn covering() -> ApprovalRuleTarget {
    ApprovalRuleTarget::Text { text: "water the plants".to_owned() }
}

/// rust-only: a rule of the person's that asks shows a card before a click, words or a key on its computer.
/// Looking at the screen changes nothing and needs none
#[test]
fn the_persons_ask_rule_covers_clicks_words_and_keys_on_its_computer() {
    let mut desk = Desk::new("ask");
    desk.rule(covering(), ApprovalRuleDecision::Ask);
    for (at, (action, effect)) in covered_steps().iter().enumerate() {
        for (answer, expected) in [("Deny", 0), ("Allow once", 1)] {
            let prompt = format!("{answer} step {at}.");
            let scenario = desk.send(&prompt, action.clone());
            desk.app.wait_until("the card", |a| a.button(answer).is_some() || scenario.state().completed);
            assert!(!scenario.state().completed, "no card: {:?}", scenario.state());
            assert_eq!(desk.screens.take(), Vec::<String>::new(), "nothing before the answer");
            desk.app.click_button(answer);
            desk.finished(&prompt, &scenario);
            let sent = desk.screens.take();
            assert_eq!(sent.iter().filter(|sent| sent == effect).count(), expected, "{prompt} {sent:?}");
        }
    }
    desk.close();
}

/// rust-only: a rule of the person's that blocks stops the same steps, also in Never ask
#[test]
fn the_persons_block_rule_stops_clicks_words_and_keys_on_its_computer() {
    let mut desk = Desk::new("never");
    desk.rule(covering(), ApprovalRuleDecision::Block);
    for (at, (action, _)) in covered_steps().into_iter().enumerate() {
        let prompt = format!("Blocked step {at}.");
        let scenario = desk.send(&prompt, action);
        let answer = desk.finished(&prompt, &scenario);
        assert!(answer.contains("rule"), "{answer}");
        assert_eq!(desk.screens.take(), Vec::<String>::new());
    }
    desk.close();
}
