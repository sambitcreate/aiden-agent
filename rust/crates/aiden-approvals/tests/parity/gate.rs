//! port-of: main/services/approval-gate/gate.test.ts
//!
//! The gate's step order: where two steps disagree, the earlier one wins.

use aiden_json::{Value, json};

use crate::support::{gate, merge};

fn workspace_ask() -> Value {
    json!({ "surface": "workspace", "access": "ask" })
}
fn workspace_full() -> Value {
    json!({ "surface": "workspace", "access": "full" })
}
fn bot() -> Value {
    json!({ "surface": "bot", "access": "ask" })
}
fn run() -> Value {
    json!({ "toolName": "run_command", "consequential": true })
}

/// ts: a hook's deny wins over every later step
#[test]
fn a_hooks_deny_wins_over_every_later_step() {
    for action in [
        run(),
        merge(&run(), &json!({ "explicitOnly": true })),
        merge(&run(), &json!({ "granted": true })),
        json!({ "toolName": "remember_fact", "delegate": "memory" }),
        json!({ "toolName": "send", "rule": { "behavior": "hand_off", "locked": true } }),
    ] {
        assert_eq!(
            gate(&merge(&workspace_full(), &json!({ "hook": "deny" })), &action),
            json!({ "outcome": "block", "step": "block", "reason": "hook" })
        );
    }
}

/// ts: a decline earlier in the run is not asked again
#[test]
fn a_decline_earlier_in_the_run_is_not_asked_again() {
    assert_eq!(
        gate(&workspace_ask(), &merge(&run(), &json!({ "mac": true, "declinedInRun": true }))),
        json!({ "outcome": "block", "step": "block", "reason": "declined" })
    );
}

/// ts: hand-off rules beat explicit-only cards and pre-approvals
#[test]
fn hand_off_rules_beat_explicit_only_cards_and_pre_approvals() {
    let hand_off = json!({ "toolName": "pay", "consequential": true, "explicitOnly": true, "rule": { "behavior": "hand_off", "locked": true } });
    assert_eq!(gate(&bot(), &hand_off), json!({ "outcome": "hand-off", "step": "money" }));
    assert_eq!(
        gate(&merge(&bot(), &json!({ "attendance": "routine", "routineGoAhead": true })), &hand_off),
        json!({ "outcome": "block", "step": "money", "reason": "needs-person" })
    );
}

/// ts: explicit-only tools ask once even with Full access or a hook's allow
#[test]
fn explicit_only_tools_ask_once_even_with_full_access_or_a_hooks_allow() {
    let share = json!({ "toolName": "share_image", "explicitOnly": true });
    let once = json!({ "outcome": "ask", "step": "explicit-only", "offer": "once" });
    assert_eq!(gate(&workspace_full(), &share), once);
    assert_eq!(gate(&merge(&workspace_ask(), &json!({ "hook": "allow" })), &share), once);
}

/// ts: a hook's ask is an explicit-only card that never offers remembered scopes
#[test]
fn a_hooks_ask_is_an_explicit_only_card_that_never_offers_remembered_scopes() {
    assert_eq!(
        gate(
            &merge(&workspace_ask(), &json!({ "hook": "ask" })),
            &merge(&run(), &json!({ "rememberable": true, "remembered": "always" }))
        ),
        json!({ "outcome": "ask", "step": "explicit-only", "offer": "once" })
    );
}

/// ts: Full access allows consequential tools but never the person's Mac
#[test]
fn full_access_allows_consequential_tools_but_never_the_persons_mac() {
    assert_eq!(
        gate(&workspace_full(), &run()),
        json!({ "outcome": "allow", "step": "never-ask", "via": "full-access" })
    );
    assert_eq!(
        gate(&workspace_full(), &json!({ "toolName": "computer_use", "consequential": true, "mac": true })),
        json!({ "outcome": "ask", "step": "consequential", "offer": "once" })
    );
}

