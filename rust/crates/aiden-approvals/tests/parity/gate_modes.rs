//! port-of: main/services/approval-gate/gate-modes.test.ts
//!
//! Phase 2's gate order table (plan §3.2): one case per step and per tool
//! class, under each mode. Every expected value is the plan's rule written out.

use aiden_approvals::gate::GateDecision;
use aiden_json::{Value, json};

use crate::support::{decision, merge};

const MODES: [&str; 3] = ["ask", "auto", "never"];

fn context(mode: &str, extra: &Value) -> Value {
    merge(&json!({ "surface": "workspace", "access": "ask", "mode": mode, "judge": true }), extra)
}

/// Short form of a decision for the table.
fn outcome(decision: &GateDecision) -> String {
    let value = aiden_json::to_value(decision).unwrap();
    let field = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    match field("outcome").as_str() {
        "allow" => format!("allow@{}", field("step")),
        "ask" => format!("ask@{}", field("step")),
        "block" => format!("block@{}:{}", field("step"), field("reason")),
        "lookup" => format!("lookup:{}", field("lookup")),
        "hand-off" => "hand-off".to_owned(),
        "delegate" => format!("delegate:{}", field("to")),
        other => panic!("unknown outcome {other}"),
    }
}

fn plan(mode: &str, extra: &Value, action: &Value) -> String {
    outcome(&decision(&context(mode, extra), action))
}

fn send() -> Value {
    json!({ "toolName": "gmail_send_email", "consequential": true })
}
fn shell() -> Value {
    json!({ "toolName": "run_command", "consequential": true, "mac": true, "macClass": "shell" })
}
fn files() -> Value {
    json!({ "toolName": "edit_file", "consequential": true, "mac": true, "macClass": "files" })
}
fn share() -> Value {
    json!({ "toolName": "share_image", "explicitOnly": true })
}
fn schedule() -> Value {
    json!({ "toolName": "schedule", "explicitOnly": true, "consequential": true })
}
fn memory() -> Value {
    json!({ "toolName": "bot_memory", "exempt": true, "consequential": true })
}
fn read() -> Value {
    json!({ "toolName": "read_file" })
}
fn fetch_new() -> Value {
    json!({ "toolName": "web_fetch", "newDestination": true })
}
fn computer_use() -> Value {
    json!({ "toolName": "computer_use", "consequential": true, "mac": true, "macClass": "computer-use" })
}
fn none() -> Value {
    json!({})
}

