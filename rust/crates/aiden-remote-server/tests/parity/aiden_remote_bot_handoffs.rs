//! port-of: main/services/aiden-remote-bot-handoffs.test.ts

use aiden_bots::rules::types::bot_locked_rules;
use aiden_json::{Value, json};
use aiden_remote_proto::bot::BOT_SESSION_STATES;
use aiden_remote_server::bots::handoffs::{
    BotHandoffAudience, BotPendingHandoff, LEGACY_AUDIENCE, legacy_handoff_notice, project_bot_detail_for_audience,
    project_bot_summary_for_audience, state_view_for_audience, to_remote_bot_handoff,
};
use pretty_assertions::assert_eq;

const HOLDER: BotHandoffAudience = BotHandoffAudience { handoffs: true };

fn handoffs_fixture() -> Value {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json");
    let raw = aiden_json::parse(&text).unwrap();
    raw.get("botHandoffs").unwrap().clone()
}

fn prompt() -> BotPendingHandoff {
    BotPendingHandoff {
        bot_id: "bot_fixture_01".to_owned(),
        wait_id: "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f".to_owned(),
        tool_call_id: "call_fixture_36".to_owned(),
        kind: "action".to_owned(),
        action: "Enter the 2FA code your bank sent you".to_owned(),
        why: Some("The bank asks for a code only you can see.".to_owned()),
        open_url: Some("https://bank.example.com/verify".to_owned()),
        source: "tool".to_owned(),
        rule_id: None,
        takes_note: None,
        target: None,
    }
}

/// ts: a holder receives the waiting card exactly as the shared fixture shows it
#[test]
fn a_holder_receives_the_waiting_card_exactly_as_the_shared_fixture_shows_it() {
    let fixture = handoffs_fixture();
    assert_eq!(&to_remote_bot_handoff(&prompt()).unwrap(), fixture.get("session").unwrap().get("handoff").unwrap());
}

/// ts: a card the password-or-code rule opened tells a holder it takes no note; the Bot's own cards and other rules' do not
#[test]
fn a_card_the_password_or_code_rule_opened_tells_a_holder_it_takes_no_note() {
    let fixture = handoffs_fixture();
    let no_note = fixture.get("noNoteHandoff").unwrap();
    let mut creds = prompt();
    creds.wait_id = no_note.get("waitId").and_then(Value::as_str).unwrap().to_owned();
    creds.action = no_note.get("action").and_then(Value::as_str).unwrap().to_owned();
    creds.why = None;
    creds.open_url = None;
    creds.source = "rule".to_owned();
    let [credentials, money_rule] = bot_locked_rules().try_into().ok().unwrap();
    creds.rule_id = Some(credentials.id);
    assert_eq!(&to_remote_bot_handoff(&creds).unwrap(), no_note);

    let mut money = creds;
    money.rule_id = Some(money_rule.id);
    assert!(to_remote_bot_handoff(&money).unwrap().get("takesNote").is_none());
    assert!(to_remote_bot_handoff(&prompt()).unwrap().get("takesNote").is_none());
}

/// ts: a step on the Bot's own browser or computer reaches a phone with no page, as one to finish on the Mac
#[test]
fn a_step_on_the_bots_own_browser_or_computer_reaches_a_phone_with_no_page() {
    let fixture = handoffs_fixture();
    let on_mac = fixture.get("onMacHandoff").unwrap();
    let make = |target: &str, open_url: Option<&str>| {
        let mut p = prompt();
        p.wait_id = on_mac.get("waitId").and_then(Value::as_str).unwrap().to_owned();
        p.action = on_mac.get("action").and_then(Value::as_str).unwrap().to_owned();
        p.why = on_mac.get("why").and_then(Value::as_str).map(str::to_owned);
        p.open_url = open_url.map(str::to_owned);
        p.target = Some(target.to_owned());
        to_remote_bot_handoff(&p).unwrap()
    };
    assert_eq!(&make("browser", Some("https://shop.example.com/checkout")), on_mac);
    assert_eq!(&make("computer", None), on_mac);

    let mut ruled = prompt();
    ruled.target = Some("browser".to_owned());
    ruled.source = "rule".to_owned();
    ruled.rule_id = Some("rule-buy".to_owned());
    let ruled_card = to_remote_bot_handoff(&ruled).unwrap();
    assert_eq!(ruled_card.get("onMac").and_then(Value::as_bool), Some(true));
    assert!(ruled_card.get("open").is_none());

    let mut sign_in = prompt();
    sign_in.kind = "sign_in".to_owned();
    sign_in.action = "Sign in to github.com".to_owned();
    sign_in.target = Some("computer".to_owned());
    assert!(to_remote_bot_handoff(&sign_in).unwrap().get("onMac").is_none());
    assert!(to_remote_bot_handoff(&prompt()).unwrap().get("onMac").is_none());
    assert_eq!(
        to_remote_bot_handoff(&prompt()).unwrap().get("open").and_then(|o| o.get("url")).and_then(Value::as_str),
        Some("https://bank.example.com/verify")
    );
}

