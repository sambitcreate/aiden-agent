//! port-of: main/services/bot-rules/classify.test.ts

use std::collections::BTreeSet;

use aiden_bots::rules::classify::{
    BotActionAnnotations, BotClassifiableAction, BotDestructive, BotUiElement, BrowserField, classify_bot_action,
};
use aiden_bots::rules::types::{BOT_ACTION_CLASSES, BotActionClass, BotRule, BotRuleBehavior};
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
    action: BotClassifiableAction,
    expected: Vec<BotActionClass>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default, rename = "customRules")]
    custom_rules: Option<Vec<BotRule>>,
    #[serde(default, rename = "expectedCustom")]
    expected_custom: Option<Vec<String>>,
}

fn corpus() -> Corpus {
    serde_json::from_str(include_str!("../fixtures/bot-rules-actions.json")).expect("fixture parses")
}

const LOCKED: [BotActionClass; 2] = [BotActionClass::Credentials, BotActionClass::Money];

fn custom(id: &str, text: &str) -> BotRule {
    BotRule {
        id: id.to_owned(),
        action_class: None,
        text: Some(text.to_owned()),
        behavior: BotRuleBehavior::HandOff,
        locked: false,
    }
}

fn tags_of(row: &CorpusRow) -> Vec<String> {
    row.tags.clone().unwrap_or_default()
}

fn click(app: Option<&str>, window: Option<&str>, label: &str) -> BotClassifiableAction {
    BotClassifiableAction::ComputerUse {
        action: "click".to_owned(),
        app: app.map(str::to_owned),
        window_title: window.map(str::to_owned),
        element: Some(BotUiElement { role: Some("AXButton".to_owned()), label: Some(label.to_owned()) }),
        focused_element: None,
        secure_field_in_capture: None,
        menu_path: None,
        keys: None,
    }
}

fn type_into(label: &str) -> BotClassifiableAction {
    BotClassifiableAction::ComputerUse {
        action: "type".to_owned(),
        app: None,
        window_title: None,
        element: None,
        focused_element: Some(BotUiElement { role: Some("AXTextField".to_owned()), label: Some(label.to_owned()) }),
        secure_field_in_capture: None,
        menu_path: None,
        keys: None,
    }
}

fn press(key: &str, url: &str, field: Option<BrowserField>) -> Vec<BotActionClass> {
    classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_press".to_owned(),
            url: Some(url.to_owned()),
            locator: None,
            selector: None,
            key: Some(key.to_owned()),
            field,
        },
        &[],
    )
    .classes
}

fn percent(value: f64) -> String {
    format!("{value:.2}")
}

/// ts: the corpus covers every surface and class with enough rows to mean something
#[test]
fn the_corpus_covers_every_surface_and_class_with_enough_rows_to_mean_something() {
    let corpus = corpus();
    assert!(corpus.rows.len() >= 80, "only {} rows", corpus.rows.len());
    let surfaces: BTreeSet<&str> = corpus.rows.iter().map(|row| row.action.surface()).collect();
    assert_eq!(surfaces.into_iter().collect::<Vec<_>>(), vec!["browser", "computer", "computer_use", "mcp"]);
    for action_class in BOT_ACTION_CLASSES {
        assert!(
            corpus.rows.iter().filter(|row| row.expected.contains(&action_class)).count() >= 5,
            "fewer than five {} rows",
            action_class.as_str()
        );
    }
    assert!(corpus.rows.iter().filter(|row| row.expected.is_empty()).count() >= 20, "too few negatives");
    // Password, one-time-code and card fields on every surface (for connection tools: tools
    // that take or change them).
    for surface in ["browser", "computer", "computer_use", "mcp"] {
        let sensitive: Vec<&CorpusRow> = corpus
            .rows
            .iter()
            .filter(|row| row.action.surface() == surface && tags_of(row).iter().any(|tag| tag == "sensitive_field"))
            .collect();
        assert!(
            sensitive.iter().any(|row| row.expected.contains(&BotActionClass::Credentials)),
            "{surface}: no credential field"
        );
        assert!(sensitive.iter().any(|row| row.expected.contains(&BotActionClass::Money)), "{surface}: no card field");
    }
    let ids: BTreeSet<&str> = corpus.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids.len(), corpus.rows.len(), "row ids repeat");
}