/// ts: gate order: ${name}
#[test]
fn gate_order_name() {
    let with = |base: Value, extra: Value| merge(&base, &extra);
    // [case, action, extra context, [ask, auto (before the judge), never]]
    let table: Vec<(&str, Value, Value, [&str; 3])> = vec![
        // Step 1: block.
        ("hook deny", send(), json!({ "hook": "deny" }), ["block@block:hook", "block@block:hook", "block@block:hook"]),
        (
            "declined earlier in the run",
            with(send(), json!({ "declinedInRun": true })),
            none(),
            ["block@block:declined", "block@block:declined", "block@block:declined"],
        ),
        // Step 2: money and hand-off rules.
        (
            "password rule",
            with(send(), json!({ "rule": { "behavior": "hand_off", "locked": true } })),
            none(),
            ["hand-off", "hand-off", "hand-off"],
        ),
        (
            "money rule only",
            with(send(), json!({ "rule": { "behavior": "hand_off", "locked": true, "spending": true } })),
            none(),
            ["hand-off", "hand-off", "allow@never-ask"],
        ),
        (
            "person's hand-off rule",
            with(send(), json!({ "rule": { "behavior": "hand_off", "locked": false } })),
            none(),
            ["hand-off", "hand-off", "hand-off"],
        ),
        // Step 3: explicit-only.
        ("disclosure tool", share(), none(), ["ask@explicit-only", "ask@explicit-only", "ask@explicit-only"]),
        ("schedule mutation", schedule(), none(), ["ask@explicit-only", "ask@explicit-only", "ask@explicit-only"]),
        ("hook ask", send(), json!({ "hook": "ask" }), ["ask@explicit-only", "ask@explicit-only", "ask@explicit-only"]),
        // Step 4: Never ask.
        ("consequential", send(), none(), ["ask@consequential", "lookup:judge", "allow@never-ask"]),
        // Step 5: ask rule.
        (
            "ask rule",
            with(send(), json!({ "rule": { "behavior": "ask", "locked": false } })),
            none(),
            ["ask@ask-rule", "ask@ask-rule", "allow@never-ask"],
        ),
        ("exempt", memory(), none(), ["allow@exempt", "allow@exempt", "allow@never-ask"]),
        (
            "exempt, ask rule",
            with(memory(), json!({ "rule": { "behavior": "ask", "locked": false } })),
            none(),
            ["ask@ask-rule", "ask@ask-rule", "allow@never-ask"],
        ),
        // Step 6: new destination after outside content.
        ("new destination", fetch_new(), none(), ["ask@new-destination", "lookup:judge", "allow@never-ask"]),
        // Step 7: always allow.
        (
            "shell, allowed in this workspace",
            with(shell(), json!({ "macGranted": true })),
            none(),
            ["allow@always-allow", "allow@always-allow", "allow@never-ask"],
        ),
        // Step 8: the Mac.
        ("shell, first use", shell(), none(), ["ask@consequential", "ask@consequential", "allow@never-ask"]),
        ("files, first use", files(), none(), ["ask@consequential", "ask@consequential", "allow@never-ask"]),
        (
            "computer use, no grant",
            computer_use(),
            none(),
            ["ask@consequential", "ask@consequential", "allow@never-ask"],
        ),
        // What Never ask keeps.
        (
            "shell, Block rule",
            with(shell(), json!({ "pageRule": "block" })),
            none(),
            ["block@block:rule", "block@block:rule", "block@block:rule"],
        ),
        (
            "shell, hook deny",
            shell(),
            json!({ "hook": "deny" }),
            ["block@block:hook", "block@block:hook", "block@block:hook"],
        ),
        (
            "computer use, hook ask",
            computer_use(),
            json!({ "hook": "ask" }),
            ["ask@explicit-only", "ask@explicit-only", "ask@explicit-only"],
        ),
        (
            "form fill review",
            json!({ "toolName": "form_fill", "consequential": true, "explicitOnly": true, "mac": true, "macClass": "computer-use" }),
            none(),
            ["ask@explicit-only", "ask@explicit-only", "ask@explicit-only"],
        ),
        // Step 9: reads run.
        ("read", read(), none(), ["allow@default", "allow@default", "allow@default"]),
    ];
    for (name, action, extra, expected) in &table {
        for (mode, want) in MODES.iter().zip(expected) {
            assert_eq!(plan(mode, extra, action), *want, "{name} in {mode}");
        }
    }
}

/// ts: the judge's pass allows a consequential call and a new destination in Auto; its defer shows the card
#[test]
fn the_judges_pass_allows_a_consequential_call_and_a_new_destination_in_auto_its_defer_shows_the_card() {
    assert_eq!(plan("auto", &none(), &merge(&send(), &json!({ "judge": "pass" }))), "allow@consequential");
    assert_eq!(plan("auto", &none(), &merge(&send(), &json!({ "judge": "defer" }))), "ask@consequential");
    assert_eq!(plan("auto", &none(), &merge(&fetch_new(), &json!({ "judge": "pass" }))), "allow@new-destination");
    assert_eq!(plan("auto", &none(), &merge(&fetch_new(), &json!({ "judge": "defer" }))), "ask@new-destination");
}

/// ts: a pass from the judge never reaches an explicit-only tool or the person's Mac
#[test]
fn a_pass_from_the_judge_never_reaches_an_explicit_only_tool_or_the_persons_mac() {
    for action in [share(), schedule(), shell(), files()] {
        let decided = decision(&context("auto", &none()), &merge(&action, &json!({ "judge": "pass" })));
        assert_eq!(decided.outcome(), "ask", "{action:?}");
    }
}

