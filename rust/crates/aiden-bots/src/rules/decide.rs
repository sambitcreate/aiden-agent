//! What a Bot's rules make of one classified call: `main/services/bot-rules/decide.ts`.
//!
//! `ruled = max(baseline, strictest matching rule)`, allowed < ask < hand_off. Rules only
//! tighten: the baseline is today's approval decision and no rule can lower it. The locked
//! rules always come from code here, so a caller that dropped or weakened them still hands
//! credentials and money off.

use super::classify::BotActionClassification;
use super::types::{BotBaseline, BotRule, BotRuled, bot_locked_rules, bot_ruled_rank};

/// Today's decision for a call: it asks when it already has an approval.
pub fn bot_baseline_of(approval: Option<&serde_json::Value>) -> BotBaseline {
    match approval {
        None | Some(serde_json::Value::Null) => BotBaseline::Allowed,
        Some(_) => BotBaseline::Ask,
    }
}

/// Ties between equally strict rules go to the locked rule, then built-in, then custom.
fn tier_of(rule: &BotRule) -> u8 {
    if rule.locked {
        0
    } else if rule.action_class.is_none() {
        2
    } else {
        1
    }
}

fn matches(rule: &BotRule, classification: &BotActionClassification) -> bool {
    match rule.action_class {
        Some(action_class) => classification.has_class(action_class),
        None => classification.has_custom_rule(&rule.id),
    }
}

/// Aiden's own spending rule: the locked money rule.
fn is_built_in_spending(rule: &BotRule) -> bool {
    rule.locked && rule.action_class == Some(super::types::BotActionClass::Money)
}

/// The call's outcome and the rule that decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRuleDecision {
    /// The outcome for this call.
    pub ruled: BotRuled,
    /// The strictest matching rule, when any rule matched.
    pub rule: Option<BotRule>,
    /// Every matching rule whose behavior is Ask first.
    pub all_matching_ask: Vec<BotRule>,
    /// The call is handed off, and only by Aiden's own money rule.
    pub spending_only: bool,
}

/// The call's outcome and the rule that decided it.
pub fn decide_bot_rule(
    baseline: BotBaseline,
    rules: &[BotRule],
    classification: &BotActionClassification,
) -> BotRuleDecision {
    let mut effective: Vec<BotRule> = bot_locked_rules();
    effective.extend(rules.iter().filter(|rule| !rule.locked).cloned());
    let mut all_matching_ask: Vec<BotRule> = Vec::new();
    let mut strictest: Option<BotRule> = None;
    let mut spending_hand_off = false;
    let mut other_hand_off = false;
    for rule in &effective {
        if !matches(rule, classification) {
            continue;
        }
        if rule.behavior == super::types::BotRuleBehavior::Ask {
            all_matching_ask.push(rule.clone());
        } else if is_built_in_spending(rule) {
            spending_hand_off = true;
        } else {
            other_hand_off = true;
        }
        let replace = match &strictest {
            None => true,
            Some(current) => {
                let rank = bot_ruled_rank(behavior_as_ruled(rule.behavior));
                let current_rank = bot_ruled_rank(behavior_as_ruled(current.behavior));
                rank > current_rank || (rank == current_rank && tier_of(rule) < tier_of(current))
            }
        };
        if replace {
            strictest = Some(rule.clone());
        }
    }
    let Some(strictest) = strictest else {
        return BotRuleDecision { ruled: baseline_ruled(baseline), rule: None, all_matching_ask, spending_only: false };
    };
    let strictest_ruled = behavior_as_ruled(strictest.behavior);
    let ruled = if bot_ruled_rank(strictest_ruled) > bot_ruled_rank(baseline_ruled(baseline)) {
        strictest_ruled
    } else {
        baseline_ruled(baseline)
    };
    let spending_only = ruled == BotRuled::HandOff && spending_hand_off && !other_hand_off;
    BotRuleDecision { ruled, rule: Some(strictest), all_matching_ask, spending_only }
}

fn behavior_as_ruled(behavior: super::types::BotRuleBehavior) -> BotRuled {
    match behavior {
        super::types::BotRuleBehavior::Ask => BotRuled::Ask,
        super::types::BotRuleBehavior::HandOff => BotRuled::HandOff,
    }
}

fn baseline_ruled(baseline: BotBaseline) -> BotRuled {
    match baseline {
        BotBaseline::Allowed => BotRuled::Allowed,
        BotBaseline::Ask => BotRuled::Ask,
    }
}
