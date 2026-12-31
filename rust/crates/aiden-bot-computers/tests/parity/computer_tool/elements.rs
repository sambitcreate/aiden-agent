//! From `main/services/bot-computers/computer-elements.test.ts` (new in main #946; the ledger gets its
//! row when that file is in this tree).
//! The numbered elements a capture with `app` lists.
//!
//! port-of: main/services/bot-computers/computer-elements.test.ts

use aiden_bot_computers::computer_tool::{BotComputerElement, parse_bot_computer_element_capture};
use serde_json::json;

/// ts: parseBotComputerElementCapture derives editability from the fields cua-driver 0.84.1 emits, without keeping value
#[test]
fn editability_comes_from_the_fields_cua_driver_emits_and_the_value_is_never_kept() {
    // Per row: what the driver wrote for a Linux AT-SPI element, and whether it takes typed text.
    let rows = [
        // An empty entry is still a text field.
        (json!({"role": "entry", "label": "Search"}), Some(true)),
        (json!({"role": "entry", "label": "Address", "value": "https://example.com", "enabled": true}), Some(true)),
        (json!({"role": "entry", "label": "Disabled entry", "enabled": false}), Some(false)),
        (json!({"role": "entry", "label": "Selectable entry", "selected": true}), Some(false)),
        // Text that holds text of its own.
        (json!({"role": "text", "label": "Composer", "value": "secret draft"}), Some(true)),
        (json!({"role": "ROLE_TEXT", "label": "Notes", "value": "note body"}), Some(true)),
        // Static text stays unknown, and a selectable row is not a field.
        (json!({"role": "text", "label": "Read-only label"}), None),
        (json!({"role": "text", "label": "Message row", "value": "row text", "selected": false}), Some(false)),
        (json!({"role": "push button", "label": "Save", "actions": ["click"]}), None),
        (json!({"role": "AXTextField", "label": "URL", "enabled": false}), Some(false)),
        (json!({"role": "entry", "label": "Driver says read-only", "editable": false}), Some(false)),
        // A number the control holds proves nothing: it is written editable or not.
        (json!({"role": "text", "label": "Volume readout", "value": "3.0"}), None),
        (json!({"role": "ROLE_TEXT", "label": "Progress", "value": "-1.5e-7"}), None),
        (json!({"role": "text", "label": "Gauge", "value": "NaN"}), None),
    ];
    let mut elements = Vec::new();
    for (index, (row, _)) in rows.iter().enumerate() {
        let mut row = row.clone();
        row["element_index"] = json!(index);
        row["depth"] = json!(2);
        elements.push(row);
    }
    let payload = json!({"target": {"app": "Files", "title": "Home"}, "elements": elements}).to_string();
    let parsed = parse_bot_computer_element_capture(&[payload]);

    assert_eq!(parsed.app.as_deref(), Some("Files"));
    assert_eq!(parsed.window_title.as_deref(), Some("Home"));
    assert_eq!(parsed.elements.len(), rows.len());
    for (index, (row, editable)) in rows.iter().enumerate() {
        let text = |key: &str| row[key].as_str().map(str::to_owned);
        assert_eq!(
            parsed.elements[&(index as u32)],
            BotComputerElement { role: text("role"), label: text("label"), editable: *editable },
            "{row}"
        );
    }
    let kept = format!("{parsed:?}");
    for value in ["example.com", "secret draft", "note body", "row text"] {
        assert!(!kept.contains(value), "{value} was kept");
    }
}