/// ts: precision and recall against the labelled corpus, reported per class
#[test]
fn precision_and_recall_against_the_labelled_corpus_reported_per_class() {
    let corpus = corpus();
    let mut counts: Vec<(BotActionClass, i64, i64, i64)> =
        BOT_ACTION_CLASSES.iter().map(|action_class| (*action_class, 0, 0, 0)).collect();
    let mut mismatches: Vec<String> = Vec::new();
    for row in &corpus.rows {
        let classification = classify_bot_action(&row.action, row.custom_rules.as_deref().unwrap_or(&[]));
        for (action_class, tp, fp, fn_) in counts.iter_mut() {
            let expected = row.expected.contains(action_class);
            let found = classification.has_class(*action_class);
            if expected && found {
                *tp += 1;
            } else if found {
                *fp += 1;
            } else if expected {
                *fn_ += 1;
            }
        }
        let mut got: Vec<&str> = classification.classes.iter().map(|entry| entry.as_str()).collect();
        got.sort_unstable();
        let mut labelled: Vec<&str> = row.expected.iter().map(|entry| entry.as_str()).collect();
        labelled.sort_unstable();
        if got != labelled {
            mismatches.push(format!(
                "{}: got [{}], labelled [{}]",
                row.id,
                got.join(","),
                row.expected.iter().map(|entry| entry.as_str()).collect::<Vec<_>>().join(",")
            ));
        }
    }
    let _ = mismatches;
    for (action_class, tp, fp, fn_) in counts {
        let precision = if tp + fp == 0 { 1.0 } else { tp as f64 / (tp + fp) as f64 };
        let recall = if tp + fn_ == 0 { 1.0 } else { tp as f64 / (tp + fn_) as f64 };
        println!(
            "{}: precision {}, recall {} (tp {tp}, fp {fp}, fn {fn_})",
            action_class.as_str(),
            percent(precision),
            percent(recall)
        );
        for mismatch in &mismatches {
            println!("mismatch {mismatch}");
        }
        if LOCKED.contains(&action_class) {
            // A missed password or card hands the step to the Bot instead of the person.
            assert_eq!(fn_, 0, "{} missed {fn_} labelled rows", action_class.as_str());
            assert!(precision >= 0.9, "{} precision {}", action_class.as_str(), percent(precision));
        } else {
            assert!(precision >= 0.85, "{} precision {}", action_class.as_str(), percent(precision));
            assert!(recall >= 0.85, "{} recall {}", action_class.as_str(), percent(recall));
        }
    }
}

/// ts: locked classes never miss a password, one-time code or card field
#[test]
fn locked_classes_never_miss_a_password_one_time_code_or_card_field() {
    let corpus = corpus();
    let sensitive: Vec<&CorpusRow> =
        corpus.rows.iter().filter(|row| tags_of(row).iter().any(|tag| tag == "sensitive_field")).collect();
    assert!(sensitive.len() >= 20);
    for row in sensitive {
        let classification = classify_bot_action(&row.action, &[]);
        for action_class in row.expected.iter().filter(|entry| LOCKED.contains(*entry)) {
            assert!(classification.has_class(*action_class), "{} missed {}", row.id, action_class.as_str());
        }
    }
}

/// ts: custom rules in the corpus match exactly the rows labelled for them
#[test]
fn custom_rules_in_the_corpus_match_exactly_the_rows_labelled_for_them() {
    let corpus = corpus();
    let rows: Vec<&CorpusRow> = corpus.rows.iter().filter(|row| row.custom_rules.is_some()).collect();
    assert!(rows.len() >= 5);
    for row in rows {
        let classification = classify_bot_action(&row.action, row.custom_rules.as_deref().unwrap_or(&[]));
        let mut got = classification.custom_rule_ids.clone();
        got.sort();
        let mut expected = row.expected_custom.clone().unwrap_or_default();
        expected.sort();
        assert_eq!(got, expected, "{}", row.id);
    }
}

