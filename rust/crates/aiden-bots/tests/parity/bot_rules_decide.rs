//! port-of: main/services/bot-rules/decide.test.ts

use aiden_bots::rules::classify::{BotActionClassification, classify_bot_action};
use aiden_bots::rules::decide::{bot_baseline_of, decide_bot_rule};
use aiden_bots::rules::types::{
    BOT_CHANGEABLE_ACTION_CLASSES, BotActionClass, BotBaseline, BotRule, BotRuleBehavior, BotRuled, bot_default_rules,
    bot_locked_rules, bot_ruled_rank,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Corpus {
    #[allow(dead_code)]
    version: i64,
    rows: Vec<CorpusRow>,
}

#[derive(Debug, Deserialize)]
struct CorpusRow {
    id: String,
    action: aiden_bots::rules::classify::BotClassifiableAction,
    #[serde(default, rename = "customRules")]
    custom_rules: Option<Vec<BotRule>>,
}

fn corpus() -> Corpus {
    serde_json::from_str(include_str!("../fixtures/bot-rules-actions.json")).expect("fixture parses")
}

fn rank(ruled: BotRuled) -> u8 {
    bot_ruled_rank(ruled)
}

fn baseline_ruled(baseline: BotBaseline) -> BotRuled {
    match baseline {
        BotBaseline::Allowed => BotRuled::Allowed,
        BotBaseline::Ask => BotRuled::Ask,
    }
}

fn classification(classes: &[BotActionClass], custom_rule_ids: &[&str]) -> BotActionClassification {
    BotActionClassification::new(classes.to_vec(), custom_rule_ids.iter().map(|id| (*id).to_owned()).collect())
}

/// Every combination of the five changeable built-in rules: absent, Ask first or Hand off.
fn built_in_combinations() -> Vec<Vec<BotRule>> {
    const STATES: [Option<BotRuleBehavior>; 3] = [None, Some(BotRuleBehavior::Ask), Some(BotRuleBehavior::HandOff)];
    let total = STATES.len().pow(BOT_CHANGEABLE_ACTION_CLASSES.len() as u32);
    let mut combinations = Vec::with_capacity(total);
    for index in 0..total {
        let mut rest = index;
        let mut rules = Vec::new();
        for action_class in BOT_CHANGEABLE_ACTION_CLASSES {
            let state = STATES[rest % STATES.len()];
            rest /= STATES.len();
            if let Some(behavior) = state {
                rules.push(BotRule {
                    id: format!("default.{}", action_class.as_str()),
                    action_class: Some(action_class),
                    text: None,
                    behavior,
                    locked: false,
                });
            }
        }
        combinations.push(rules);
    }
    combinations
}

/// ts: rules only tighten: every baseline, every built-in combination, custom on and off, every corpus row
#[test]
fn rules_only_tighten_every_baseline_every_built_in_combination_custom_on_and_off_every_corpus_row() {
    let corpus = corpus();
    let classified: Vec<(String, Vec<BotRule>, BotActionClassification)> = corpus
        .rows
        .iter()
        .map(|row| {
            let custom_rules = row.custom_rules.clone().unwrap_or_default();
            let classification = classify_bot_action(&row.action, &custom_rules);
            (row.id.clone(), custom_rules, classification)
        })
        .collect();
    let mut checked = 0usize;
    for built_ins in built_in_combinations() {
        for custom_on in [false, true] {
            for (id, custom_rules, classification) in &classified {
                let mut rules = bot_locked_rules();
                rules.extend(built_ins.iter().cloned());
                if custom_on {
                    rules.extend(custom_rules.iter().cloned());
                }
                let matching: Vec<BotRule> = rules
                    .iter()
                    .filter(|rule| match rule.action_class {
                        Some(action_class) => classification.has_class(action_class),
                        None => classification.has_custom_rule(&rule.id),
                    })
                    .cloned()
                    .collect();
                for baseline in [BotBaseline::Allowed, BotBaseline::Ask] {
                    let decision = decide_bot_rule(baseline, &rules, classification);
                    checked += 1;
                    let where_ = format!("{id} baseline {} custom {custom_on}", baseline_ruled(baseline).as_str());
                    assert!(
                        rank(decision.ruled) >= rank(baseline_ruled(baseline)),
                        "{where_}: {} is looser than {}",
                        decision.ruled.as_str(),
                        baseline_ruled(baseline).as_str()
                    );
                    if matching.is_empty() {
                        assert_eq!(decision.ruled, baseline_ruled(baseline), "{where_}");
                        assert!(decision.rule.is_none(), "{where_}");
                        continue;
                    }
                    // The decision names a rule that really matched this call.
                    let rule = decision.rule.as_ref().expect("a matching rule names itself");
                    assert!(matching.iter().any(|entry| entry.id == rule.id), "{where_}");
                    // Hand off wins over Ask first whenever any matching rule hands off.
                    if matching.iter().any(|entry| entry.behavior == BotRuleBehavior::HandOff) {
                        assert_eq!(decision.ruled, BotRuled::HandOff, "{where_}");
                        assert_eq!(rule.behavior, BotRuleBehavior::HandOff, "{where_}");
                    } else {
                        assert_eq!(decision.ruled, BotRuled::Ask, "{where_}");
                    }
                    if classification.has_class(BotActionClass::Credentials)
                        || classification.has_class(BotActionClass::Money)
                    {
                        assert_eq!(decision.ruled, BotRuled::HandOff, "{where_}: a locked class must hand off");
                        assert!(rule.locked, "{where_}: the locked rule wins the tie");
                    }
                }
            }
        }
    }
    assert_eq!(checked, 3usize.pow(5) * 2 * 2 * corpus.rows.len());
}

/// ts: locked rules hand off even when the caller's list drops or weakens them
#[test]
fn locked_rules_hand_off_even_when_the_callers_list_drops_or_weakens_them() {
    let card = classification(&[BotActionClass::Money], &[]);
    assert_eq!(decide_bot_rule(BotBaseline::Allowed, &[], &card).ruled, BotRuled::HandOff);
    let weakened: Vec<BotRule> = vec![BotRule {
        id: "locked.money".to_owned(),
        action_class: Some(BotActionClass::Money),
        text: None,
        behavior: BotRuleBehavior::Ask,
        locked: true,
    }];
    let decision = decide_bot_rule(BotBaseline::Ask, &weakened, &card);
    assert_eq!(decision.ruled, BotRuled::HandOff);
    assert_eq!(decision.rule.as_ref().map(|rule| rule.id.as_str()), Some("locked.money"));
}

/// ts: ties go to the locked rule, then the built-in rule, then the person's own
#[test]
fn ties_go_to_the_locked_rule_then_the_built_in_rule_then_the_persons_own() {
    let purchase_and_custom = classification(&[BotActionClass::Purchase], &["custom.a"]);
    let rules: Vec<BotRule> = vec![
        BotRule {
            id: "custom.a".to_owned(),
            action_class: None,
            text: Some("book a table".to_owned()),
            behavior: BotRuleBehavior::HandOff,
            locked: false,
        },
        BotRule {
            id: "default.purchase".to_owned(),
            action_class: Some(BotActionClass::Purchase),
            text: None,
            behavior: BotRuleBehavior::HandOff,
            locked: false,
        },
    ];
    assert_eq!(
        decide_bot_rule(BotBaseline::Allowed, &rules, &purchase_and_custom).rule.map(|rule| rule.id),
        Some("default.purchase".to_owned())
    );
    let mut ask_only: Vec<BotRule> = vec![BotRule {
        id: "custom.a".to_owned(),
        action_class: None,
        text: Some("book a table".to_owned()),
        behavior: BotRuleBehavior::Ask,
        locked: false,
    }];
    ask_only.extend(bot_default_rules());
    assert_eq!(
        decide_bot_rule(BotBaseline::Ask, &ask_only, &purchase_and_custom).rule.map(|rule| rule.id),
        Some("default.purchase".to_owned())
    );
    // A stricter custom rule beats a looser built-in one.
    let mut stricter_custom: Vec<BotRule> = vec![rules[0].clone()];
    stricter_custom.extend(bot_default_rules());
    assert_eq!(
        decide_bot_rule(BotBaseline::Allowed, &stricter_custom, &purchase_and_custom).rule.map(|rule| rule.id),
        Some("custom.a".to_owned())
    );
}

/// ts: a rule-made ask on an already approved call names the rule
#[test]
fn a_rule_made_ask_on_an_already_approved_call_names_the_rule() {
    let decision =
        decide_bot_rule(BotBaseline::Ask, &bot_default_rules(), &classification(&[BotActionClass::Communicate], &[]));
    assert_eq!(decision.ruled, BotRuled::Ask);
    assert_eq!(decision.rule.map(|rule| rule.id), Some("default.communicate".to_owned()));
}

/// ts: the baseline is today's approval decision
#[test]
fn the_baseline_is_todays_approval_decision() {
    assert_eq!(bot_baseline_of(None), BotBaseline::Allowed);
    assert_eq!(bot_baseline_of(Some(&serde_json::Value::Null)), BotBaseline::Allowed);
    assert_eq!(bot_baseline_of(Some(&serde_json::json!({ "summary": "Send email" }))), BotBaseline::Ask);
}

/// ts: all matching asks are exposed without changing the displayed winner
#[test]
fn all_matching_asks_are_exposed_without_changing_the_displayed_winner() {
    let custom = BotRule {
        id: "custom.travel".to_owned(),
        action_class: None,
        text: Some("book a table".to_owned()),
        behavior: BotRuleBehavior::Ask,
        locked: false,
    };
    let mut rules = vec![custom.clone()];
    rules.extend(bot_default_rules());
    let decision = decide_bot_rule(
        BotBaseline::Ask,
        &rules,
        &classification(&[BotActionClass::Purchase, BotActionClass::Communicate], &[custom.id.as_str()]),
    );
    assert_eq!(decision.rule.as_ref().map(|rule| rule.id.as_str()), Some("default.purchase"));
    let mut asks: Vec<String> = decision.all_matching_ask.iter().map(|rule| rule.id.clone()).collect();
    asks.sort();
    assert_eq!(asks, vec!["custom.travel".to_owned(), "default.communicate".to_owned(), "default.purchase".to_owned()]);
    let locked = decide_bot_rule(
        BotBaseline::Ask,
        std::slice::from_ref(&custom),
        &classification(&[BotActionClass::Money], &[custom.id.as_str()]),
    );
    assert_eq!(locked.rule.as_ref().map(|rule| rule.id.as_str()), Some("locked.money"));
    assert_eq!(locked.all_matching_ask.iter().map(|rule| rule.id.clone()).collect::<Vec<_>>(), vec![custom.id.clone()]);
}

/// ts: only a hand-off Aiden's money rule alone makes is a spending hand-off, which Never ask may go ahead with
#[test]
fn only_a_hand_off_aidens_money_rule_alone_makes_is_a_spending_hand_off_which_never_ask_may_go_ahead_with() {
    use aiden_bots::rules::classify::{BotClassifiableAction, BrowserField};

    let defaults = bot_default_rules();
    // A card number typed on a checkout page, and a form posting to a payment provider.
    let card = classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_type".to_owned(),
            url: Some("https://shop.example/checkout".to_owned()),
            locator: None,
            selector: None,
            key: None,
            field: Some(BrowserField { autocomplete: Some("cc-number".to_owned()), ..BrowserField::default() }),
        },
        &defaults,
    );
    let payment_form = classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_click".to_owned(),
            url: Some("https://shop.example/checkout".to_owned()),
            locator: Some("Continue".to_owned()),
            selector: None,
            key: None,
            field: Some(BrowserField {
                form_action_host: Some("checkout.stripe.com".to_owned()),
                ..BrowserField::default()
            }),
        },
        &defaults,
    );
    for (name, classified) in [("card field", card), ("payment-provider form", payment_form)] {
        let decided = decide_bot_rule(BotBaseline::Ask, &defaults, &classified);
        assert_eq!(decided.ruled, BotRuled::HandOff, "{name}");
        assert!(decided.spending_only, "{name}");
    }

    // A password field is the locked password rule's: never spending.
    let password = classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_type".to_owned(),
            url: Some("https://bank.example/login".to_owned()),
            locator: None,
            selector: None,
            key: None,
            field: Some(BrowserField { input_type: Some("password".to_owned()), ..BrowserField::default() }),
        },
        &defaults,
    );
    assert!(!decide_bot_rule(BotBaseline::Ask, &defaults, &password).spending_only);
    assert!(
        !decide_bot_rule(
            BotBaseline::Ask,
            &defaults,
            &classification(&[BotActionClass::Money, BotActionClass::Credentials], &[])
        )
        .spending_only
    );

    // A purchase the person switched to Hand off to me stays theirs.
    let purchase_hand_off: Vec<BotRule> = defaults
        .iter()
        .map(|rule| {
            if rule.action_class == Some(BotActionClass::Purchase) {
                BotRule { behavior: BotRuleBehavior::HandOff, ..rule.clone() }
            } else {
                rule.clone()
            }
        })
        .collect();
    assert!(
        !decide_bot_rule(
            BotBaseline::Ask,
            &purchase_hand_off,
            &classification(&[BotActionClass::Money, BotActionClass::Purchase], &[])
        )
        .spending_only
    );
    assert!(
        decide_bot_rule(
            BotBaseline::Ask,
            &defaults,
            &classification(&[BotActionClass::Money, BotActionClass::Purchase], &[])
        )
        .spending_only
    );

    // So does a rule the person wrote that also hands this off, even though the locked rule names the card.
    let mine = BotRule {
        id: "custom.00000000-0000-4000-8000-000000000001".to_owned(),
        action_class: None,
        text: Some("pay rent".to_owned()),
        behavior: BotRuleBehavior::HandOff,
        locked: false,
    };
    let mut with_mine = defaults.clone();
    with_mine.push(mine.clone());
    let both =
        decide_bot_rule(BotBaseline::Ask, &with_mine, &classification(&[BotActionClass::Money], &[mine.id.as_str()]));
    assert_eq!(both.ruled, BotRuled::HandOff);
    assert!(!both.spending_only);

    // A purchase alone only asks: nothing to hand off.
    assert!(
        !decide_bot_rule(BotBaseline::Ask, &defaults, &classification(&[BotActionClass::Purchase], &[])).spending_only
    );
}
