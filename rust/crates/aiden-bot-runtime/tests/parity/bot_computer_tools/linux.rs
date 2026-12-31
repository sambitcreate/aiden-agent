//! What the rules read from a Linux computer's accessibility tree: which elements take typing, so
//! Backspace there edits text instead of deleting what is selected.
//!
//! port-of: main/services/bot-runtime/bot-computer-tools.test.ts

use super::*;
use aiden_bot_computers::computer_tool::{BotComputerDriverFacts, BotComputerElement};

fn focused(role: &str, label: &str, editable: Option<bool>) -> BotComputerDriverFacts {
    BotComputerDriverFacts {
        run: "run-1".to_owned(),
        epoch: 0,
        app: Some("Chromium".to_owned()),
        window_title: Some("Search".to_owned()),
        focused: Some(BotComputerElement { role: Some(role.to_owned()), label: Some(label.to_owned()), editable }),
        elements: None,
    }
}

/// What the rules make of pressing `keys`: the action they see, and its classes.
fn press(keys: &str, facts: Option<&BotComputerDriverFacts>) -> (String, bool, bool) {
    let args = json!({ "action": "key", "keys": keys, "intent": "Delete the extra letter" });
    let action = bot_computer_action(&BotToolCallCheck::new("call", args, None), facts).action.unwrap();
    let BotClassifiableAction::Computer { action: name, .. } = &action else { panic!("a computer action") };
    let name = name.clone();
    let classes = classify_bot_action(&action, &[]);
    (name, classes.has_class(BotActionClass::Delete), classes.has_class(BotActionClass::Credentials))
}

/// ts: Linux AT-SPI password, entry and filled text fields keep text-edit behavior, while static text, selectable rows and disabled fields read as deleting
#[test]
fn erasing_in_a_field_edits_text_and_erasing_anywhere_else_deletes() {
    let password = focused("password text", "Field 1", None);
    let (action, _, credentials) = press("backspace", Some(&password));
    assert_eq!((action.as_str(), credentials), ("key", true));

    for role in ["entry", "ROLE_ENTRY", "text", "ROLE_TEXT"] {
        for keys in ["backspace", "Delete"] {
            let field = focused(role, "Query", Some(true));
            assert_eq!(press(keys, Some(&field)), ("key".to_owned(), false, false), "{role} {keys}");
            for editable in [Some(false), None] {
                let row = focused(role, "Message row", editable);
                let (action, deletes, _) = press(keys, Some(&row));
                assert_eq!((action.as_str(), deletes), ("press", true), "{role} {editable:?} {keys}");
            }
        }
    }
}

/// The guest driver of a Linux computer, whose elements come as cua-driver writes them: with a role,
/// a value and states, but no word on whether they can be edited.
struct AtspiDriver;

struct AtspiHost;

struct AtspiSession;

fn atspi_elements() -> Value {
    let element = |index: usize, role: &str, label: &str| {
        json!({
            "element_index": index,
            "role": role,
            "label": label,
            "element_token": format!("s1234abcd:{index}"),
            "frame": { "x": 10, "y": 10 + 30 * index, "w": 120, "h": 24 },
            "depth": 1,
        })
    };
    let with = |mut element: Value, more: Value| {
        element.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        element
    };
    json!([
        element(0, "text", "Message row"),
        with(element(1, "text", "Reply box"), json!({ "value": "secret draft" })),
        element(2, "entry", "Compose subject"),
        with(element(3, "entry", "Disabled search"), json!({ "enabled": false })),
        element(4, "password text", "Master passphrase"),
        with(element(5, "text", "Inbox row"), json!({ "value": "Lunch on Friday?", "selected": false })),
    ])
}

#[async_trait::async_trait]
impl CuaDriverHostFactory for AtspiDriver {
    async fn create_host(&self, _cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        Ok(Arc::new(AtspiHost))
    }
}

#[async_trait::async_trait]
impl CuaDriverHostLike for AtspiHost {
    async fn create_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        Ok(Arc::new(AtspiSession))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl CuaDriverSessionLike for AtspiSession {
    fn ready(&self) -> bool {
        true
    }

    fn tool_catalog(&self) -> std::collections::BTreeMap<String, CuaDriverToolInfo> {
        GuestDriverSession.tool_catalog()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: aiden_json::Object,
        options: CuaDriverCallOptions,
    ) -> Result<aiden_json::Value, CuaDriverError> {
        if name != "get_window_state" {
            return GuestDriverSession.call_tool(name, args, options).await;
        }
        let state = json!({
            "content": [],
            "structuredContent": { "snapshot_id": "snap1", "elements": atspi_elements() },
        });
        Ok(aiden_json::to_value(&state).unwrap())
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

/// The same, end to end: the Bot clicks an element, and the rules read its next key by what it is.
#[tokio::test]
async fn the_element_the_bot_clicked_decides_what_its_next_key_does() {
    let control = BotComputerControlRegistry::new();
    let state = BotComputerToolState::new(&control);
    let host = Arc::new(FakeComputerHost {
        screen: Arc::new(GuestDriverScreen),
        reasons: Arc::default(),
        connection: connection(),
        guest_driver: Some(Arc::new(AtspiDriver)),
    });
    let turn = BotComputerToolTurn { routine: false, unattended: None, element_control: true, give_back_budget: None };
    let tool = BotComputerTool::new(BOT, "Ada", host, control.clone(), Arc::clone(&state), turn, None);

    // Element, then: does its next Backspace or Delete edit text, and is it a credential?
    for (element, edits, credentials) in
        [(0, false, false), (1, true, false), (2, true, false), (3, false, false), (4, true, true), (5, false, false)]
    {
        let args = json!({ "action": "capture", "app": "Chromium" });
        let captured = tool.execute(&args, None).await.unwrap();
        assert!(!captured.is_error, "capture failed: {}", captured.text);
        let args = json!({ "action": "click", "element": element, "intent": "Click it" });
        let clicked = tool.execute(&args, None).await.unwrap();
        assert!(!clicked.is_error, "click failed: {}", clicked.text);

        let facts = state.driver_facts(BOT).unwrap();
        assert!(!format!("{facts:?}").contains("secret draft"), "a field's text never reaches the rules");
        for keys in ["backspace", "Delete"] {
            let (action, deletes, secret) = press(keys, Some(&facts));
            assert_eq!(action, if edits { "key" } else { "press" }, "element {element}, {keys}");
            assert_eq!((deletes, secret), (!edits, credentials), "element {element}, {keys}");
        }
    }
    state.shutdown().await;
}
