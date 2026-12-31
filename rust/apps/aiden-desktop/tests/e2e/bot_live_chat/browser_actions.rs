//! What a Bot does to a page of its own browser, through the app's own chat, rules, cards and tools
//! (`approvalFor` in `main/services/bot-runtime/bot-tool-sources-main.ts` and `botBrowserApproval`).
//! The browser is the in-process fixture of `bot_browser.rs`: no window and no network.
//!
//! port-of: main/services/bot-runtime/bot-browser-tools.test.ts

use std::sync::Arc;

use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleTarget};
use aiden_bot_runtime::bot_browser_types::BotBrowserService as _;
use aiden_browser::types::BrowserHoldReason;
use aiden_e2e::{AppHarness, Options, ScriptedCall};
use aiden_json::json;

use super::outside_content::{ask, call, create_bot, launch, open};
use super::person_answers::{finished, results, send};
use crate::bot_browser::FixtureBrowserEngine;

const BOT: &str = "bot-browses";
const LOGIN: &str = "http://127.0.0.1:40127/login";
/// Another site with the same fields and buttons.
const SHOP: &str = "https://shop.example/login";

/// The Bot on an open page with a note, a password and a Pay button, in `mode`.
pub(super) fn browsing_bot(mode: &str) -> (AppHarness, Arc<FixtureBrowserEngine>) {
    let mut app = launch(Options::default().empty());
    let engine = Arc::new(FixtureBrowserEngine::reporting());
    app.h.update({
        let engine = Arc::clone(&engine);
        move |s, _| s.services.browser.set_engine_for_tests(engine)
    });
    create_bot(&app, BOT);
    open(&mut app, BOT);
    set_mode(&app, mode);
    let answers = ask(&mut app, "Open the page.", vec![browser(), call("browser_open", json!({ "url": LOGIN }))]);
    assert!(answers[1].1.contains("/login"), "opening a page asks nobody: {answers:?}");
    assert_eq!(engine.take_effects(), Vec::<String>::new());
    // The page it opened came forward in its panel; none of what follows needs it on screen.
    app.click_button("Close Bot panel");
    app.h.settle();
    (app, engine)
}

pub(super) fn set_mode(app: &AppHarness, mode: &str) {
    let mut patch = aiden_json::Object::new();
    patch.insert("approvalMode", mode.into());
    app.state().services.stores.patch_settings(patch).expect("the approval mode");
}

/// Opens the browser tools for a turn.
fn browser() -> ScriptedCall {
    call("browser", json!({}))
}

fn click(selector: &str) -> ScriptedCall {
    call("browser_click", json!({ "selector": selector }))
}

