//! port-of: renderer/shared/bot-access-requests.test.ts

use aiden_json::{Value, json};
use aiden_shared::bots::access_requests::{
    BotAccessAuthorization, BotAccessChoice, BotAccessIdentity, BotAccessOutcome, BotAccessResultDetails,
    BotAccessTarget, bot_access_authorization_of, bot_access_card_title, bot_access_choices_for,
    bot_access_result_line, bot_pending_access_request_of, bot_whole_computer_label, parse_bot_access_choice,
};
use aiden_shared::bots::issues::{BotIssueAction, BotIssueKind, bot_issue_action_of, bot_issue_kind_of};
use aiden_shared::bots::util::well_formed_js_string;
use aiden_testkit::assert_json_eq;

fn card() -> Value {
    json!({
        "botId": "ada",
        "waitId": "wait-1",
        "toolCallId": "call",
        "target": "folder",
        "label": "Taxes",
        "place": "~/Taxes",
        "why": "Prepare the return",
        "choices": ["not_now", "always", "once"],
    })
}

fn with(base: &Value, key: &str, value: Value) -> Value {
    let mut next = base.clone();
    if let Some(object) = next.as_object_mut() {
        object.insert(key.to_owned(), value);
    }
    next
}

fn without(base: &Value, key: &str) -> Value {
    let mut next = base.clone();
    if let Some(object) = next.as_object_mut() {
        object.remove(key);
    }
    next
}

/// ts: whole Mac is only ever Allow once
#[test]
fn whole_mac_is_only_ever_allow_once() {
    assert_eq!(
        bot_access_choices_for(BotAccessTarget::WholeMac, true),
        vec![BotAccessChoice::NotNow, BotAccessChoice::Once]
    );
    let whole = with(&card(), "target", json!("whole_mac"));
    let whole = with(&whole, "choices", json!(["not_now", "once", "always"]));
    assert_eq!(bot_pending_access_request_of(&whole), None);
}

/// ts: a whole-computer card names the host's platform and both spellings parse
#[test]
fn a_whole_computer_card_names_the_hosts_platform_and_both_spellings_parse() {
    assert_eq!(bot_whole_computer_label(Some("darwin")), "your whole Mac");
    assert_eq!(bot_whole_computer_label(Some("linux")), "your whole computer");
    let mut whole = card();
    whole.as_object_mut().unwrap().remove("place");
    whole = with(&whole, "target", json!("whole_mac"));
    whole = with(&whole, "choices", json!(["not_now", "once"]));
    for label in ["your whole Mac", "your whole computer"] {
        let parsed = bot_pending_access_request_of(&with(&whole, "label", json!(label))).unwrap();
        assert_eq!(parsed.label, label);
    }
    assert_eq!(bot_pending_access_request_of(&with(&whole, "label", json!("your whole disk"))), None);
}

/// ts: a folder offers Always only when allowed
#[test]
fn a_folder_offers_always_only_when_allowed() {
    assert_eq!(
        bot_access_choices_for(BotAccessTarget::Folder, true),
        vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once]
    );
    assert_eq!(
        bot_access_choices_for(BotAccessTarget::Folder, false),
        vec![BotAccessChoice::NotNow, BotAccessChoice::Once]
    );
}

/// ts: strict cards enforce shape, ordering, bounds and readable text
#[test]
fn strict_cards_enforce_shape_ordering_bounds_and_readable_text() {
    let base = card();
    assert_eq!(
        bot_pending_access_request_of(&base),
        Some({
            aiden_shared::bots::access_requests::BotPendingAccessRequest {
                bot_id: "ada".into(),
                wait_id: "wait-1".into(),
                tool_call_id: "call".into(),
                target: BotAccessTarget::Folder,
                label: "Taxes".into(),
                place: Some("~/Taxes".into()),
                why: "Prepare the return".into(),
                choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
                approval_count: None,
            }
        })
    );
    for bad in [
        ("extra", json!(true)),
        ("why", json!(" ")),
        ("why", json!("x".repeat(401))),
        ("choices", json!(["once", "not_now"])),
        ("choices", json!(["not_now", "once", "once"])),
        ("place", json!("relative")),
        ("waitId", json!("has space")),
        ("label", json!("x".repeat(121))),
    ] {
        let message = format!("{bad:?}");
        assert_eq!(bot_pending_access_request_of(&with(&base, bad.0, bad.1)), None, "{message}");
    }
    assert_eq!(
        bot_pending_access_request_of(&with(&base, "why", json!("\u{202E}Prepare\u{0000}"))).unwrap().why,
        "Prepare"
    );
    assert_eq!(bot_pending_access_request_of(&with(&base, "label", json!("\u{202E}Taxes"))).unwrap().label, "Taxes");
    let whole = with(&base, "target", json!("whole_mac"));
    let whole = with(&whole, "choices", json!(["not_now", "once"]));
    assert_eq!(bot_pending_access_request_of(&whole), None);
}

