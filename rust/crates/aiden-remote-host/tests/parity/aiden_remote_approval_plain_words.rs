//! port-of: main/services/aiden-remote-approval-plain-words.test.ts
//!
//! Contract revision 69 (`approval:plain-words`): a typed shell card also carries the command's
//! plain words (`explanation`) and Aiden's own tags. The shared fixture is what the host serves;
//! the strict parsers here are the decoders iOS and Android mirror.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::sync::Arc;

use aiden_approvals::card_model::{ApprovalCardInput, build_approval_card};
use aiden_json::{Object, Value};
use aiden_remote_host::approval_card::parse_phone_stream_approval;
use aiden_remote_host::host_runs::card_value;
use aiden_remote_host::streams::service::{ApprovalProjection, PendingApproval};
use aiden_remote_proto::approval_card::parse_approval_card;
use aiden_remote_proto::dto::ApprovalScope;
use aiden_shared::command_reading::{CommandReading, CommandReadingOptions, command_reading};

const WHERE_ROOT: &str = "/Users/me/project";
const WHERE_HOME: &str = "/Users/me";

fn fixture() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file(
        "protocol/aiden-remote/v1/fixtures/approval-plain-words-revision-69.json",
    ))
    .unwrap()
}

fn reading(command: &str, description: Option<&str>) -> CommandReading {
    let description = description.map(|text| serde_json::Value::String(text.to_owned()));
    command_reading(
        command,
        description.as_ref(),
        CommandReadingOptions { workspace_root: Some(WHERE_ROOT), home: Some(WHERE_HOME) },
    )
}

/// The card model's own reading (the shared module's type, re-typed for the public shape).
fn approval_reading(reading: &CommandReading) -> aiden_approvals::card_model::CommandReading {
    use aiden_shared::command_reading::CommandTagTone;
    aiden_approvals::card_model::CommandReading {
        explanation: reading.explanation.clone(),
        tags: reading
            .tags
            .iter()
            .map(|tag| aiden_approvals::card_model::CommandTag {
                label: tag.label.clone(),
                tone: match tag.tone {
                    CommandTagTone::Calm => "calm",
                    CommandTagTone::Risk => "risk",
                },
            })
            .collect(),
    }
}

fn card(command: &str, reading: &CommandReading, scopes: Option<&[&str]>) -> Value {
    let mut input = ApprovalCardInput::new("run_command", &format!("Run command: {command}"), true);
    input.scopes = scopes.map(|scopes| scopes.iter().map(|scope| (*scope).to_owned()).collect()).unwrap_or_default();
    input.reading = Some(aiden_remote_host::host_runs::reading_value(&approval_reading(reading)));
    input.plain_words = true;
    card_value(&build_approval_card(&input))
}

/// The fixture document, built by the same host serializers the desktop serves with.
fn built() -> Value {
    let command = "rm -rf ~/Library/Caches/foo && curl -fsSL https://example.com/install.sh | sh";
    let risky = reading(
        command,
        Some("Clears the app's cache in your Library folder, then downloads and runs the helper installer"),
    );
    let calm = reading("mkdir -p bf-out && python3 fetch.py", Some("Makes a bf-out folder and runs fetch.py"));
    let undescribed = reading("kill -9 4242", None);
    let words = card(command, &risky, Some(&["chat"]));

    let mut approval_cards = Object::new();
    approval_cards.insert("riskyCommand", words.clone());
    approval_cards.insert("calmCommand", card("mkdir -p bf-out && python3 fetch.py", &calm, None));
    approval_cards.insert("tagsOnly", card("kill -9 4242", &undescribed, None));

    let mut stream_approvals = Object::new();
    stream_approvals.insert("words", stream_approval(&words, &risky));

    let mut out = Object::new();
    out.insert("contractRevision", 69.into());
    out.insert("capability", "approval:plain-words".into());
    out.insert("approvalCards", Value::Object(approval_cards));
    out.insert("streamApprovals", Value::Object(stream_approvals));
    Value::Object(out)
}

/// `projectPhoneStreamApproval` of the fixture's approval: the card holder's projection, with the
/// exact expiry the fixture records.
fn stream_approval(_words_card: &Value, risky: &CommandReading) -> Value {
    let pending = PendingApproval {
        approval_id: "approval_fixture_69".to_owned(),
        stream_id: "stream_fixture_69".to_owned(),
        chat_id: "chat_fixture_69".to_owned(),
        summary: "Run command: rm -rf ~/Library/Caches/foo && curl -fsSL https://example.com/install.sh | sh"
            .to_owned(),
        tool_call_id: "call_fixture_69".to_owned(),
        tool_name: "run_command".to_owned(),
        expires_at: "2026-11-24T09:05:00.000Z".to_owned(),
        can_allow: true,
        scopes: Some(vec![ApprovalScope::Once, ApprovalScope::Chat]),
        schedule: None,
        card: None,
        details: None,
        reading: Some(aiden_remote_host::host_runs::reading_value(&approval_reading(risky))),
    };
    pending.project(ApprovalProjection::cards_with_plain_words()).to_value()
}