/// ts: a hand-off link that is not a plain https page, and a blank reason, never reach a phone
#[test]
fn a_hand_off_link_that_is_not_a_plain_https_page_and_a_blank_reason_never_reach_a_phone() {
    for url in [
        "http://bank.example.com/verify",
        "https://person:secret@bank.example.com/verify",
        " https://bank.example.com/verify",
        "file:///Users/person/secrets.txt",
    ] {
        let mut p = prompt();
        p.open_url = Some(url.to_owned());
        let card = to_remote_bot_handoff(&p).unwrap();
        assert!(card.get("open").is_none(), "{url}");
        assert_eq!(card.get("action").and_then(Value::as_str), Some("Enter the 2FA code your bank sent you"));
    }
    let mut blank_why = prompt();
    blank_why.why = Some("   ".to_owned());
    assert!(to_remote_bot_handoff(&blank_why).unwrap().get("why").is_none());

    let mut sign_in = prompt();
    sign_in.kind = "sign_in".to_owned();
    sign_in.action = "Sign in to bank.example.com".to_owned();
    sign_in.why = None;
    sign_in.open_url = Some("https://bank.example.com".to_owned());
    sign_in.target = Some("browser".to_owned());
    assert_eq!(
        to_remote_bot_handoff(&sign_in).unwrap(),
        json!({
            "waitId": "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f",
            "kind": "sign_in",
            "action": "Sign in to bank.example.com",
            "open": { "url": "https://bank.example.com" },
        })
    );
}

/// ts: a page the Mac reads in a looser form reaches a phone as the Mac's parser prints it, so every phone can decode the card
#[test]
fn a_page_the_mac_reads_in_a_looser_form_reaches_a_phone_as_the_macs_parser_prints_it() {
    for (given, sent) in [
        ("https:bank.example.com/verify", "https://bank.example.com/verify"),
        ("https://@bank.example.com/verify", "https://bank.example.com/verify"),
        ("https://bank.exa\tmple.com/verify", "https://bank.example.com/verify"),
        ("HTTPS://Bank.Example.com:443/verify", "https://bank.example.com/verify"),
        ("https://bank.example.com\\verify", "https://bank.example.com/verify"),
        ("https://bänk.example.com/vérify", "https://xn--bnk-qla.example.com/v%C3%A9rify"),
    ] {
        let mut p = prompt();
        p.open_url = Some(given.to_owned());
        assert_eq!(to_remote_bot_handoff(&p).unwrap().get("open"), Some(&json!({ "url": sent })), "{given:?}");
    }
    for url in ["https://bank.example.com/verify", "https://github.com", "https://[::1]:8443/a?b=c#d"] {
        let mut p = prompt();
        p.open_url = Some(url.to_owned());
        assert_eq!(to_remote_bot_handoff(&p).unwrap().get("open"), Some(&json!({ "url": url })), "{url}");
    }
    let mut long = prompt();
    long.open_url = Some(format!("https://bank.example.com/{}", "é".repeat(800)));
    let card = to_remote_bot_handoff(&long).unwrap();
    assert!(card.get("open").is_none());
    assert_eq!(card.get("action").and_then(Value::as_str), Some("Enter the 2FA code your bank sent you"));
}