/// ts: titles, choices and result lines match the card
#[test]
fn titles_choices_and_result_lines_match_the_card() {
    assert_eq!(
        bot_access_card_title("Ada", BotAccessTarget::Folder, "Taxes", Some("darwin")),
        "Ada wants to use Taxes"
    );
    assert_eq!(
        bot_access_card_title("Ada", BotAccessTarget::WholeMac, "your whole computer", Some("darwin")),
        "Ada wants to use your whole computer"
    );
    assert_eq!(
        bot_access_card_title("Ada", BotAccessTarget::WholeMac, "ignored", None),
        format!("Ada wants to use {}", bot_whole_computer_label(None))
    );
    for choice in ["once", "always", "not_now"] {
        assert_eq!(parse_bot_access_choice(&Value::from(choice)).map(BotAccessChoice::as_str), Some(choice));
    }
    assert_eq!(parse_bot_access_choice(&Value::from("allow")), None);
    let line = |outcome| {
        bot_access_result_line(&BotAccessResultDetails {
            target: BotAccessTarget::Folder,
            label: "Taxes".into(),
            outcome,
        })
    };
    assert_eq!(line(BotAccessOutcome::Once), "Allowed Taxes once");
    assert_eq!(line(BotAccessOutcome::Always), "Always allowed Taxes");
    assert_eq!(line(BotAccessOutcome::NotNow), "Not now: Taxes");
}

/// ts: access changed is an explicit non-decline result
#[test]
fn access_changed_is_an_explicit_non_decline_result() {
    assert_eq!(
        bot_access_result_line(&BotAccessResultDetails {
            target: BotAccessTarget::Folder,
            label: "Taxes".into(),
            outcome: BotAccessOutcome::AccessChanged,
        }),
        "Access changed for Taxes"
    );
}

/// ts: authorization parsing requires a bounded exact pinned snapshot and never saves Whole Mac Always
#[test]
fn authorization_parsing_requires_a_bounded_exact_pinned_snapshot_and_never_saves_whole_mac_always() {
    let auth = json!({
        "policyRevision": "rev1",
        "requestIds": ["r1"],
        "target": "folder",
        "root": "/Taxes",
        "identity": { "device": "1", "inode": "2" },
        "choices": ["not_now", "always", "once"],
    });
    assert_eq!(
        bot_access_authorization_of(&auth),
        Some(BotAccessAuthorization {
            policy_revision: "rev1".into(),
            request_ids: vec!["r1".into()],
            target: BotAccessTarget::Folder,
            root: "/Taxes".into(),
            identity: Some(BotAccessIdentity { device: "1".into(), inode: "2".into() }),
            root_id: None,
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
            inventory_revision: None,
        })
    );
    let bad_cases = [
        with(&auth, "extra", json!(true)),
        with(&auth, "requestIds", json!([])),
        without(&auth, "identity"),
        with(&auth, "identity", json!({"device": "1", "inode": "-1"})),
        with(&auth, "root", json!("relative")),
        with(&auth, "requestIds", json!(["r1", "r1"])),
    ];
    for bad in bad_cases {
        assert_eq!(bot_access_authorization_of(&bad), None, "{bad:?}");
    }
    let whole_always = json!({
        "policyRevision": "rev1",
        "requestIds": ["r1"],
        "target": "whole_mac",
        "root": "/",
        "choices": ["not_now", "always", "once"],
    });
    assert_eq!(bot_access_authorization_of(&whole_always), None);
}

/// ts: new access issue vocabulary requires explicit opt-in, keeping legacy Remote parsers closed
#[test]
fn new_access_issue_vocabulary_requires_explicit_opt_in_keeping_legacy_remote_parsers_closed() {
    assert_eq!(bot_issue_kind_of(&json!("access_needed"), false), None);
    assert_eq!(bot_issue_action_of(&json!({"kind": "allow_folder"}), false), None);
    assert_eq!(bot_issue_kind_of(&json!("access_needed"), true), Some(BotIssueKind::AccessNeeded));
    assert_json_eq(
        &bot_issue_action_of(&json!({"kind": "allow_folder"}), true).unwrap().to_value(),
        &json!({"kind": "allow_folder"}),
    );
    assert_eq!(bot_issue_action_of(&json!({"kind": "allow_folder", "folderPath": "/injected"}), true), None);
    let _ = BotIssueAction::AllowFolder;
}

/// ts: approval count is public only for an Always-eligible folder and an integer from 3 through 20
#[test]
fn approval_count_is_public_only_for_an_always_eligible_folder_and_an_integer_from_3_through_20() {
    let base = card();
    assert_eq!(bot_pending_access_request_of(&with(&base, "approvalCount", json!(3))).unwrap().approval_count, Some(3));
    assert_eq!(
        bot_pending_access_request_of(&with(&base, "approvalCount", json!(20))).unwrap().approval_count,
        Some(20)
    );
    for approval_count in [json!(2), json!(21), json!(3.5), json!("3"), Value::Number(f64::NAN)] {
        assert_eq!(
            bot_pending_access_request_of(&with(&base, "approvalCount", approval_count)),
            None,
            "approvalCount rejected"
        );
    }
    let no_always = with(&base, "choices", json!(["not_now", "once"]));
    assert_eq!(bot_pending_access_request_of(&with(&no_always, "approvalCount", json!(3))), None);
    let whole = with(&base, "target", json!("whole_mac"));
    let whole = with(&whole, "label", json!("your whole Mac"));
    let whole = without(&whole, "place");
    let whole = with(&whole, "choices", json!(["not_now", "once"]));
    let whole = with(&whole, "approvalCount", json!(3));
    assert_eq!(bot_pending_access_request_of(&whole), None);
    assert!(well_formed_js_string(&json!("Taxes")).is_some());
}
