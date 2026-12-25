//! What a `computer` call does, for the Bot rules (`main/services/bot-runtime/bot-computer-approval.ts`).

use aiden_bot_computers::computer_tool::{
    BOT_COMPUTER_MUTATING_ACTIONS, BotComputerDriverFacts, bot_computer_chord_edits_text, bot_computer_chord_erases,
    bot_computer_intent_of, is_bot_computer_action,
};
use aiden_bots::rules::classify::{BotClassifiableAction, BotUiElement};
use serde_json::Value;

use crate::tools::{BotLiveApproval, BotToolCallCheck};

const ELEMENT_CLICKS: [&str; 3] = ["click", "double_click", "right_click"];
const TEXT_ENTRY_ROLES: [&str; 7] =
    ["textfield", "textarea", "searchfield", "combobox", "textbox", "searchbox", "passwordtext"];

fn takes_text(element: Option<&aiden_bot_computers::computer_tool::BotComputerElement>) -> bool {
    // A computer that says whether an element can be edited knows better than its role does.
    if let Some(editable) = element.and_then(|element| element.editable) {
        return editable;
    }
    let role: String = element
        .and_then(|element| element.role.as_deref())
        .unwrap_or("")
        .to_lowercase()
        .chars()
        .filter(|character| character.is_ascii_alphabetic())
        .collect();
    TEXT_ENTRY_ROLES.iter().any(|kind| role.contains(kind))
}

fn edits_text(keys: &str, facts: Option<&BotComputerDriverFacts>) -> bool {
    if !bot_computer_chord_edits_text(keys) {
        return false;
    }
    !bot_computer_chord_erases(keys) || takes_text(facts.and_then(|facts| facts.focused.as_ref()))
}

fn element_facts(
    action: &str,
    args: &serde_json::Map<String, Value>,
    facts: Option<&BotComputerDriverFacts>,
) -> (Option<String>, Option<String>, Option<BotUiElement>) {
    let Some(facts) = facts else { return (None, None, None) };
    let element = if ELEMENT_CLICKS.contains(&action) {
        args.get("element")
            .and_then(Value::as_f64)
            .filter(|number| number.fract() == 0.0 && *number >= 0.0)
            .and_then(|number| facts.elements.as_ref().and_then(|elements| elements.get(&(number as u32))))
    } else if action == "type" || action == "key" {
        facts.focused.as_ref()
    } else {
        None
    };
    let Some(element) = element else { return (None, None, None) };
    if element.role.is_none() && element.label.is_none() {
        return (None, None, None);
    }
    (
        facts.app.clone(),
        facts.window_title.clone(),
        Some(BotUiElement { role: element.role.clone(), label: element.label.clone() }),
    )
}

/// `botComputerAction`.
pub fn bot_computer_action(call: &BotToolCallCheck, facts: Option<&BotComputerDriverFacts>) -> BotLiveApproval {
    let empty = serde_json::Map::new();
    let args = call.args.as_object().unwrap_or(&empty);
    let Some(action) = args.get("action").and_then(Value::as_str) else {
        return BotLiveApproval { approval: None, ..Default::default() };
    };
    if !is_bot_computer_action(action) || !BOT_COMPUTER_MUTATING_ACTIONS.contains(&action) {
        return BotLiveApproval { approval: None, ..Default::default() };
    }
    let Some(intent) = bot_computer_intent_of(&call.args) else {
        return BotLiveApproval { approval: None, ..Default::default() };
    };
    let classified = if action == "key"
        && let Some(keys) = args.get("keys").and_then(Value::as_str)
        && !edits_text(keys, facts)
    {
        "press"
    } else {
        action
    };
    let (app, window_title, element) = element_facts(action, args, facts);
    BotLiveApproval {
        approval: None,
        action: Some(BotClassifiableAction::Computer {
            action: classified.to_owned(),
            intent: Some(intent.clone()),
            app,
            window_title,
            element,
        }),
        open: None,
        browser_target: None,
        summary: Some(intent),
        explicit_only: false,
    }
}