/// ts: a legacy device reads a waiting hand-off as one assistant line that names the Bot
#[test]
fn a_legacy_device_reads_a_waiting_hand_off_as_one_assistant_line_that_names_the_bot() {
    let fixture = handoffs_fixture();
    let entries =
        fixture.get("legacy").unwrap().get("session").unwrap().get("entries").and_then(Value::as_array).unwrap();
    let notice = entries.last().unwrap();
    assert_eq!(&legacy_handoff_notice("Scout", &prompt()), notice);
    assert!(notice.get("createdAt").is_none());

    let mut p = prompt();
    p.action = "Approve the  transfer.\n".to_owned();
    assert_eq!(
        legacy_handoff_notice("  Ada \n Lovelace ", &p).get("text").and_then(Value::as_str),
        Some("Ada Lovelace needs you on your computer: Approve the transfer")
    );
    assert_eq!(
        legacy_handoff_notice(" ", &prompt()).get("text").and_then(Value::as_str),
        Some("Your Bot needs you on your computer: Enter the 2FA code your bank sent you")
    );
}

/// ts: only a person's pause reads differently to a legacy device
#[test]
fn only_a_persons_pause_reads_differently_to_a_legacy_device() {
    for state in BOT_SESSION_STATES {
        let view = json!({ "state": state, "interrupted": state == "interrupted" });
        assert_eq!(state_view_for_audience(&view, HOLDER), view);
        let legacy = state_view_for_audience(&view, LEGACY_AUDIENCE);
        if state == "paused" {
            assert_eq!(legacy, json!({ "state": "unavailable", "interrupted": false }));
        } else {
            assert_eq!(legacy, view);
        }
    }
    assert_eq!(
        state_view_for_audience(&json!({ "state": "paused", "interrupted": true }), LEGACY_AUDIENCE),
        json!({ "state": "unavailable", "interrupted": false })
    );
}

/// ts: a paused Bot's summary and detail project to the fixture's two views
#[test]
fn a_paused_bots_summary_and_detail_project_to_the_fixtures_two_views() {
    let fixture = handoffs_fixture();
    let paused_summary = fixture.get("pausedSummary").unwrap();
    let paused_detail = fixture.get("pausedDetail").unwrap();
    assert_eq!(
        &project_bot_summary_for_audience(paused_summary, LEGACY_AUDIENCE),
        fixture.get("legacy").unwrap().get("pausedSummary").unwrap()
    );
    assert_eq!(&project_bot_summary_for_audience(paused_summary, HOLDER), paused_summary);

    let legacy_detail = project_bot_detail_for_audience(paused_detail, LEGACY_AUDIENCE);
    assert!(legacy_detail.get("paused").is_none());
    assert_eq!(legacy_detail.get("sessionState").and_then(Value::as_str), Some("unavailable"));
    assert_eq!(&project_bot_detail_for_audience(paused_detail, HOLDER), paused_detail);

    let mut idle_summary = paused_summary.clone();
    idle_summary.as_object_mut().unwrap().remove("paused");
    idle_summary.as_object_mut().unwrap().insert("sessionState", "idle".into());
    assert_eq!(project_bot_summary_for_audience(&idle_summary, HOLDER), idle_summary);
    assert_eq!(project_bot_summary_for_audience(&idle_summary, LEGACY_AUDIENCE), idle_summary);

    let mut idle_detail = paused_detail.clone();
    idle_detail.as_object_mut().unwrap().remove("paused");
    idle_detail.as_object_mut().unwrap().insert("sessionState", "idle".into());
    assert_eq!(
        project_bot_detail_for_audience(&idle_detail, HOLDER).get("paused").and_then(Value::as_bool),
        Some(false)
    );
    assert!(project_bot_detail_for_audience(&idle_detail, LEGACY_AUDIENCE).get("paused").is_none());
}

/// ts: a rule's card reaches a phone without its page: that page is the Bot's own tab on the Mac, and the phone's browser would act on the person's own session
#[test]
fn a_rules_card_reaches_a_phone_without_its_page() {
    let mut p = prompt();
    p.action = "Make a purchase".to_owned();
    p.why = Some(
        "Your rule “Make a purchase” hands this to you. Scout was about to: Click Place your order in its browser"
            .to_owned(),
    );
    p.open_url = Some("https://shop.example.com/cart".to_owned());
    p.source = "rule".to_owned();
    p.rule_id = Some("default.purchase".to_owned());
    let ruled = to_remote_bot_handoff(&p).unwrap();
    assert!(ruled.get("open").is_none());
    assert_eq!(ruled.get("action").and_then(Value::as_str), Some("Make a purchase"));
    assert_eq!(
        to_remote_bot_handoff(&prompt()).unwrap().get("open"),
        Some(&json!({ "url": "https://bank.example.com/verify" }))
    );
}
