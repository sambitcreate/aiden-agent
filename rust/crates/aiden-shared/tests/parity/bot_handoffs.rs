//! port-of: renderer/shared/bot-handoffs.test.ts

use aiden_json::{Value, json};
use aiden_shared::bots::handoffs::{
    BotHandoffKind, BotHandoffOutcome, BotHandoffResultDetails, BotHandoffRule, bot_handoff_answer_of,
    bot_handoff_result_line, bot_handoff_result_of, is_bot_handoff_open_url, is_bot_handoff_origin_value,
    normalize_bot_handoff_action, without_bot_handoff_controls,
};

/// ts: a card opens only https pages with a host and no credentials
#[test]
fn a_card_opens_only_https_pages_with_a_host_and_no_credentials() {
    for url in
        ["https://bank.example/verify", "https://bank.example:8443/2fa?step=1#code", "https://xn--bcher-kva.example/"]
    {
        assert!(is_bot_handoff_open_url(url), "{url}");
    }
    let long = format!("https://bank.example/{}", "a".repeat(2_048));
    for url in [
        "http://bank.example/verify",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "mailto:ada@example.com",
        "https://ada:secret@bank.example/",
        "https://ada@bank.example/",
        " https://bank.example/",
        "https://bank.example/\n",
        "bank.example/verify",
        "",
        &long,
    ] {
        assert!(!is_bot_handoff_open_url(url), "{url:?}");
    }
}

/// ts: an origin is exactly scheme and host, as URL.origin prints it
#[test]
fn an_origin_is_exactly_scheme_and_host_as_url_origin_prints_it() {
    assert!(is_bot_handoff_origin_value(&json!("https://github.com")));
    assert!(is_bot_handoff_origin_value(&json!("https://github.com:8443")));
    assert!(!is_bot_handoff_origin_value(&json!("https://github.com/")), "a path is not an origin");
    assert!(!is_bot_handoff_origin_value(&json!("https://github.com/login")));
    assert!(!is_bot_handoff_origin_value(&json!("http://github.com")));
    assert!(!is_bot_handoff_origin_value(&json!(42)));
}

/// ts: the card title is one tidy line without a trailing full stop
#[test]
fn the_card_title_is_one_tidy_line_without_a_trailing_full_stop() {
    assert_eq!(
        normalize_bot_handoff_action("  Enter the 2FA code\n  for your bank.  "),
        "Enter the 2FA code for your bank"
    );
    assert_eq!(normalize_bot_handoff_action("Approve the payment..."), "Approve the payment");
    assert_eq!(normalize_bot_handoff_action("Sign the form?"), "Sign the form?", "a question mark is kept");
    assert_eq!(normalize_bot_handoff_action(" . "), "");
}

/// ts: text the Bot wrote for a card loses control and direction marks, so it reads as what it says
#[test]
fn text_the_bot_wrote_for_a_card_loses_control_and_direction_marks_so_it_reads_as_what_it_says() {
    assert_eq!(normalize_bot_handoff_action("Sign in to \u{202E}moc.knab\u{202C}"), "Sign in to moc.knab");
    assert_eq!(normalize_bot_handoff_action("Pay\u{0007} the\u{001B}[2J invoice\u{0085}."), "Pay the[2J invoice");
    assert_eq!(normalize_bot_handoff_action("Enter the code\r\nfor your bank"), "Enter the code for your bank");
    assert_eq!(
        without_bot_handoff_controls("Only you\u{2066} get\u{2069} the code.\nIt expires soon."),
        "Only you get the code.\nIt expires soon."
    );
    assert_eq!(without_bot_handoff_controls("Tabs\tand\nnew lines stay"), "Tabs\tand\nnew lines stay");
    assert_eq!(without_bot_handoff_controls("שלום, Ada"), "שלום, Ada", "right-to-left text itself is kept");
}

/// ts: invisible characters never reach a card, and a Unicode line break is an ordinary one
#[test]
fn invisible_characters_never_reach_a_card_and_a_unicode_line_break_is_an_ordinary_one() {
    assert_eq!(
        normalize_bot_handoff_action("Sign in to pay\u{200B}pal\u{2060}.c\u{FEFF}om\u{FEFF}"),
        "Sign in to paypal.com"
    );
    assert_eq!(without_bot_handoff_controls("Enter\u{2063} the\u{180E} code\u{206A}"), "Enter the code");
    assert_eq!(normalize_bot_handoff_action("Sign in to bank\u{00AD}of\u{00AD}ada.com"), "Sign in to bankofada.com");
    assert_eq!(
        without_bot_handoff_controls("Only you get the code.\u{2028}It expires soon.\u{2029}Hurry."),
        "Only you get the code.\nIt expires soon.\nHurry."
    );
    assert_eq!(normalize_bot_handoff_action("Enter the code\u{2028}for your bank"), "Enter the code for your bank");
    assert_eq!(
        without_bot_handoff_controls("Ask \u{1F469}\u{200D}\u{1F4BB} about it"),
        "Ask \u{1F469}\u{200D}\u{1F4BB} about it"
    );
    assert_eq!(
        without_bot_handoff_controls("\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}"),
        "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}"
    );
}

