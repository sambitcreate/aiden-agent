//! port-of: renderer/components/ask-user-question-recap.test.tsx

use aiden_composer_core::ask_user_question::parse_ask_user_question_recap;
use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::fakes::FakeHost;
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::{Value, json};

struct Recap {
    host: FakeHost,
    recap: Value,
}

aiden_feature_transcript::delegate_transcript_host!(Recap, host);

fn view(s: &Recap, _: &mut Cx<Recap>) -> El {
    let value: aiden_protocol::Value = serde_json::from_value(s.recap.clone()).expect("json");
    let recap = parse_ask_user_question_recap(&value).expect("recap");
    rune::col().w(700.0).child(aiden_feature_transcript::recap::view("recap", &recap, &s.host.markdown_theme()))
}

/// Each list item's texts joined with `|` (the TS `cards`).
fn cards(recap: Value) -> (Vec<String>, bool) {
    let h = Harness::mount(Recap { host: FakeHost::default(), recap }, view, (800.0, 600.0), false);
    let labelled = h.by_role("list", "Your answers").is_some();
    let items: Vec<[f32; 4]> = h.all_by_role("listitem").iter().map(|n| n.info.rect).collect();
    let texts: Vec<(f32, f32, String)> =
        h.elements().into_iter().filter_map(|e| Some((e.rect[0], e.rect[1], e.text?))).collect();
    let cards = items
        .iter()
        .map(|r| {
            texts
                .iter()
                .filter(|(x, y, _)| *x >= r[0] && *y >= r[1] && *y < r[1] + r[3])
                .map(|(_, _, t)| t.clone())
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect();
    (cards, labelled)
}

/// ts: each answered question shows the question with the owner's choice beneath it
#[test]
fn each_answered_question_shows_the_choice_beneath_it() {
    let (cards, labelled) = cards(json!({
        "version": 1, "outcome": "answered",
        "items": [
            { "question": "Which database?", "header": "Database", "kind": "option", "answers": ["Postgres"] },
            { "question": "Which extras?", "header": "Extras", "kind": "multi", "answers": ["Tests", "Docs"] },
            { "question": "Where to deploy?", "header": "Deploy", "kind": "custom", "answers": ["The staging bucket"] },
            { "question": "Ship it?", "header": "Ship", "kind": "skipped", "answers": [] }
        ]
    }));
    assert!(labelled, "the list is named Your answers");
    assert_eq!(
        cards,
        [
            "Which database?|Postgres",
            "Which extras?|Tests, Docs",
            "Where to deploy?|“The staging bucket”",
            "Ship it?|Skipped"
        ]
    );
}

/// ts: a closed or expired questionnaire says why nothing was chosen
#[test]
fn a_closed_or_expired_questionnaire_says_why() {
    let item = json!({ "question": "Which database?", "header": "Database", "kind": "skipped", "answers": [] });
    let (dismissed, _) = cards(json!({ "version": 1, "outcome": "dismissed", "items": [item.clone()] }));
    assert_eq!(dismissed, ["Which database?|Dismissed"]);
    let (expired, _) = cards(json!({ "version": 1, "outcome": "expired", "items": [item] }));
    assert_eq!(expired, ["Which database?|No answer"]);
}
