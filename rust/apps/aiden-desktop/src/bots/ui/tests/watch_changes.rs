//! A Bot's connected-app watches while a change of them is on its way.

use serde_json::{Value, json};

use super::*;
use crate::bots::live::BotUiOutcome;

const EDIT: &str = "bots:connectorWatches:update";

fn list(revision: &str) -> Value {
    json!({
        "supported": true,
        "templates": [],
        "watches": [{
            "id": "w-1", "botId": "bot-ui-test", "name": "Receipts", "prompt": "File receipts",
            "condition": { "kind": "email", "unreadOnly": false }, "everyMinutes": 30, "revision": revision,
            "templateId": "mail_messages", "enabled": true, "state": "waiting",
        }],
    })
}

/// What the runtime answers, at its place among the panel's reads. Those of the panel itself come first.
fn answer(h: &mut Harness<App>, outcomes: Vec<BotUiOutcome>) {
    h.update(|s, tx| {
        for outcome in outcomes {
            s.services.bots.live.report(outcome);
        }
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
}

fn read(asked: u64, revision: &str) -> BotUiOutcome {
    let bot_id = "bot-ui-test".to_owned();
    BotUiOutcome::Panel { bot_id, part: BotPanelPart::Watches, asked, result: Ok(list(revision)) }
}

/// rust-only: `disabled = busy || pending !== null`, `busy` until `reload()` is done
/// (renderer/main/bots/bot-connector-watches.tsx:301-315, :345). A switch pressed right after "Save
/// watch" sent the revision from before the save, and the host refused it.
#[test]
fn a_watch_takes_no_change_until_the_list_is_read_after_the_last_one() {
    let (_dir, app) = test_app();
    let mut h = Harness::mount(
        app,
        |s, cx| rune::col().child(route_view(s, cx, "/bots/bot-ui-test")).children(overlays(s, cx)),
        (1280.0, 2000.0),
        true,
    );
    h.update(|s, _| {
        s.open_bot_route("bot-ui-test");
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "routines".to_owned();
        s.sync();
    });
    h.settle();
    let disabled = |h: &Harness<App>, role: &str, name: &str| {
        let tree = h.tree();
        let node = tree.as_array().into_iter().flatten().find(|node| node["role"] == role && node["name"] == name);
        let node = node.unwrap_or_else(|| panic!("{name} in {tree}"));
        node["states"].as_array().is_some_and(|states| states.iter().any(|state| state == "disabled"))
    };
    let shown = [
        ("switch", "Receipts on"),
        ("button", "Edit watch Receipts"),
        ("button", "Run Receipts now"),
        ("button", "Remove watch Receipts"),
        ("button", "Add watch"),
    ];
    answer(&mut h, vec![read(100, "r1")]);
    for (role, name) in shown {
        assert!(!disabled(&h, role, name), "{name}");
    }

    let bot_id = "bot-ui-test".to_owned();
    let saved = Ok(json!({ "id": "w-1", "revision": "r2" }));
    let change = BotUiOutcome::Change { bot_id, channel: EDIT, part: BotPanelPart::Watches, at: 102, result: saved };
    // The second read began before the change was made.
    answer(&mut h, vec![change, read(101, "r1")]);
    for (role, name) in shown {
        assert!(disabled(&h, role, name), "{name} waits for the list");
    }

    answer(&mut h, vec![read(103, "r2")]);
    for (role, name) in shown {
        assert!(!disabled(&h, role, name), "{name} is back");
    }
    assert_eq!(h.state().bots_ui.connector_watches.watches[0].revision, "r2");

    h.click("cw-switch-w-1");
    h.settle();
    assert!(!h.state().bots_ui.connector_watches.watches[0].enabled);
    assert!(disabled(&h, "switch", "Receipts on"), "until it is saved");
}
