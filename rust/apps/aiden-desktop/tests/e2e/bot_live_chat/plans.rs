//! A plan a Bot proposes in its chat, the person's answer to it and what it then covers
//! (`checkConnectorTool` in `main/services/bot-plans/validate.ts`, `configureBotPlanAuthority` in
//! `main/services/bot-runtime/bot-session-main.ts`).

use aiden_bots::rules::types::{BotRuleBehavior, BotRuleChange};
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Value, json};

use super::folder_answers::{asking_for_receipts, waiting};
use super::outside_content::{ask, call};
use super::person_answers::{asking_bot, echo, finished, results, send};

const BOT: &str = "bot-asks";

fn plan(covers: Value) -> ScriptedCall {
    let steps = json!([{ "text": "Do it." }]);
    call("propose_plan", json!({ "title": "Tidy up", "why": "You asked for it.", "steps": steps, "covers": covers }))
}

fn echoes(tool: &str) -> Value {
    json!([{ "connector": "Fixture", "action": "Echo lines", "tools": [tool], "max": 5 }])
}

fn wait_for(app: &mut AppHarness, scenario: &ToolScenarioHandle, key: &str) {
    app.wait_until(key, |a| a.h.by_key(key).is_some() || scenario.state().completed);
    assert!(!scenario.state().completed, "no {key}: {:?}", scenario.state());
}

/// rust-only: an approved plan covers the connector tool it names, of that connector alone and not of another
/// account with the same tools, and only while the Bot's rules are the ones the person saw with it
#[test]
fn an_approved_plan_covers_its_connector_until_the_rules_change() {
    let mut app = asking_bot();
    for (prompt, change_the_rules) in [("Tidy up.", false), ("Tidy up again.", true)] {
        let calls = vec![
            plan(echoes("other__echo")),
            echo("other", "covered line"),
            echo("fixture", "line of its twin"),
            echo("other", "last line"),
        ];
        let scenario = send(&mut app, prompt, calls);
        wait_for(&mut app, &scenario, "bcp-plan-approve");
        assert!(app.has_text("Other · Echo lines (up to 5)"), "the card names what it covers");
        app.click_key("bcp-plan-approve");

        app.wait_until("the plan's card is answered", |a| a.h.by_key("bcp-plan-approve").is_none());
        app.wait_until("the other connector asks", |a| a.button("Deny").is_some() || scenario.state().completed);
        let so_far = scenario.state();
        assert_eq!(so_far.results.len(), 2, "the plan covered its own line and not the other: {so_far:?}");
        assert!(aiden_json::to_string(&so_far.results[1].1).contains("covered line"), "{so_far:?}");
        if change_the_rules {
            let store = &app.state().services.bots.runtime.rule_store;
            let revision = store.get(BOT).expect("the Bot's rules").revision;
            let rule = BotRuleChange::AddCustom { text: "water the plants".to_owned(), behavior: BotRuleBehavior::Ask };
            store.update(BOT, revision, &rule).expect("the person's rule");
        }
        app.click_button("Deny");
        if change_the_rules {
            app.wait_until("the last line asks", |a| {
                scenario.state().completed || (scenario.state().results.len() == 3 && a.button("Deny").is_some())
            });
            assert!(!scenario.state().completed, "the old plan still covered it: {:?}", scenario.state());
            app.click_button("Deny");
        }
        finished(&mut app, prompt);
        assert_eq!(results(&scenario).contains("last line"), !change_the_rules, "{:?}", scenario.state());
    }
}

/// rust-only: a plan cannot name a connector tool the Bot was not given
#[test]
fn a_plan_with_a_tool_the_bot_was_not_given_is_refused() {
    let mut app = asking_bot();
    let answers = ask(&mut app, "Tidy up.", vec![plan(echoes("fixture__delete_everything"))]);
    assert!(answers[0].1.contains("isn't a granted connected-app tool"), "{answers:?}");
}

/// rust-only: the folder a plan opened closes when the person stops the plan, also in the middle of the reply
#[test]
fn stopping_a_plan_closes_the_folder_it_opened() {
    let (mut app, bot) = asking_for_receipts();
    let folder = app.paths().home.join("Documents").join("Receipts");
    std::fs::write(folder.join("lunch.txt"), "soup for two").expect("a receipt");
    let read = call("read_file", json!({ "location": "run.access", "path": "lunch.txt" }));
    let another = call("request_access", json!({ "path": "~/Documents", "why": "To look around." }));
    let prompt = "Sort them.";
    let calls = vec![plan(json!([{ "files": "~/Documents/Receipts", "action": "read" }])), read.clone(), another, read];
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: format!("Done with: {prompt}") };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    wait_for(&mut app, &scenario, "bcp-plan-approve");
    app.click_key("bcp-plan-approve");
    wait_for(&mut app, &scenario, "bcp-access-deny");
    let opened = aiden_json::to_string(&scenario.state().results[1].1);
    assert!(opened.contains("soup for two"), "the plan opened the folder: {opened}");
    app.wait_until("Stop", |a| a.h.by_key("bcp-plan-stop").is_some());
    app.click_key("bcp-plan-stop");
    app.click_key("bcp-access-deny");
    finished(&mut app, prompt);
    let after = aiden_json::to_string(&scenario.state().results[3].1);
    assert!(!after.contains("soup for two"), "the folder stayed open: {after}");
    assert!(waiting(&app, &bot).is_empty());
}