/// ts: a remembered approval is read only where it would answer, then allows
#[test]
fn a_remembered_approval_is_read_only_where_it_would_answer_then_allows() {
    let rememberable = merge(&run(), &json!({ "rememberable": true }));
    assert_eq!(
        gate(&workspace_full(), &rememberable),
        json!({ "outcome": "allow", "step": "never-ask", "via": "full-access" })
    );
    assert_eq!(
        gate(&workspace_ask(), &rememberable),
        json!({ "outcome": "lookup", "step": "always-allow", "lookup": "remembered" })
    );
    assert_eq!(
        gate(&workspace_ask(), &merge(&rememberable, &json!({ "remembered": "chat" }))),
        json!({ "outcome": "allow", "step": "always-allow", "via": "remembered" })
    );
    assert_eq!(
        gate(&workspace_ask(), &merge(&rememberable, &json!({ "remembered": "none" }))),
        json!({ "outcome": "ask", "step": "consequential", "offer": "workspace-scopes" })
    );
}

/// ts: a Bot's rule asks before its allow list is read, and a rule-made card nobody can answer is refused
#[test]
fn a_bots_rule_asks_before_its_allow_list_is_read_and_a_rule_made_card_nobody_can_answer_is_refused() {
    let ruled = json!({ "toolName": "send_email", "consequential": true, "allowListAvailable": true, "rule": { "behavior": "ask", "locked": false } });
    assert_eq!(gate(&bot(), &ruled), json!({ "outcome": "ask", "step": "ask-rule", "offer": "rule" }));
    let ruled_only = json!({ "toolName": "click", "rule": { "behavior": "ask", "locked": false } });
    assert_eq!(
        gate(&merge(&bot(), &json!({ "attendance": "unattended" })), &ruled_only),
        json!({ "outcome": "block", "step": "ask-rule", "reason": "unattended-rule" })
    );
    assert_eq!(
        gate(&merge(&bot(), &json!({ "attendance": "bot-message" })), &ruled_only),
        json!({ "outcome": "ask", "step": "ask-rule", "offer": "rule" })
    );
}

/// ts: a plan's cover is asked for before the allow list, and covers the call
#[test]
fn a_plans_cover_is_asked_for_before_the_allow_list_and_covers_the_call() {
    let action =
        json!({ "toolName": "send_email", "consequential": true, "planAvailable": true, "allowListAvailable": true });
    assert_eq!(gate(&bot(), &action), json!({ "outcome": "lookup", "step": "never-ask", "lookup": "plan" }));
    assert_eq!(
        gate(&bot(), &merge(&action, &json!({ "plan": "covered" }))),
        json!({ "outcome": "allow", "step": "never-ask", "via": "plan" })
    );
    assert_eq!(
        gate(&bot(), &merge(&action, &json!({ "plan": "not-covered" }))),
        json!({ "outcome": "lookup", "step": "always-allow", "lookup": "allow-list" })
    );
    assert_eq!(
        gate(&bot(), &merge(&action, &json!({ "plan": "not-covered", "allowList": "no-match" }))),
        json!({ "outcome": "ask", "step": "consequential", "offer": "bot-remember" })
    );
}

/// ts: another Bot's delegated work is refused rather than asking
#[test]
fn another_bots_delegated_work_is_refused_rather_than_asking() {
    assert_eq!(
        gate(
            &merge(&bot(), &json!({ "attendance": "peer" })),
            &json!({ "toolName": "send_email", "consequential": true, "planAvailable": true })
        ),
        json!({ "outcome": "block", "step": "block", "reason": "peer" })
    );
}

/// ts: an ACP agent or subagent without folder access is refused; a workspace chat's own tools are not
#[test]
fn an_acp_agent_or_subagent_without_folder_access_is_refused_a_workspace_chats_own_tools_are_not() {
    for access in ["read-only", "none"] {
        let outcome = |surface: &str, action: &Value| {
            gate(&json!({ "surface": surface, "access": access }), action).get("outcome").cloned().unwrap()
        };
        assert_eq!(outcome("acp", &json!({ "toolName": "acp:edit", "consequential": true })), json!("block"));
        assert_eq!(
            outcome("subagent", &json!({ "toolName": "subagent_run_grant", "consequential": true })),
            json!("block")
        );
        assert_eq!(outcome("workspace", &run()), json!("allow"));
    }
}

/// ts: calls that change nothing run without a card
#[test]
fn calls_that_change_nothing_run_without_a_card() {
    assert_eq!(
        gate(&workspace_ask(), &json!({ "toolName": "read_file" })),
        json!({ "outcome": "allow", "step": "default" })
    );
}