/// ts: a custom rule needs every one of its content words, in any form
#[test]
fn a_custom_rule_needs_every_one_of_its_content_words_in_any_form() {
    let flight = custom("custom.f", "Book a flight");
    let action = click(Some("Safari"), Some("Flights to Lisbon"), "Booking");
    assert_eq!(
        classify_bot_action(&action, std::slice::from_ref(&flight)).custom_rule_ids,
        vec!["custom.f".to_owned()]
    );
    // One word missing: no match.
    let hotels = click(Some("Safari"), Some("Hotels in Lisbon"), "Booking");
    assert_eq!(classify_bot_action(&hotels, std::slice::from_ref(&flight)).custom_rule_ids.len(), 0);
    // Stop words are ignored; a rule of only stop words never matches anything.
    assert_eq!(classify_bot_action(&action, &[custom("custom.s", "do something for me")]).custom_rule_ids.len(), 0);
    // Words are whole stems, not prefixes: "post" is not "postal".
    let postal = BotClassifiableAction::Browser {
        tool: "browser_type".to_owned(),
        url: None,
        locator: None,
        selector: None,
        key: None,
        field: Some(BrowserField { accessible_name: Some("Postal code".to_owned()), ..BrowserField::default() }),
    };
    assert_eq!(classify_bot_action(&postal, &[custom("custom.p", "post")]).custom_rule_ids.len(), 0);
    assert_eq!(classify_bot_action(&postal, &[]).classes.len(), 0);
}

/// ts: a custom rule can name the app, the site or the connection tool
#[test]
fn a_custom_rule_can_name_the_app_the_site_or_the_connection_tool() {
    let slack = custom("custom.slack", "message the team on Slack");
    let mcp = BotClassifiableAction::Mcp {
        model_name: "slack__send_message".to_owned(),
        server_id: "srv-slack".to_owned(),
        remote_name: "send_message".to_owned(),
        summary: "slack__send_message".to_owned(),
        description: None,
        annotations: Some(BotActionAnnotations {
            title: Some("Send a message to the team channel".to_owned()),
            ..BotActionAnnotations::default()
        }),
        destructive: BotDestructive::Unknown,
        operations: None,
        never_remembered: None,
    };
    assert_eq!(classify_bot_action(&mcp, &[slack]).custom_rule_ids, vec!["custom.slack".to_owned()]);
    let site = BotClassifiableAction::Browser {
        tool: "browser_click".to_owned(),
        url: Some("https://www.YouTube.com/upload".to_owned()),
        locator: None,
        selector: None,
        key: None,
        field: Some(BrowserField { accessible_name: Some("Publish".to_owned()), ..BrowserField::default() }),
    };
    assert_eq!(
        classify_bot_action(&site, &[custom("custom.yt", "publish on YouTube")]).custom_rule_ids,
        vec!["custom.yt".to_owned()]
    );
}

/// ts: built-in and locked rules in the list are not custom rules
#[test]
fn built_in_and_locked_rules_in_the_list_are_not_custom_rules() {
    let action = click(None, None, "Buy now");
    let result = classify_bot_action(
        &action,
        &[
            BotRule {
                id: "default.purchase".to_owned(),
                action_class: Some(BotActionClass::Purchase),
                text: None,
                behavior: BotRuleBehavior::Ask,
                locked: false,
            },
            BotRule {
                id: "locked.money".to_owned(),
                action_class: Some(BotActionClass::Money),
                text: None,
                behavior: BotRuleBehavior::HandOff,
                locked: true,
            },
        ],
    );
    assert_eq!(result.custom_rule_ids.len(), 0);
    assert_eq!(result.classes, vec![BotActionClass::Purchase]);
}