/// ts: an answer is exactly Done or Skip with an optional note, trimmed
#[test]
fn an_answer_is_exactly_done_or_skip_with_an_optional_note_trimmed() {
    assert_eq!(
        bot_handoff_answer_of(&json!({"outcome": "done"})),
        Some(aiden_shared::bots::handoffs::BotHandoffAnswer { outcome: BotHandoffOutcome::Done, note: None })
    );
    assert_eq!(
        bot_handoff_answer_of(&json!({"outcome": "skipped", "note": "  Not today.  "})),
        Some(aiden_shared::bots::handoffs::BotHandoffAnswer {
            outcome: BotHandoffOutcome::Skipped,
            note: Some("Not today.".into()),
        })
    );
    let lone_surrogate: Value = aiden_json::parse(r#"{"outcome":"done","note":"\uD800"}"#).unwrap();
    let invalid = [
        Value::Null,
        json!("done"),
        json!([]),
        json!({}),
        json!({"outcome": "allow"}),
        json!({"outcome": "done", "note": ""}),
        json!({"outcome": "done", "note": "   "}),
        json!({"outcome": "done", "note": 7}),
        json!({"outcome": "done", "note": "x".repeat(4_001)}),
        json!({"outcome": "done", "extra": true}),
        lone_surrogate,
    ];
    for value in invalid {
        assert_eq!(bot_handoff_answer_of(&value), None, "{value:?}");
    }
    let longest = bot_handoff_answer_of(&json!({"outcome": "done", "note": "x".repeat(4_000)})).unwrap();
    assert_eq!(longest.outcome, BotHandoffOutcome::Done, "4,000 is allowed");
}

/// ts: transcript details read back as a hand-off answer only when every field is well formed
#[test]
fn transcript_details_read_back_as_a_hand_off_answer_only_when_every_field_is_well_formed() {
    assert_eq!(
        bot_handoff_result_of(
            &json!({"kind": "action", "outcome": "done", "action": "Pay the invoice", "note": "Paid."})
        ),
        Some(BotHandoffResultDetails {
            kind: BotHandoffKind::Action,
            outcome: BotHandoffOutcome::Done,
            action: "Pay the invoice".into(),
            note: Some("Paid.".into()),
            origin: None,
            tool_call_id: None,
            rule: None,
        })
    );
    assert_eq!(
        bot_handoff_result_of(&json!({
            "kind": "sign_in",
            "outcome": "done",
            "action": "Sign in to github.com",
            "origin": "https://github.com",
            "toolCallId": "call-9",
            "rule": { "id": "credentials", "label": "Enter a password or 2FA code" },
        })),
        Some(BotHandoffResultDetails {
            kind: BotHandoffKind::SignIn,
            outcome: BotHandoffOutcome::Done,
            action: "Sign in to github.com".into(),
            note: None,
            origin: Some("https://github.com".into()),
            tool_call_id: Some("call-9".into()),
            rule: Some(BotHandoffRule { id: "credentials".into(), label: "Enter a password or 2FA code".into() }),
        })
    );
    let invalid = [
        Value::Null,
        json!({"answerText": "Blue"}),
        json!({"kind": "action", "outcome": "maybe", "action": "Pay"}),
        json!({"kind": "payment", "outcome": "done", "action": "Pay"}),
        json!({"kind": "action", "outcome": "done", "action": ""}),
        json!({"kind": "action", "outcome": "done", "action": "x".repeat(161)}),
        json!({"kind": "action", "outcome": "done", "action": "Pay", "note": ""}),
        json!({"kind": "sign_in", "outcome": "done", "action": "Sign in", "origin": "http://github.com"}),
        json!({"kind": "action", "outcome": "done", "action": "Pay", "rule": { "id": "money" }}),
    ];
    for details in invalid {
        assert_eq!(bot_handoff_result_of(&details), None, "{details:?}");
    }
}

/// ts: the person's side of the chat says what they did, skipped or signed in to
#[test]
fn the_persons_side_of_the_chat_says_what_they_did_skipped_or_signed_in_to() {
    assert_eq!(
        bot_handoff_result_line(BotHandoffKind::Action, BotHandoffOutcome::Done, "Pay the invoice", None),
        "You did this: Pay the invoice"
    );
    assert_eq!(
        bot_handoff_result_line(BotHandoffKind::Action, BotHandoffOutcome::Skipped, "Pay the invoice", None),
        "You skipped this: Pay the invoice"
    );
    assert_eq!(
        bot_handoff_result_line(
            BotHandoffKind::SignIn,
            BotHandoffOutcome::Done,
            "Sign in to github.com",
            Some("https://github.com")
        ),
        "You signed in to github.com"
    );
    assert_eq!(
        bot_handoff_result_line(
            BotHandoffKind::SignIn,
            BotHandoffOutcome::Skipped,
            "Sign in to github.com",
            Some("https://github.com")
        ),
        "You skipped this: Sign in to github.com"
    );
    assert_eq!(
        bot_handoff_result_line(BotHandoffKind::SignIn, BotHandoffOutcome::Done, "Sign in to gitlab.com", None),
        "You signed in to gitlab.com",
        "without an origin, the host comes from the action"
    );
}