/// The three ways a Bot changes a page, and what each does to it.
fn actions() -> [(ScriptedCall, &'static str); 3] {
    [
        (click("#note"), "click 440,42"),
        (call("browser_type", json!({ "selector": "#note", "text": "buy bread" })), "type \"buy bread\""),
        (call("browser_press", json!({ "key": "Enter" })), "key Enter"),
    ]
}

fn workspace(app: &AppHarness) -> String {
    app.state().services.bots.runtime.managed_workspace.resolve(BOT).expect("its folder").workspace_id
}

fn rule(app: &AppHarness, target: ApprovalRuleTarget, decision: ApprovalRuleDecision) {
    let rule = ApprovalRuleAddInput { target, decision, owner: None, hand_off: false, label: None };
    app.state().approval_rules.book.add(&rule).expect("the person's rule");
}

fn wait_for_card(app: &mut AppHarness, scenario: &aiden_e2e::ToolScenarioHandle) {
    app.wait_until("the card", |a| a.button("Allow once").is_some() || scenario.state().completed);
    assert!(!scenario.state().completed, "it ran without a card: {:?}", scenario.state());
}

/// rust-only: a click, words and a key each wait for the person, and only what they allow reaches the page
#[test]
fn a_click_words_and_a_key_reach_the_page_only_after_the_person_allows_them() {
    let (mut app, engine) = browsing_bot("ask");
    for (at, (action, effect)) in actions().into_iter().enumerate() {
        let prompt = format!("Deny step {at}.");
        let denied = send(&mut app, &prompt, vec![browser(), action.clone()]);
        wait_for_card(&mut app, &denied);
        assert!(app.has_text_containing("in its browser"), "the card says what it does");
        assert_eq!(engine.take_effects(), Vec::<String>::new(), "nothing before the answer");
        app.click_button("Deny");
        finished(&mut app, &prompt);
        assert!(results(&denied).contains("declined"), "{:?}", denied.state());
        assert_eq!(engine.take_effects(), Vec::<String>::new(), "nothing after Deny");

        let prompt = format!("Allow step {at}.");
        let allowed = send(&mut app, &prompt, vec![browser(), action]);
        wait_for_card(&mut app, &allowed);
        app.click_button("Allow once");
        finished(&mut app, &prompt);
        assert_eq!(engine.take_effects(), [effect], "{:?}", allowed.state());
    }
}

/// rust-only: without a question the action still goes through its own check: Never ask runs it, and a rule
/// of the person's that blocks its site stops it in the same mode
#[test]
fn the_persons_mode_and_rules_decide_an_action_on_a_page() {
    let (mut app, engine) = browsing_bot("never");
    let answers = ask(&mut app, "Click it.", vec![browser(), click("#note")]);
    assert_eq!(engine.take_effects(), ["click 440,42"], "{answers:?}");

    rule(&app, ApprovalRuleTarget::Site { host: "127.0.0.1".to_owned() }, ApprovalRuleDecision::Block);
    for (at, (action, _)) in actions().into_iter().enumerate() {
        let answers = ask(&mut app, &format!("Blocked step {at}."), vec![browser(), action]);
        assert!(answers[1].1.contains("rule"), "{answers:?}");
        assert_eq!(engine.take_effects(), Vec::<String>::new());
    }
}

/// rust-only: a Bot never types a password, also in Never ask, and pays only there: those cards hand the
/// step to the person, and the call never runs, whatever they answer (`docs/bot-rules.md`, the table)
#[test]
fn a_password_and_a_payment_are_the_persons_own_steps() {
    let (mut app, engine) = browsing_bot("never");
    let password = call("browser_type", json!({ "selector": "#password", "text": "hunter2" }));
    let pay = call("browser_click", json!({ "locator": "text=Pay" }));
    for (mode, prompt, action, answer) in [
        ("never", "Sign in.", password, "Skip"),
        ("ask", "Pay for it.", pay.clone(), "I’m done"),
        ("ask", "Pay again.", pay, "Skip"),
    ] {
        set_mode(&app, mode);
        let scenario = send(&mut app, prompt, vec![browser(), action]);
        app.wait_until("the card", |a| {
            !a.state().services.bots.runtime.handoffs.pending(Some(BOT)).is_empty() || scenario.state().completed
        });
        assert!(!scenario.state().completed, "no card: {:?}", scenario.state());
        assert!(app.button("Allow once").is_none(), "this is not a question to allow it");
        assert!(!app.has_text_containing("hunter2"), "the card never shows what was typed");
        app.wait_until("the card's button", |a| a.h.by_key("bcp-ho-take").is_some());
        app.click_key("bcp-ho-take");
        app.wait_until("its answers", |a| a.button(answer).is_some());
        app.click_button(answer);
        finished(&mut app, prompt);
        app.wait_until("the card is gone", |a| a.state().bots_ui.chat_pane.handoff().is_none());
        assert_eq!(engine.take_effects(), Vec::<String>::new(), "{answer}: {:?}", scenario.state());
    }
}

/// rust-only: an answer is for the page the card showed. After the page changed Allow runs
/// nothing and a card for the new page asks again; while the person has the tab it runs nothing either
#[test]
fn allow_runs_nothing_once_the_page_changed_or_the_person_has_the_tab() {
    let (mut app, engine) = browsing_bot("ask");
    let workspace = workspace(&app);
    let browser_service = Arc::clone(&app.state().services.browser);
    let tab = browser_service.get_state(&workspace).tabs[0].id.clone();

    let moved = send(&mut app, "Click after a move.", vec![browser(), click("#note")]);
    wait_for_card(&mut app, &moved);
    browser_service.navigate_tab(&workspace, &tab, "http://127.0.0.1:40127/reveal").expect("the page changes");
    app.click_button("Allow once");
    app.wait_until("a card for the page as it is now", |a| a.has_text_containing("/reveal") || moved.state().completed);
    assert!(!moved.state().completed, "the old answer counted for the new page: {:?}", moved.state());
    assert_eq!(engine.take_effects(), Vec::<String>::new());
    app.wait_until("its Deny", |a| a.button("Deny").is_some());
    app.click_button("Deny");
    finished(&mut app, "Click after a move.");
    assert_eq!(engine.take_effects(), Vec::<String>::new(), "{:?}", moved.state());

    browser_service.navigate_tab(&workspace, &tab, LOGIN).expect("back");
    let taken = send(&mut app, "Click after a take over.", vec![browser(), click("#note")]);
    wait_for_card(&mut app, &taken);
    let bot_service = Arc::clone(&app.state().services.bots.runtime.browser_service);
    bot_service.hold(&workspace, &tab, "wait-1", BrowserHoldReason::SignIn, true);
    app.click_button("Allow once");
    finished(&mut app, "Click after a take over.");
    assert_eq!(engine.take_effects(), Vec::<String>::new(), "{:?}", taken.state());

    let held = ask(&mut app, "Click while it is taken.", vec![browser(), click("#note")]);
    assert!(held[1].1.contains("person"), "{held:?}");
    assert_eq!(engine.take_effects(), Vec::<String>::new());
}

/// The tab of its browser, which no window shows.
fn tab(app: &AppHarness) -> String {
    let workspace = workspace(app);
    assert_ne!(workspace, app.state().active_browser_workspace_id(), "the window reads another workspace");
    app.state().services.browser.get_state(&workspace).tabs[0].id.clone()
}

fn block_shop(app: &AppHarness) {
    rule(app, ApprovalRuleTarget::Site { host: "shop.example".to_owned() }, ApprovalRuleDecision::Block);
}

/// ts: botBrowserApproval binds approval to the live target after probing wakes a sleeping tab
/// rust-only: a card, and the person's rules, are about the page the tab shows now, whether the Bot went
/// there or the page did by itself (`getApprovalTarget` in `main/services/browser/service.ts`)
#[test]
fn a_card_and_a_rule_are_about_the_page_the_tab_shows_now() {
    let (mut app, engine) = browsing_bot("ask");
    let tab = tab(&app);
    let there = call("browser_navigate", json!({ "tabId": tab.as_str(), "url": SHOP }));
    let scenario = send(&mut app, "Go there and click.", vec![browser(), there.clone(), click("#note")]);
    wait_for_card(&mut app, &scenario);
    assert!(app.has_text_containing(SHOP), "the card names the page the Bot went to");
    app.click_button("Deny");
    finished(&mut app, "Go there and click.");

    engine.page_goes_to(&tab, LOGIN);
    let scenario = send(&mut app, "Click where it went.", vec![browser(), click("#note")]);
    wait_for_card(&mut app, &scenario);
    assert!(app.has_text_containing(&format!("in its browser\n{LOGIN}")), "the card names the page as it is");
    app.click_button("Deny");
    finished(&mut app, "Click where it went.");
    assert_eq!(engine.take_effects(), Vec::<String>::new());

    set_mode(&app, "never");
    ask(&mut app, "Only go there.", vec![browser(), there]);
    block_shop(&app);
    let answers = ask(&mut app, "Click there.", vec![browser(), click("#note")]);
    assert!(answers[1].1.contains("rule"), "{answers:?}");
    engine.page_goes_to(&tab, LOGIN);
    ask(&mut app, "Click here.", vec![browser(), click("#note")]);
    assert_eq!(engine.take_effects(), ["click 440,42"], "the first site has no rule");
    engine.page_goes_to(&tab, SHOP);
    let answers = ask(&mut app, "Click after a redirect.", vec![browser(), click("#note")]);
    assert!(answers[1].1.contains("rule"), "{answers:?}");
    assert_eq!(engine.take_effects(), Vec::<String>::new());
}

/// rust-only: a page that moves by itself while the card waits takes the answer with it
#[test]
fn allow_runs_nothing_on_a_page_that_moved_by_itself() {
    let (mut app, engine) = browsing_bot("ask");
    let tab = tab(&app);
    for (at, (action, _)) in actions().into_iter().enumerate() {
        engine.page_goes_to(&tab, LOGIN);
        let prompt = format!("Step {at}.");
        let scenario = send(&mut app, &prompt, vec![browser(), action]);
        wait_for_card(&mut app, &scenario);
        engine.page_goes_to(&tab, SHOP);
        app.click_button("Allow once");
        app.wait_until("a card for the new page", |a| a.has_text_containing(SHOP) || scenario.state().completed);
        assert!(!scenario.state().completed, "the old answer counted: {:?}", scenario.state());
        app.wait_until("its Deny", |a| a.button("Deny").is_some());
        app.click_button("Deny");
        finished(&mut app, &prompt);
        assert_eq!(engine.take_effects(), Vec::<String>::new(), "{:?}", scenario.state());
    }
}

/// rust-only: an allowed action waits until its target can be used, up to a minute. When the page moves
/// meanwhile, the same target on the next page is never pressed or typed into (`context.beforeEffect`,
/// `main/services/browser/service.ts:3991,4042,4052`)
#[test]
fn an_action_that_waits_for_its_target_never_lands_on_another_page() {
    for mode in ["ask", "never"] {
        let (mut app, engine) = browsing_bot(mode);
        let tab = tab(&app);
        block_shop(&app);
        for (at, (action, _)) in actions().into_iter().take(2).enumerate() {
            engine.page_goes_to(&tab, LOGIN);
            engine.hide_elements(true);
            let looks = engine.looks();
            let prompt = format!("Step {at}, {mode}.");
            let scenario = send(&mut app, &prompt, vec![browser(), action.clone()]);
            if mode == "ask" {
                wait_for_card(&mut app, &scenario);
                app.click_button("Allow once");
            }
            app.wait_until("it waits for its target", |_| engine.looks() > looks);
            engine.page_goes_to(&tab, SHOP);
            engine.hide_elements(false);
            finished(&mut app, &prompt);
            assert_eq!(engine.take_effects(), Vec::<String>::new(), "{:?}", scenario.state());
            assert!(results(&scenario).contains("page navigated"), "{:?}", scenario.state());

            let answers = ask(&mut app, &format!("Again {at}, {mode}."), vec![browser(), action]);
            assert!(answers[1].1.contains("rule"), "the next try is about the new page: {answers:?}");
            assert_eq!(engine.take_effects(), Vec::<String>::new());
        }
    }
}

/// rust-only: what a page says is outside content, so in Auto the next action on it waits for the person,
/// also in a later turn
#[test]
fn in_auto_an_action_after_a_page_was_read_waits_for_the_person() {
    let (mut app, engine) = browsing_bot("auto");
    let scenario = send(&mut app, "Read it and click.", vec![browser(), click("#note")]);
    wait_for_card(&mut app, &scenario);
    app.click_button("Deny");
    finished(&mut app, "Read it and click.");
    assert_eq!(engine.take_effects(), Vec::<String>::new());
}