/// ts: negating words never cancel a locked class
#[test]
fn negating_words_never_cancel_a_locked_class() {
    assert!(classify_bot_action(&type_into("New password"), &[]).has_class(BotActionClass::Credentials));
    assert!(classify_bot_action(&type_into("Confirm new card number"), &[]).has_class(BotActionClass::Money));
    assert!(classify_bot_action(&click(None, None, "Cancel payment"), &[]).has_class(BotActionClass::Money));
    assert_eq!(classify_bot_action(&click(None, None, "Don't send"), &[]).classes.len(), 0);
}

/// ts: every class decision carries evidence naming the signal, never a field value
#[test]
fn every_class_decision_carries_evidence_naming_the_signal_never_a_field_value() {
    let result = classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_type".to_owned(),
            url: Some("https://shop.example.com/checkout".to_owned()),
            locator: None,
            selector: None,
            key: None,
            field: Some(BrowserField {
                input_type: Some("text".to_owned()),
                autocomplete: Some("cc-number".to_owned()),
                accessible_name: Some("Card number".to_owned()),
                ..BrowserField::default()
            }),
        },
        &[],
    );
    assert_eq!(result.classes, vec![BotActionClass::Money]);
    assert!(result.evidence.iter().any(|entry| entry.action_class == Some(BotActionClass::Money)
        && entry.kind == aiden_bots::rules::classify::BotActionEvidenceKind::Strong));
    for entry in &result.evidence {
        assert!(entry.source.chars().count() > 0 && entry.source.chars().count() < 120);
    }
}

