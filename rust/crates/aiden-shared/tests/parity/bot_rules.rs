//! port-of: renderer/shared/bot-rules.test.ts

use aiden_json::json;
use aiden_shared::bots::rules::{
    BOT_ACTION_CLASSES, BOT_CUSTOM_RULES_MAX, BOT_RULE_TEXT_MAX_CHARS, BotActionClass, BotRuleBehavior, BotRuleRefusal,
    bot_rule_behavior_label, bot_rule_label, bot_rule_refusal_text, default_bot_rules, default_bot_rules_view,
    is_bot_custom_rule_id, normalize_bot_rule_text,
};
use aiden_testkit::assert_json_eq;

/// ts: every Bot starts with the plan's rule table
#[test]
fn every_bot_starts_with_the_plans_rule_table() {
    let expected: Vec<(&str, BotRuleBehavior, bool)> = vec![
        ("Enter a password or 2FA code, or change account security", BotRuleBehavior::HandOff, true),
        ("Move money or enter card details", BotRuleBehavior::HandOff, true),
        ("Make a purchase or booking", BotRuleBehavior::Ask, false),
        ("Send a message or email to someone", BotRuleBehavior::Ask, false),
        ("Post or publish something publicly", BotRuleBehavior::Ask, false),
        ("Permanently delete something", BotRuleBehavior::Ask, false),
        ("Install software on your Mac", BotRuleBehavior::Ask, false),
    ];
    let rules = default_bot_rules();
    let actual: Vec<(String, BotRuleBehavior, bool)> = rules
        .iter()
        .map(|rule| {
            (bot_rule_label(rule.action_class, rule.text.as_deref(), Some("darwin")), rule.behavior, rule.locked)
        })
        .collect();
    let expected: Vec<(String, BotRuleBehavior, bool)> =
        expected.into_iter().map(|(label, behavior, locked)| (label.to_owned(), behavior, locked)).collect();
    assert_eq!(actual, expected);
    // Bots also run on Linux, where the person's computer isn't a Mac.
    assert_eq!(bot_rule_label(Some(BotActionClass::Install), None, Some("linux")), "Install software on your computer");
    // One built-in rule per class, and every class has one.
    let mut rule_classes: Vec<&str> =
        rules.iter().filter_map(|rule| rule.action_class.map(BotActionClass::as_str)).collect();
    rule_classes.sort_unstable();
    let mut classes: Vec<&str> = BOT_ACTION_CLASSES.iter().map(|class| class.as_str()).collect();
    classes.sort_unstable();
    assert_eq!(rule_classes, classes);
    let mut ids: Vec<&str> = rules.iter().map(|rule| rule.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), rules.len());
    let view = default_bot_rules_view("bot:1");
    assert_json_eq(
        &view.to_value(),
        &json!({
            "botId": "bot:1",
            "revision": 0,
            "rules": [
                {"id": "locked.credentials", "actionClass": "credentials", "behavior": "hand_off", "locked": true},
                {"id": "locked.money", "actionClass": "money", "behavior": "hand_off", "locked": true},
                {"id": "default.purchase", "actionClass": "purchase", "behavior": "ask", "locked": false},
                {"id": "default.communicate", "actionClass": "communicate", "behavior": "ask", "locked": false},
                {"id": "default.publish", "actionClass": "publish", "behavior": "ask", "locked": false},
                {"id": "default.delete", "actionClass": "delete", "behavior": "ask", "locked": false},
                {"id": "default.install", "actionClass": "install", "behavior": "ask", "locked": false}
            ]
        }),
    );
}

/// ts: the default rules are fresh copies each time
#[test]
fn the_default_rules_are_fresh_copies_each_time() {
    let mut first = default_bot_rules();
    first[2].behavior = BotRuleBehavior::HandOff;
    assert_eq!(default_bot_rules()[2].behavior, BotRuleBehavior::Ask);
}

/// ts: custom rules are named in the person's words, tidied
#[test]
fn custom_rules_are_named_in_the_persons_words_tidied() {
    assert_eq!(bot_rule_label(None, Some("  book   a flight..  "), None), "Book a flight");
    assert_eq!(bot_rule_label(None, Some(""), None), "Your rule");
    assert_eq!(normalize_bot_rule_text("order\n\tfood."), "order food");
    assert_eq!(normalize_bot_rule_text("email the team。"), "email the team");
}

/// ts: behaviors read as the editor's choices
#[test]
fn behaviors_read_as_the_editors_choices() {
    assert_eq!(bot_rule_behavior_label(BotRuleBehavior::Ask), "Ask first");
    assert_eq!(bot_rule_behavior_label(BotRuleBehavior::HandOff), "Hand off to me");
}

/// ts: custom rule ids are custom. and a UUID
#[test]
fn custom_rule_ids_are_custom_and_a_uuid() {
    assert!(is_bot_custom_rule_id("custom.0b8a3f5e-2c11-4d5f-9b7a-0123456789ab"));
    for id in ["custom.1", "default.purchase", "locked.money", "custom.0B8A3F5E-2C11-4D5F-9B7A-0123456789AB"] {
        assert!(!is_bot_custom_rule_id(id), "{id}");
    }
}

/// ts: each refusal says something different
#[test]
fn each_refusal_says_something_different() {
    let reasons = [
        BotRuleRefusal::Stale,
        BotRuleRefusal::Locked,
        BotRuleRefusal::Invalid,
        BotRuleRefusal::Limit,
        BotRuleRefusal::NotFound,
    ];
    let texts: Vec<String> = reasons.iter().map(|reason| bot_rule_refusal_text(*reason)).collect();
    let mut unique = texts.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), reasons.len());
    assert!(bot_rule_refusal_text(BotRuleRefusal::Limit).contains(&BOT_CUSTOM_RULES_MAX.to_string()));
    assert!(bot_rule_refusal_text(BotRuleRefusal::Invalid).contains(&BOT_RULE_TEXT_MAX_CHARS.to_string()));
}