/// ts: a remembered exact action is read before the judge and answers without a model call
#[test]
fn a_remembered_exact_action_is_read_before_the_judge_and_answers_without_a_model_call() {
    let rememberable = merge(&send(), &json!({ "rememberable": true }));
    assert_eq!(plan("auto", &none(), &rememberable), "lookup:remembered");
    assert_eq!(plan("auto", &none(), &merge(&rememberable, &json!({ "remembered": "always" }))), "allow@always-allow");
    assert_eq!(plan("auto", &none(), &merge(&rememberable, &json!({ "remembered": "none" }))), "lookup:judge");
}

/// ts: a Mac card offers the Mac grant for its part of the Mac
#[test]
fn a_mac_card_offers_the_mac_grant_for_its_part_of_the_mac() {
    let decided = aiden_json::to_value(&decision(&context("ask", &none()), &shell())).unwrap();
    assert_eq!(decided.get("outcome"), Some(&json!("ask")));
    assert_eq!(decided.get("offer"), Some(&json!("mac")));
}

/// ts: Never ask goes ahead with a money-only hand-off wherever it runs other steps, but a peer's still refuses
#[test]
fn never_ask_goes_ahead_with_a_money_only_hand_off_wherever_it_runs_other_steps_but_a_peers_still_refuses() {
    let spending = merge(&send(), &json!({ "rule": { "behavior": "hand_off", "locked": true, "spending": true } }));
    for attendance in ["person", "routine", "unattended", "bot-message"] {
        let extra = json!({ "attendance": attendance });
        assert_eq!(plan("never", &extra, &spending), "allow@never-ask", "{attendance}");
        let step = aiden_json::to_value(&decision(&context("ask", &extra), &spending)).unwrap();
        assert_eq!(step.get("step"), Some(&json!("money")), "{attendance}");
    }
    assert_eq!(decision(&context("never", &json!({ "attendance": "peer" })), &spending).outcome(), "block");
    let password = merge(&send(), &json!({ "rule": { "behavior": "hand_off", "locked": true } }));
    assert_eq!(plan("never", &json!({ "attendance": "routine" }), &password), "block@money:needs-person");
}

/// ts: a routine in Never ask runs a first command on the Mac; in Ask it refuses instead of asking
#[test]
fn a_routine_in_never_ask_runs_a_first_command_on_the_mac_in_ask_it_refuses_instead_of_asking() {
    assert_eq!(plan("never", &json!({ "attendance": "routine" }), &shell()), "allow@never-ask");
    assert_eq!(plan("ask", &json!({ "attendance": "routine" }), &shell()), "block@consequential:unattended");
}

/// ts: a legacy Full context keeps asking for the Mac and handing money off
#[test]
fn a_legacy_full_context_keeps_asking_for_the_mac_and_handing_money_off() {
    let full = json!({ "surface": "workspace", "access": "full" });
    assert_eq!(outcome(&decision(&full, &shell())), "ask@consequential");
    let spending = merge(&send(), &json!({ "rule": { "behavior": "hand_off", "locked": true, "spending": true } }));
    assert_eq!(outcome(&decision(&full, &spending)), "hand-off");
}

/// ts: a legacy context with no mode keeps its access's behaviour: Full is Never ask, but never answers a rule
#[test]
fn a_legacy_context_with_no_mode_keeps_its_accesss_behaviour_full_is_never_ask_but_never_answers_a_rule() {
    let full = json!({ "surface": "bot", "access": "full" });
    assert_eq!(outcome(&decision(&full, &send())), "allow@never-ask");
    assert_eq!(
        outcome(&decision(&full, &merge(&send(), &json!({ "rule": { "behavior": "ask", "locked": false } })))),
        "ask@ask-rule"
    );
    assert_eq!(outcome(&decision(&json!({ "surface": "workspace", "access": "ask" }), &send())), "ask@consequential");
}