/// ts: the key that sends a web message is communicating; a new line, a search or an unknown box is not
#[test]
fn the_key_that_sends_a_web_message_is_communicating_a_new_line_a_search_or_an_unknown_box_is_not() {
    let reply = BrowserField {
        tag: Some("textarea".to_owned()),
        accessible_name: Some("Reply to Ada".to_owned()),
        ..BrowserField::default()
    };
    // A message box anywhere, by its name; the numeric keypad's Enter too.
    assert_eq!(
        press("Enter", "https://forum.example.org/t/42", Some(reply.clone())),
        vec![BotActionClass::Communicate]
    );
    assert_eq!(
        press("NumpadEnter", "https://forum.example.org/t/42", Some(reply.clone())),
        vec![BotActionClass::Communicate]
    );
    assert_eq!(
        press("Control+Enter", "https://forum.example.org/t/42", Some(reply.clone())),
        vec![BotActionClass::Communicate]
    );
    // A new line, another key, or a box the probe couldn't read.
    assert_eq!(press("Alt+Enter", "https://forum.example.org/t/42", Some(reply.clone())), vec![]);
    assert_eq!(press("Shift+Control+Enter", "https://forum.example.org/t/42", Some(reply.clone())), vec![]);
    assert_eq!(press("ArrowUp", "https://forum.example.org/t/42", Some(reply.clone())), vec![]);
    assert_eq!(press("Enter", "https://app.slack.com/client/T1/C2", None), vec![]);
    // A search box is never a message box, even on a chat site or named for messages.
    assert_eq!(
        press(
            "Enter",
            "https://app.slack.com/client/T1/C2",
            Some(BrowserField {
                tag: Some("input".to_owned()),
                input_type: Some("search".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![]
    );
    assert_eq!(
        press(
            "Enter",
            "https://discord.com/channels/1/2",
            Some(BrowserField {
                tag: Some("div".to_owned()),
                role: Some("searchbox".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![]
    );
    assert_eq!(
        press(
            "Enter",
            "https://example.com/",
            Some(BrowserField {
                tag: Some("input".to_owned()),
                input_type: Some("text".to_owned()),
                accessible_name: Some("Search messages".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![]
    );
    // A button or checkbox with focus is not a text box.
    assert_eq!(
        press(
            "Enter",
            "https://app.slack.com/client/T1/C2",
            Some(BrowserField {
                tag: Some("button".to_owned()),
                accessible_name: Some("Message".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![]
    );
    // An unnamed text box sends only on a chat site, and in web mail only with Control or Command.
    assert_eq!(
        press(
            "Enter",
            "https://example.com/",
            Some(BrowserField {
                tag: Some("input".to_owned()),
                input_type: Some("text".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![]
    );
    assert_eq!(
        press(
            "Enter",
            "https://teams.microsoft.com/v2/",
            Some(BrowserField {
                tag: Some("div".to_owned()),
                role: Some("textbox".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![BotActionClass::Communicate]
    );
    assert_eq!(
        press(
            "Enter",
            "https://outlook.live.com/mail/0/",
            Some(BrowserField {
                tag: Some("div".to_owned()),
                role: Some("textbox".to_owned()),
                accessible_name: Some("Reply".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![]
    );
    assert_eq!(
        press(
            "Meta+Enter",
            "https://outlook.live.com/mail/0/",
            Some(BrowserField {
                tag: Some("div".to_owned()),
                role: Some("textbox".to_owned()),
                ..BrowserField::default()
            })
        ),
        vec![BotActionClass::Communicate]
    );

    let evidence = classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_press".to_owned(),
            url: Some("https://web.whatsapp.com/".to_owned()),
            locator: None,
            selector: None,
            key: Some("Enter".to_owned()),
            field: Some(BrowserField {
                role: Some("textbox".to_owned()),
                accessible_name: Some("Type a message".to_owned()),
                ..BrowserField::default()
            }),
        },
        &[],
    )
    .evidence;
    assert!(evidence.iter().any(|entry| entry.action_class == Some(BotActionClass::Communicate)
        && entry.kind == aiden_bots::rules::classify::BotActionEvidenceKind::Strong));
}

/// ts: hostile input is bounded and never throws
#[test]
fn hostile_input_is_bounded_and_never_throws() {
    let huge = "send ".repeat(50_000);
    let result = classify_bot_action(
        &BotClassifiableAction::ComputerUse {
            action: "key".to_owned(),
            app: Some("Mail".to_owned()),
            window_title: None,
            element: Some(BotUiElement { role: None, label: Some(huge) }),
            focused_element: None,
            secure_field_in_capture: None,
            menu_path: None,
            keys: Some("cmd+cmd+".to_owned()),
        },
        &[custom("custom.x", "send")],
    );
    assert!(result.evidence.len() < 50);
    assert_eq!(result.custom_rule_ids, vec!["custom.x".to_owned()]);
    let malformed = classify_bot_action(
        &BotClassifiableAction::Browser {
            tool: "browser_type".to_owned(),
            url: Some("not a url".to_owned()),
            locator: None,
            selector: None,
            key: None,
            field: Some(BrowserField { autocomplete: Some(" ".to_owned()), ..BrowserField::default() }),
        },
        &[],
    );
    assert_eq!(malformed.classes.len(), 0);
}

/// main: Linux AT-SPI password roles classify as credentials like AXSecureTextField
#[test]
fn linux_at_spi_password_roles_classify_as_credentials_like_ax_secure_text_field() {
    let element = |role: &str, label: &str| Some(BotUiElement { role: Some(role.into()), label: Some(label.into()) });
    let computer = |intent: &str, element: Option<BotUiElement>| {
        let action = BotClassifiableAction::Computer {
            action: "type".to_owned(),
            intent: Some(intent.to_owned()),
            app: Some("Chromium".to_owned()),
            window_title: None,
            element,
        };
        classify_bot_action(&action, &[]).has_class(BotActionClass::Credentials)
    };
    for role in ["password text", "password-text", "password_text", "ROLE_PASSWORD_TEXT", "PasswordText"] {
        assert!(computer("Type into the field", element(role, "Field 1")), "computer {role}");
        let action = BotClassifiableAction::ComputerUse {
            action: "type".to_owned(),
            app: Some("Chromium".to_owned()),
            window_title: None,
            element: None,
            focused_element: element(role, "Field 1"),
            secure_field_in_capture: None,
            menu_path: None,
            keys: None,
        };
        assert!(classify_bot_action(&action, &[]).has_class(BotActionClass::Credentials), "computer_use {role}");
    }
    assert!(!computer("Type the search query", element("entry", "Search")));
}