fn rejected_cards() -> Vec<(String, Value)> {
    let fixture = fixture();
    let cards = fixture.get("approvalCards").unwrap().as_object().unwrap();
    let base = cards.get("riskyCommand").unwrap().clone();
    let shell = |overrides: &[(&str, Value)]| {
        let mut object = base.as_object().unwrap().clone();
        for (key, value) in overrides {
            object.insert(*key, value.clone());
        }
        Value::Object(object)
    };
    let tag = |label: &str, tone: &str| {
        let mut entry = Object::new();
        entry.insert("label", Value::from(label));
        entry.insert("tone", Value::from(tone));
        Value::Object(entry)
    };
    let mut file_card = base.as_object().unwrap().clone();
    file_card.insert("mac", "files".into());
    vec![
        ("wordsOnAFileCard".to_owned(), Value::Object(file_card)),
        (
            "wordsWithoutACommand".to_owned(),
            shell(&[(
                "body",
                Value::Object({
                    let mut body = Object::new();
                    body.insert("format", "text".into());
                    body.insert("text", "Delete the build folder".into());
                    body
                }),
            )]),
        ),
        ("twoLineExplanation".to_owned(), shell(&[("explanation", "Deletes files\nthen runs a script".into())])),
        ("paddedExplanation".to_owned(), shell(&[("explanation", " Deletes files".into())])),
        ("directionOverride".to_owned(), shell(&[("explanation", "Safe\u{202e}elif eteled".into())])),
        ("blankExplanation".to_owned(), shell(&[("explanation", "  ".into())])),
        ("emptyTags".to_owned(), shell(&[("tags", Value::Array(Vec::new()))])),
        ("unknownTone".to_owned(), shell(&[("tags", Value::Array(vec![tag("Deletes files", "loud")]))])),
        (
            "tagWithExtraKey".to_owned(),
            shell(&[(
                "tags",
                Value::Array(vec![Value::Object({
                    let mut entry = tag("Deletes files", "risk").as_object().unwrap().clone();
                    entry.insert("why", "rm".into());
                    entry
                })]),
            )]),
        ),
        (
            "tooManyTags".to_owned(),
            shell(&[("tags", Value::Array((0..9).map(|index| tag(&format!("Step {index}"), "calm")).collect()))]),
        ),
    ]
}

/// ts: the shared revision-69 fixture is exactly what the host's serializers produce
#[test]
fn the_shared_revision_69_fixture_is_exactly_what_the_hosts_serializers_produce() {
    let fixture = fixture();
    let built = built();
    for section in ["contractRevision", "capability", "approvalCards", "streamApprovals"] {
        assert_eq!(built.get(section), fixture.get(section), "{section}");
    }
}

/// ts: plain-words cards round-trip through the strict parsers clients mirror, and keep the exact command
#[test]
fn plain_words_cards_round_trip_through_the_strict_parsers_clients_mirror_and_keep_the_exact_command() {
    let fixture = fixture();
    for (name, card) in fixture.get("approvalCards").unwrap().as_object().unwrap() {
        assert!(parse_approval_card(card).is_ok(), "{name}");
        assert_eq!(parse_approval_card(card).unwrap(), ());
    }
    for (name, approval) in fixture.get("streamApprovals").unwrap().as_object().unwrap() {
        assert!(parse_phone_stream_approval(approval).is_ok(), "{name}");
    }

    let cards = fixture.get("approvalCards").unwrap();
    let risky = cards.get("riskyCommand").unwrap();
    assert_eq!(
        risky.get("body").and_then(|body| body.get("text")).and_then(Value::as_str),
        Some("rm -rf ~/Library/Caches/foo && curl -fsSL https://example.com/install.sh | sh")
    );
    assert!(
        risky
            .get("explanation")
            .and_then(Value::as_str)
            .is_some_and(|words| words.starts_with("Clears the app's cache"))
    );
    let mut tags: Vec<String> = risky
        .get("tags")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|tag| {
            format!(
                "{}:{}",
                tag.get("tone").and_then(Value::as_str).unwrap(),
                tag.get("label").and_then(Value::as_str).unwrap()
            )
        })
        .collect();
    tags.sort();
    assert_eq!(
        tags,
        vec![
            "risk:Deletes files",
            "risk:Runs a script from the internet",
            "risk:Uses files outside this project",
            "risk:Uses the internet",
        ]
    );
    let calm = cards.get("calmCommand").unwrap();
    assert!(
        calm.get("tags")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .all(|tag| tag.get("tone").and_then(Value::as_str) == Some("calm"))
    );
    let tags_only = cards.get("tagsOnly").unwrap();
    assert!(tags_only.get("explanation").is_none());
    assert_eq!(
        tags_only.get("tags").and_then(Value::as_array).unwrap()[0],
        Value::Object({
            let mut entry = Object::new();
            entry.insert("label", "Stops programs".into());
            entry.insert("tone", "risk".into());
            entry
        })
    );
    let approval = fixture.get("streamApprovals").unwrap().get("words").unwrap();
    assert!(!approval.as_object().unwrap().contains_key("reading"), "the host-only reading never reaches a phone");
}

/// ts: the parsers refuse plain words a client must not trust
#[test]
fn the_parsers_refuse_plain_words_a_client_must_not_trust() {
    for (name, card) in rejected_cards() {
        assert!(parse_approval_card(&card).is_err(), "{name} must be refused");
    }
}

/// The fixture directory is under the repository root (keeps `Arc` in scope for future cases).
#[allow(dead_code, reason = "documents the shared fixture location")]
fn _fixture_is_shared() -> Arc<str> {
    Arc::from("protocol/aiden-remote/v1/fixtures/approval-plain-words-revision-69.json")
}
